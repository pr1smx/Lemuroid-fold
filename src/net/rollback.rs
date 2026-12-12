use crate::libretro::core::{LibretroCore, MAX_PLAYERS};
use std::collections::BTreeMap;

const INPUT_REDUNDANCY_WINDOW: u64 = 10;
pub const STATE_CHECK_INTERVAL_FRAMES: u64 = 60;
/// Cores whose savestate exceeds 6MB skip per-frame snapshot copies to preserve 60fps
/// speed; PCSX ReARMed (~4.25MB, ~1.9ms serialize) fits comfortably inside rollback!
const MAX_PER_FRAME_ROLLBACK_BYTES: usize = 6 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct StepOutcome {
    pub frame: u64,
    pub inputs: [u16; MAX_PLAYERS],
    pub state_crc: Option<u32>,
    pub did_rollback: bool,
    pub detected_desync_frame: Option<u64>,
}

pub struct RollbackEngine {
    pub is_host: bool,
    pub current_frame: u64,
    pub input_delay: u64,
    pub max_rollback: u64,
    pub local_seat: Option<usize>,

    /// State snapshot saved BEFORE simulating frame `f`
    snapshots: BTreeMap<u64, Vec<u8>>,
    /// Recycled snapshot buffers to eliminate per-frame multi-MB heap allocations
    snapshot_pool: Vec<Vec<u8>>,
    /// Reusable buffer for rollback unserialize without cloning multi-MB snapshots
    rollback_scratch: Vec<u8>,
    /// Whether any remote player is currently in the session (skip snapshots when solo hosting!)
    pub has_remote_players: bool,
    /// Number of occupied players in the session (when <= 2, client can skip snapshots for fully-confirmed frames)
    pub active_player_count: usize,
    /// Inputs actually used when simulating frame `f`
    simulated_inputs: BTreeMap<u64, [u16; MAX_PLAYERS]>,
    /// Host-side: authoritative inputs per seat per frame
    seat_confirmed: [BTreeMap<u64, u16>; MAX_PLAYERS],
    /// Client-side: authoritative full 4-player inputs from host
    host_confirmed: BTreeMap<u64, [u16; MAX_PLAYERS]>,
    /// Recent local inputs for UDP redundant retransmission
    local_history: BTreeMap<u64, u16>,
    /// Last target frame stamped by `record_local_input` (guarantees strictly monotonic,
    /// gap-free client input streams even under Wi-Fi packet jitter!)
    last_local_target_frame: Option<u64>,
    /// Last known input per seat (for prediction)
    last_known: [u16; MAX_PLAYERS],
    /// Active seats (occupied by players); unoccupied seats are forced to 0
    occupied_seats: [bool; MAX_PLAYERS],
    /// Local state CRCs recorded at check frames
    local_crcs: BTreeMap<u64, u32>,
    /// Host state CRCs received from Host (cached so even if client is 1-5 frames behind,
    /// mismatch is still detected the instant client reaches that check frame!)
    host_crcs: BTreeMap<u64, u32>,

    pub latest_host_frame: u64,
    pub rollback_count: u64,
    pub desync_count: u64,
}

impl RollbackEngine {
    pub fn new(is_host: bool, input_delay: u8, max_rollback: u8, local_seat: Option<usize>) -> Self {
        let mut occupied = [false; MAX_PLAYERS];
        if let Some(s) = local_seat {
            if s < MAX_PLAYERS {
                occupied[s] = true;
            }
        }
        Self {
            is_host,
            current_frame: 0,
            input_delay: input_delay as u64,
            max_rollback: (max_rollback as u64).clamp(1, 20),
            local_seat,
            snapshots: BTreeMap::new(),
            snapshot_pool: Vec::new(),
            rollback_scratch: Vec::new(),
            has_remote_players: !is_host,
            active_player_count: if is_host { 1 } else { 2 },
            simulated_inputs: BTreeMap::new(),
            seat_confirmed: Default::default(),
            host_confirmed: BTreeMap::new(),
            local_history: BTreeMap::new(),
            last_local_target_frame: None,
            last_known: [0; MAX_PLAYERS],
            occupied_seats: occupied,
            local_crcs: BTreeMap::new(),
            host_crcs: BTreeMap::new(),
            latest_host_frame: 0,
            rollback_count: 0,
            desync_count: 0,
        }
    }

    /// Resets frame timeline after loading a late-join or resync snapshot.
    pub fn reset_to_snapshot(&mut self, frame: u64, local_seat: Option<usize>) {
        self.current_frame = frame;
        self.latest_host_frame = frame;
        self.local_seat = local_seat;
        self.snapshots.clear();
        self.simulated_inputs.clear();
        for m in &mut self.seat_confirmed {
            m.clear();
        }
        self.host_confirmed.clear();
        self.local_history.clear();
        self.last_local_target_frame = None;
        self.local_crcs.clear();
        self.host_crcs.clear();
        self.last_known = [0; MAX_PLAYERS];
    }

    pub fn set_occupied_seats(&mut self, occupied: [bool; MAX_PLAYERS]) {
        for s in 0..MAX_PLAYERS {
            if !occupied[s] && self.occupied_seats[s] {
                self.clear_seat(s);
            }
        }
        self.occupied_seats = occupied;
    }

    /// Immediately zeros out a disconnected or vacated player seat to prevent stuck keys.
    pub fn clear_seat(&mut self, seat: usize) {
        if seat >= MAX_PLAYERS {
            return;
        }
        self.last_known[seat] = 0;
        self.occupied_seats[seat] = false;
        // Also zero out future queued inputs for that seat
        let cur = self.current_frame;
        self.seat_confirmed[seat].retain(|&f, _| f < cur);
    }

    /// Records the local player's raw input for the next target frame.
    /// Returns `(target_frame, redundant_window)` to send over UDP/TCP (for clients).
    pub fn record_local_input(&mut self, raw_mask: u16) -> Option<(u64, Vec<(u64, u16)>)> {
        let seat = self.local_seat?;
        if seat >= MAX_PLAYERS {
            return None;
        }
        // On Client: stamp outgoing 2P input ahead of Host's live frame so it arrives ON TIME
        // at Host (zero host rollbacks), while guaranteeing STRICTLY MONOTONIC (+1) and
        // GAP-FREE frame numbers even when Host packets arrive in Wi-Fi bursts (+0 / +2)!
        // Without gap-filling, a 1-frame hole followed by a later release (`0`) causes Host
        // to predict `0` inside the hole, splitting one clean D-pad press into multiple edges!
        let target_frame = if self.is_host {
            self.current_frame + self.input_delay
        } else {
            let desired = self
                .current_frame
                .max(self.latest_host_frame.saturating_add(1))
                + self.input_delay;
            let tf = match self.last_local_target_frame {
                Some(prev) => {
                    // Advance at least +1 so we never collide with an already-sent frame,
                    // unless we've drifted >4 frames ahead during a brief stall.
                    if prev >= desired + 4 {
                        prev
                    } else {
                        desired.max(prev + 1)
                    }
                }
                None => desired,
            };
            if let Some(prev) = self.last_local_target_frame {
                if tf > prev + 1 && tf - prev <= 16 {
                    let prev_mask = self.local_history.get(&prev).copied().unwrap_or(raw_mask);
                    for gap_f in (prev + 1)..tf {
                        self.local_history.insert(gap_f, prev_mask);
                        self.seat_confirmed[seat].insert(gap_f, prev_mask);
                    }
                }
            }
            tf
        };
        self.local_history.insert(target_frame, raw_mask);
        self.seat_confirmed[seat].insert(target_frame, raw_mask);
        self.last_local_target_frame = Some(target_frame);
        self.last_known[seat] = raw_mask;
        self.occupied_seats[seat] = true;

        // Build redundant sliding window for UDP/TCP packet
        let start = target_frame.saturating_sub(INPUT_REDUNDANCY_WINDOW - 1);
        let window: Vec<(u64, u16)> = self
            .local_history
            .range(start..=target_frame)
            .map(|(&f, &m)| (f, m))
            .collect();
        Some((target_frame, window))
    }

    /// Host receives a client's redundant input packet (via UDP or TCP_NODELAY).
    /// Never drops live controls even if the client is momentarily behind after loading the core!
    pub fn ingest_client_inputs(&mut self, seat: usize, inputs: &[(u64, u16)]) {
        if seat >= MAX_PLAYERS || inputs.is_empty() {
            return;
        }
        self.occupied_seats[seat] = true;
        let mut applied_any = false;
        let mut latest_mask = 0u16;
        let mut latest_frame = 0u64;

        for &(frame, mask) in inputs {
            if frame >= latest_frame {
                latest_frame = frame;
                latest_mask = mask;
            }
            // Skip truly ancient frames outside rollback window
            if frame + self.max_rollback < self.current_frame {
                continue;
            }
            self.seat_confirmed[seat].entry(frame).or_insert(mask);
            applied_any = true;
            if frame >= self.current_frame.saturating_sub(1) {
                self.last_known[seat] = mask;
            }
        }

        // If the client's clock was behind our rollback window (e.g. just finished loading core),
        // map its latest live button state directly onto our current frame so controls NEVER go dead!
        if !applied_any {
            let target = self.current_frame + self.input_delay;
            self.seat_confirmed[seat].insert(target, latest_mask);
            self.last_known[seat] = latest_mask;
        }
    }

    /// Client receives authoritative frame bundle from Host.
    /// Returns `Some(frame)` if a state CRC desync was detected and resync should be requested.
    pub fn ingest_host_bundle(
        &mut self,
        latest_host_frame: u64,
        frames: &[(u64, [u16; MAX_PLAYERS])],
        state_check: Option<(u64, u32)>,
    ) -> Option<u64> {
        // Ignore stale or duplicate bundles (Host mirrors tiny bundles over both UDP and TCP;
        // older delayed TCP copies must NEVER overwrite newer UDP frames or `last_known`!)
        let is_newer = latest_host_frame > self.latest_host_frame;
        if is_newer {
            self.latest_host_frame = latest_host_frame;
            for &(frame, arr) in frames {
                if frame + self.max_rollback < self.current_frame {
                    continue;
                }
                self.host_confirmed.insert(frame, arr);
                if frame == latest_host_frame {
                    for s in 0..MAX_PLAYERS {
                        if self.local_seat != Some(s) {
                            self.last_known[s] = arr[s];
                        }
                    }
                }
            }
        } else if self.host_confirmed.is_empty() {
            // Initial bootstrap right after reset_to_snapshot when latest_host_frame == frame
            for &(frame, arr) in frames {
                if frame + self.max_rollback < self.current_frame {
                    continue;
                }
                self.host_confirmed.insert(frame, arr);
            }
        }

        if let Some((check_frame, host_crc)) = state_check {
            self.host_crcs.insert(check_frame, host_crc);
            if let Some(&local_crc) = self.local_crcs.get(&check_frame) {
                if local_crc != host_crc {
                    self.desync_count += 1;
                    tracing::warn!(
                        "检测到帧 {} 状态分叉 (local={:#x}, host={:#x})，准备请求重同步",
                        check_frame,
                        local_crc,
                        host_crc
                    );
                    return Some(check_frame);
                }
            }
        }
        None
    }

    /// Host builds the redundant recent frame bundle to broadcast over UDP.
    pub fn build_host_bundle(&self, latest_crc: Option<(u64, u32)>) -> (u64, Vec<(u64, [u16; MAX_PLAYERS])>, Option<(u64, u32)>) {
        let last_sim = self.current_frame.saturating_sub(1);
        let start = last_sim.saturating_sub(INPUT_REDUNDANCY_WINDOW - 1);
        let frames: Vec<(u64, [u16; MAX_PLAYERS])> = self
            .simulated_inputs
            .range(start..=last_sim)
            .map(|(&f, &arr)| (f, arr))
            .collect();
        (last_sim, frames, latest_crc)
    }

    /// Client drift relative to Host's latest confirmed frame:
    /// `0` = client is right on Host's latest confirmed frame (ZERO host-input rollbacks!),
    /// positive = client running ahead on prediction, negative = client behind Host.
    pub fn client_frame_drift(&self) -> i64 {
        self.current_frame as i64 - self.latest_host_frame as i64
    }

    /// Returns true if frame `f` already has authoritative inputs for every active player,
    /// meaning neither Host nor Client will ever need to roll back to `f`.
    fn is_frame_fully_confirmed(&self, f: u64) -> bool {
        if self.is_host {
            for s in 0..MAX_PLAYERS {
                if self.occupied_seats[s] && !self.seat_confirmed[s].contains_key(&f) {
                    return false;
                }
            }
            true
        } else {
            let Some(&arr) = self.host_confirmed.get(&f) else {
                return false;
            };
            // Only skip snapshot when there are no third-party remote clients whose late inputs
            // might still cause Host to revise frame `f`.
            if self.active_player_count > 2 {
                return false;
            }
            if let Some(seat) = self.local_seat {
                if seat < MAX_PLAYERS {
                    if let Some(&local_m) = self.seat_confirmed[seat].get(&f) {
                        return arr[seat] == local_m;
                    }
                    // If we haven't recorded a local input for `f` (e.g. first few frames after
                    // join snapshot), keep snapshot safety net active.
                    return false;
                }
            }
            true
        }
    }

    fn resolve_inputs_for_frame(&self, frame: u64) -> [u16; MAX_PLAYERS] {
        if !self.is_host {
            if let Some(&arr) = self.host_confirmed.get(&frame) {
                return arr;
            }
            let mut out = self.last_known;
            if let Some(seat) = self.local_seat {
                if seat < MAX_PLAYERS {
                    if let Some(&m) = self.seat_confirmed[seat].get(&frame) {
                        out[seat] = m;
                    }
                }
            }
            return out;
        }

        let mut out = [0u16; MAX_PLAYERS];
        for s in 0..MAX_PLAYERS {
            if !self.occupied_seats[s] {
                out[s] = 0;
                continue;
            }
            if let Some(&m) = self.seat_confirmed[s].get(&frame) {
                out[s] = m;
            } else if let Some((_, &prev_m)) = self.seat_confirmed[s].range(..frame).next_back() {
                // Strictly causal prediction: use the most recent confirmed input BEFORE `frame`.
                // Never let a future frame's release (`last_known[s] = 0` from frame+2) leak
                // backward into a missing frame and fabricate a fake 0->1 double-press!
                out[s] = prev_m;
            } else {
                out[s] = self.last_known[s];
            }
        }
        out
    }

    fn find_earliest_mismatch(&self) -> Option<u64> {
        let min_frame = self.current_frame.saturating_sub(self.max_rollback);
        for (&f, &sim_arr) in self.simulated_inputs.range(min_frame..self.current_frame) {
            let expected = self.resolve_inputs_for_frame(f);
            if expected != sim_arr && self.snapshots.contains_key(&f) {
                return Some(f);
            }
        }
        None
    }

    /// Executes rollback if any past frame's confirmed input differed from prediction,
    /// then advances the core by 1 frame.
    pub fn step_frame(&mut self, core: &mut LibretroCore) -> StepOutcome {
        let mut did_rollback = false;

        // 1. Rollback & re-simulate if mispredicted (only when remote players exist)
        if self.has_remote_players {
            if let Some(earliest) = self.find_earliest_mismatch() {
                if let Some(snap) = self.snapshots.get(&earliest) {
                    self.rollback_scratch.clear();
                    self.rollback_scratch.extend_from_slice(snap);
                    if core.unserialize_state(&self.rollback_scratch).is_ok() {
                        did_rollback = true;
                        self.rollback_count += 1;
                        for f in earliest..self.current_frame {
                            // Frame `earliest` already has its exact pre-frame snapshot saved!
                            if f > earliest {
                                if let Some(buf) = self.snapshots.get_mut(&f) {
                                    let _ = core.serialize_state_into(buf);
                                } else {
                                    let mut buf = self.snapshot_pool.pop().unwrap_or_default();
                                    if core.serialize_state_into(&mut buf).is_ok() {
                                        self.snapshots.insert(f, buf);
                                    } else {
                                        self.snapshot_pool.push(buf);
                                    }
                                }
                            }
                            let inputs = self.resolve_inputs_for_frame(f);
                            core.run_frame(inputs, true);
                            self.simulated_inputs.insert(f, inputs);
                        }
                    }
                }
            }
        }

        // 2. Save pre-frame snapshot ONLY when remote players exist, state is lightweight,
        //    AND frame `f` is still speculative (unconfirmed). When inputs for `f` are already
        //    100% confirmed, skipping multi-MB per-frame serialization saves 30-50% CPU on mobile!
        let f = self.current_frame;
        let need_crc = self.has_remote_players && f > 0 && f % STATE_CHECK_INTERVAL_FRAMES == 0;
        let state_size = if self.has_remote_players {
            core.serialize_size()
        } else {
            0
        };
        let frame_confirmed = self.is_frame_fully_confirmed(f);
        let can_per_frame_rollback = self.has_remote_players
            && !frame_confirmed
            && state_size > 0
            && state_size <= MAX_PER_FRAME_ROLLBACK_BYTES;

        let state_crc = if can_per_frame_rollback {
            let mut buf = self.snapshot_pool.pop().unwrap_or_default();
            if core.serialize_state_into(&mut buf).is_ok() {
                let crc = if need_crc {
                    // Prefer deterministic System RAM CRC (e.g. PS1 2MB RAM) to avoid false
                    // desyncs from non-deterministic savestate header/SPU padding bytes!
                    let c = core
                        .system_ram_crc32()
                        .unwrap_or_else(|| crc32fast::hash(&buf));
                    self.local_crcs.insert(f, c);
                    Some(c)
                } else {
                    None
                };
                self.snapshots.insert(f, buf);
                crc
            } else {
                self.snapshot_pool.push(buf);
                None
            }
        } else if need_crc && state_size > 0 {
            let crc = if let Some(c) = core.system_ram_crc32() {
                self.local_crcs.insert(f, c);
                Some(c)
            } else {
                let mut buf = self.snapshot_pool.pop().unwrap_or_default();
                let res = if core.serialize_state_into(&mut buf).is_ok() {
                    let c = crc32fast::hash(&buf);
                    self.local_crcs.insert(f, c);
                    Some(c)
                } else {
                    None
                };
                self.snapshot_pool.push(buf);
                res
            };
            crc
        } else {
            None
        };

        let mut detected_desync_frame = None;
        if !self.is_host {
            if let Some(lc) = state_crc {
                if let Some(&hc) = self.host_crcs.get(&f) {
                    if lc != hc {
                        self.desync_count += 1;
                        tracing::warn!(
                            "客户端追帧到达帧 {} 时检测到状态分叉 (local={:#x}, host={:#x})，立即请求重同步",
                            f,
                            lc,
                            hc
                        );
                        detected_desync_frame = Some(f);
                    }
                }
            }
        }

        // 3. Advance current frame
        let inputs = self.resolve_inputs_for_frame(f);
        core.run_frame(inputs, false);
        self.simulated_inputs.insert(f, inputs);
        self.current_frame += 1;

        // 4. Prune old history & recycle snapshot buffers back into the pool
        let keep_from = self.current_frame.saturating_sub(self.max_rollback + 8);
        let old_keys: Vec<u64> = self
            .snapshots
            .range(..keep_from)
            .map(|(&k, _)| k)
            .collect();
        for k in old_keys {
            if let Some(buf) = self.snapshots.remove(&k) {
                if self.snapshot_pool.len() < 24 {
                    self.snapshot_pool.push(buf);
                }
            }
        }
        self.simulated_inputs.retain(|&k, _| k >= keep_from);
        self.host_confirmed.retain(|&k, _| k >= keep_from);
        self.local_history.retain(|&k, _| k >= keep_from);
        for m in &mut self.seat_confirmed {
            m.retain(|&k, _| k >= keep_from);
        }
        let crc_keep = self
            .current_frame
            .saturating_sub(STATE_CHECK_INTERVAL_FRAMES * 4);
        self.local_crcs.retain(|&k, _| k >= crc_keep);
        self.host_crcs.retain(|&k, _| k >= crc_keep);

        StepOutcome {
            frame: f,
            inputs,
            state_crc,
            did_rollback,
            detected_desync_frame,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_seat_zeros_stuck_keys() {
        let mut rb = RollbackEngine::new(true, 1, 8, Some(0));
        rb.ingest_client_inputs(1, &[(0, 0x00FF), (1, 0x00FF)]);
        assert_eq!(rb.resolve_inputs_for_frame(1)[1], 0x00FF);
        rb.clear_seat(1);
        assert_eq!(rb.resolve_inputs_for_frame(1)[1], 0);
    }

    #[test]
    fn behind_client_inputs_still_apply_to_live_host_frame() {
        let mut rb = RollbackEngine::new(true, 1, 8, Some(0));
        rb.current_frame = 200;
        // Client just finished loading core and sends frame 120 (80 frames behind)
        rb.ingest_client_inputs(1, &[(119, 0x0004), (120, 0x0008)]);
        assert_eq!(rb.resolve_inputs_for_frame(201)[1], 0x0008);
    }

    #[test]
    fn late_client_input_by_one_frame_still_applies_without_rollback() {
        let mut rb = RollbackEngine::new(true, 1, 12, Some(0));
        rb.current_frame = 500;
        rb.simulated_inputs.insert(499, [0, 0, 0, 0]);
        // Client is 1 frame behind Host (sends frame 499 when Host is already about to run 500)
        rb.ingest_client_inputs(1, &[(498, 0), (499, 0x0008)]);
        assert_eq!(
            rb.resolve_inputs_for_frame(500)[1],
            0x0008,
            "Host must apply 2P's latest live input instead of locking to stale simulated_inputs[499]=0"
        );
    }

    #[test]
    fn client_ignores_stale_duplicate_bundle_and_targets_confirmed_host_frame() {
        let mut rb = RollbackEngine::new(false, 2, 12, Some(1));
        rb.reset_to_snapshot(100, Some(1));
        rb.ingest_host_bundle(102, &[(101, [0x01, 0, 0, 0]), (102, [0x02, 0, 0, 0])], None);
        assert_eq!(rb.latest_host_frame, 102);
        assert_eq!(rb.last_known[0], 0x02);
        // Stale delayed TCP bundle (frame 101) must NOT overwrite newer UDP frame 102 or last_known[0]
        rb.ingest_host_bundle(101, &[(101, [0xFF, 0, 0, 0])], None);
        assert_eq!(rb.latest_host_frame, 102);
        assert_eq!(rb.last_known[0], 0x02);
        assert_eq!(rb.resolve_inputs_for_frame(101)[0], 0x01);
        // Client input targets ahead of Host's live frame (102 + 1 + 2 = 105) so Host never rolls back
        let (tf, _) = rb.record_local_input(0x0010).unwrap();
        assert_eq!(tf, 105);
        // Drift is relative to latest_host_frame (100 - 102 = -2)
        assert_eq!(rb.client_frame_drift(), -2);
    }

    #[test]
    fn wifi_jitter_burst_never_splits_single_client_press_into_double_edge() {
        let mut client = RollbackEngine::new(false, 2, 12, Some(1));
        let mut host = RollbackEngine::new(true, 2, 12, Some(0));
        client.reset_to_snapshot(100, Some(1));
        host.current_frame = 100;
        host.has_remote_players = true;

        const RIGHT: u16 = 1 << 7;
        // Simulate Wi-Fi jitter: host_frame arrives in bursts (100, 100, 102, 103, 105)
        // while Client holds RIGHT for 4 ticks then releases (0) on tick 5.
        let schedule = [
            (100u64, RIGHT),
            (100u64, RIGHT),
            (102u64, RIGHT),
            (103u64, RIGHT),
            (105u64, 0u16),
        ];
        for (i, &(hf, mask)) in schedule.iter().enumerate() {
            client.latest_host_frame = hf;
            client.current_frame = 100 + i as u64;
            let (_, win) = client.record_local_input(mask).unwrap();
            host.ingest_client_inputs(1, &win);
        }
        // Host simulates frames 103..=108: MUST see one single contiguous RIGHT pulse with ZERO 0-holes!
        let seq: Vec<u16> = (103..=108).map(|f| host.resolve_inputs_for_frame(f)[1]).collect();
        let rising_edges = seq.windows(2).filter(|w| w[0] == 0 && w[1] == RIGHT).count()
            + usize::from(seq[0] == RIGHT);
        assert_eq!(
            rising_edges, 1,
            "Single client press must produce exactly 1 rising edge on Host, got seq={:?}",
            seq
        );
    }

    #[test]
    fn host_causal_prediction_never_leaks_future_release_into_earlier_hole() {
        let mut host = RollbackEngine::new(true, 2, 12, Some(0));
        host.current_frame = 104;
        // Even if a network drop leaves a hole at frame 104 while frame 106 already released to 0,
        // frame 104 MUST causally predict from frame 103 (RIGHT), NOT future frame 106 (0)!
        host.ingest_client_inputs(1, &[(103, 0x0080), (105, 0x0080), (106, 0)]);
        assert_eq!(host.resolve_inputs_for_frame(103)[1], 0x0080);
        assert_eq!(host.resolve_inputs_for_frame(104)[1], 0x0080);
        assert_eq!(host.resolve_inputs_for_frame(105)[1], 0x0080);
        assert_eq!(host.resolve_inputs_for_frame(106)[1], 0);
    }
}
