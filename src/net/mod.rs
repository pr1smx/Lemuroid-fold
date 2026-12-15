pub mod client;
pub mod discovery;
pub mod host;
pub mod protocol;
pub mod rollback;
pub mod rom_sync;
pub mod stream;

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::cheat::CheatEntry;
    use crate::config::RuntimePaths;
    use crate::net::client::{ClientCommand, ClientEvent};
    use crate::net::host::{HostCommand, HostEvent, HostStartParams};
    use crate::net::protocol::{NetplayMode, StreamCodec, compress_state};
    use crate::net::stream::{StreamDecoder, StreamEncoder};
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn lan_discovery_rom_auto_sync_late_join_and_clean_leave() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();

        let base = std::env::temp_dir().join(format!(
            "lanretro_e2e_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_paths = RuntimePaths::from_root(base.join("host_runtime"));
        let client_paths = RuntimePaths::from_root(base.join("client_runtime"));

        // Prepare larger dummy arcade ROM (1.2MB) + neogeo BIOS on host only to stress-test chunked transfer + concurrent UDP/TCP traffic
        let rom_path = host_paths.roms.join("arcade").join("kof97.zip");
        let bios_path = host_paths.roms.join("arcade").join("neogeo.zip");
        let rom_bytes: Vec<u8> = (0..(1200 * 1024)).map(|i| (i % 251) as u8).collect();
        let bios_bytes = vec![0x50u8, 0x4B, 0x03, 0x04, 0x11, 0x22, 0x33, 0x44, 0x55];
        std::fs::write(&rom_path, &rom_bytes).unwrap();
        std::fs::write(&bios_path, &bios_bytes).unwrap();

        let (primary_rel, hosted_files) =
            rom_sync::collect_required_files(&rom_path, "fbneo", &host_paths).unwrap();
        assert_eq!(primary_rel, "arcade/kof97.zip");
        assert!(
            hosted_files
                .iter()
                .any(|f| f.spec.rel_path == "arcade/neogeo.zip"),
            "Host should automatically include neogeo.zip BIOS dependency"
        );

        // Start discovery service on ephemeral test port
        let disc_port = 46888;
        let rooms = Arc::new(Mutex::new(HashMap::new()));
        let empty_host = Arc::new(Mutex::new(None));
        let disc_client =
            discovery::spawn_discovery_service(rt.handle(), disc_port, Arc::clone(&rooms), empty_host);

        // Start Host
        let host = host::start_host(
            rt.handle(),
            HostStartParams {
                room_name: "测试街机房".into(),
                host_name: "Host1P".into(),
                discovery_port: disc_port,
                control_port: 0,
                udp_port: 0,
                core_id: "fbneo".into(),
                game_title: "kof97".into(),
                primary_rom_rel_path: primary_rel,
                max_players: 4,
                input_delay: 1,
                max_rollback: 8,
                netplay_mode: NetplayMode::Rollback,
                host_supports_h264: false,
                hosted_files,
                shared_hosted_beacon: None,
            },
        )
        .unwrap();
        disc_client.trigger_scan();

        // Wait for UDP LAN discovery beacon
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut discovered_port = None;
        while Instant::now() < deadline {
            if let Ok(map) = rooms.lock() {
                if let Some(r) = map.values().find(|r| r.beacon.room_name == "测试街机房") {
                    discovered_port = Some(r.beacon.control_port);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(discovered_port, Some(host.control_port));

        // Client connects with an empty runtime dir and must auto-pull ROM + BIOS
        let client = client::connect_to_host(
            rt.handle(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            host.control_port,
            "Client2P".into(),
            vec!["fbneo".into()],
            client_paths.clone(),
            true,
            false,
        );

        let fake_state: Vec<u8> = (0..(300 * 1024)).map(|i| ((i * 31) % 256) as u8).collect();
        let test_cheats = vec![CheatEntry {
            desc: "无限币".into(),
            code: "00FF01:09".into(),
            enabled: true,
        }];

        let mut ready_received = false;
        let mut frame_tick: u64 = 1;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !ready_received {
            // Hammer client with concurrent frame bundles during ROM download & snapshot delivery
            let _ = host.cmd_tx.send(HostCommand::BroadcastFrameBundle {
                latest_frame: frame_tick,
                frames: vec![(frame_tick, [0, 0, 0, 0])],
                state_check: None,
            });
            frame_tick += 1;
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::ClientRequestJoinSnapshot {
                    client_id,
                    desired_seat,
                    ..
                } = hev
                {
                    let _ = host.cmd_tx.send(HostCommand::SendJoinSnapshot {
                        client_id,
                        assigned_seat: desired_seat,
                        frame: 42,
                        compressed_state: compress_state(&fake_state).unwrap(),
                        state_crc32: crc32fast::hash(&fake_state),
                        cheats: test_cheats.clone(),
                    });
                }
            }
            while let Ok(cev) = client.event_rx.try_recv() {
                if let ClientEvent::ReadyToPlay {
                    assigned_seat,
                    frame,
                    raw_state,
                    cheats,
                    local_rom_path,
                    ..
                } = cev
                {
                    assert_eq!(assigned_seat, Some(1), "Client should auto-assign to 2P (seat 1)");
                    assert_eq!(frame, 42);
                    assert_eq!(raw_state, fake_state);
                    assert_eq!(cheats, test_cheats);
                    assert_eq!(std::fs::read(&local_rom_path).unwrap(), rom_bytes);
                    let synced_bios = client_paths.roms.join("arcade").join("neogeo.zip");
                    assert_eq!(std::fs::read(&synced_bios).unwrap(), bios_bytes);
                    ready_received = true;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready_received, "Client should complete ROM+BIOS pull and receive late-join snapshot");

        // Client cleanly leaves -> host receives disconnect and frees 2P seat
        client.leave("测试退出");
        let mut freed = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && freed.is_none() {
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::ClientDisconnected { freed_seat, .. } = hev {
                    freed = Some(freed_seat);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(freed, Some(Some(1)), "Host must immediately release 2P seat on client exit");

        host.stop("test done");
        disc_client.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stream_mode_zero_rom_instant_join_video_audio_and_input_roundtrip() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();

        let base = std::env::temp_dir().join(format!(
            "lanretro_stream_e2e_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let client_paths = RuntimePaths::from_root(base.join("empty_client_runtime"));

        let host = host::start_host(
            rt.handle(),
            HostStartParams {
                room_name: "极速串流测试房".into(),
                host_name: "Host1P".into(),
                discovery_port: 46899,
                control_port: 0,
                udp_port: 0,
                core_id: "fbneo".into(),
                game_title: "三国战纪".into(),
                primary_rom_rel_path: "arcade/kovshpqszltw.zip".into(),
                max_players: 4,
                input_delay: 0,
                max_rollback: 0,
                netplay_mode: NetplayMode::Stream,
                host_supports_h264: false,
                hosted_files: Vec::new(),
                shared_hosted_beacon: None,
            },
        )
        .unwrap();

        // Client has NO cores installed and NO ROMs on disk!
        let client = client::connect_to_host(
            rt.handle(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            host.control_port,
            "ZeroRomClient".into(),
            vec![],
            client_paths,
            true,
            false,
        );

        let mut assigned_client_id = None;
        let mut ready_stream = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !ready_stream {
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::ClientRequestJoinSnapshot {
                    client_id,
                    desired_seat,
                    ..
                } = hev
                {
                    let _ = host.cmd_tx.send(HostCommand::SendJoinSnapshot {
                        client_id,
                        assigned_seat: desired_seat,
                        frame: 1,
                        compressed_state: Vec::new(),
                        state_crc32: 0,
                        cheats: Vec::new(),
                    });
                }
            }
            while let Ok(cev) = client.event_rx.try_recv() {
                if let ClientEvent::ReadyToPlay {
                    client_id,
                    assigned_seat,
                    netplay_mode,
                    ..
                } = cev
                {
                    assert_eq!(netplay_mode, NetplayMode::Stream);
                    assert_eq!(assigned_seat, Some(1));
                    assigned_client_id = Some(client_id);
                    ready_stream = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready_stream, "Zero-ROM Stream client should join instantly");

        // Host encodes and broadcasts Keyframe + Delta with PCM audio
        let mut enc = StreamEncoder::new();
        let w = 320usize;
        let h = 224usize;
        let mut frame1 = vec![0xFF10_2040u32 as i32; w * h];
        frame1[10 * w + 20] = 0xFFF8_1020u32 as i32;
        let ef1 = enc.encode_argb(w, h, &frame1, true).unwrap();
        let pcm1: Vec<i16> = vec![1200, -1200, 2400, -2400];
        let _ = host.cmd_tx.send(HostCommand::BroadcastStreamMedia {
            frame: 2,
            width: ef1.width,
            height: ef1.height,
            aspect_ratio: 4.0 / 3.0,
            is_keyframe: ef1.is_keyframe,
            video_lz4: ef1.data_lz4,
            audio_sample_rate: 44100,
            audio_pcm: pcm1.clone(),
        });

        let mut frame2 = frame1.clone();
        frame2[10 * w + 20] = 0xFF18_F430u32 as i32;
        let ef2 = enc.encode_argb(w, h, &frame2, false).unwrap();
        assert!(!ef2.is_keyframe);
        let _ = host.cmd_tx.send(HostCommand::BroadcastStreamMedia {
            frame: 3,
            width: ef2.width,
            height: ef2.height,
            aspect_ratio: 4.0 / 3.0,
            is_keyframe: ef2.is_keyframe,
            video_lz4: ef2.data_lz4,
            audio_sample_rate: 44100,
            audio_pcm: vec![500, -500],
        });

        // Client decodes both video frames and verifies audio
        let mut dec = StreamDecoder::new();
        let mut out_argb = Vec::new();
        let mut frames_decoded = 0;
        let mut audio_seen = false;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && frames_decoded < 2 {
            while let Ok(cev) = client.event_rx.try_recv() {
                if let ClientEvent::StreamMedia {
                    width,
                    height,
                    is_keyframe,
                    video_lz4,
                    audio_sample_rate,
                    audio_pcm,
                    ..
                } = cev
                {
                    if audio_sample_rate == 44100 && audio_pcm == pcm1 {
                        audio_seen = true;
                    }
                    if dec
                        .decode_to_argb(width, height, is_keyframe, &video_lz4, &mut out_argb)
                        .unwrap()
                    {
                        frames_decoded += 1;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(frames_decoded, 2);
        assert!(audio_seen);
        let px = out_argb[10 * w + 20] as u32;
        assert!(((px >> 8) & 0xFF) >= 0xF0, "Delta green channel should be updated");

        // Client sends raw 2-byte StreamInput -> Host receives exact seat + mask
        let _ = client.cmd_tx.send(ClientCommand::SendStreamInput {
            client_id: assigned_client_id.unwrap(),
            seat: 1,
            mask: 0x0105,
        });
        let mut got_input = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && got_input.is_none() {
            while let Ok(hev) = host.event_rx.try_recv() {
                if let HostEvent::StreamClientInput { seat, mask } = hev {
                    got_input = Some((seat, mask));
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got_input, Some((1, 0x0105)));

        client.leave("stream test done");
        host.stop("stream test done");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stream_mode_h264_udp_chunk_fragmentation_and_audio_roundtrip() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();

        let base = std::env::temp_dir().join(format!(
            "lanretro_h264_e2e_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let client_paths = RuntimePaths::from_root(base.join("empty_h264_client"));

        let host = host::start_host(
            rt.handle(),
            HostStartParams {
                room_name: "H264测试房".into(),
                host_name: "AndroidHost".into(),
                discovery_port: 46909,
                control_port: 0,
                udp_port: 0,
                core_id: "fbneo".into(),
                game_title: "合金弹头".into(),
                primary_rom_rel_path: "arcade/mslugx.zip".into(),
                max_players: 4,
                input_delay: 0,
                max_rollback: 0,
                netplay_mode: NetplayMode::Stream,
                host_supports_h264: true,
                hosted_files: Vec::new(),
                shared_hosted_beacon: None,
            },
        )
        .unwrap();

        let client = client::connect_to_host(
            rt.handle(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            host.control_port,
            "AndroidH264Client".into(),
            vec![],
            client_paths,
            true,
            true,
        );

        let mut ready_h264 = false;
        let mut h264_count_seen = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (!ready_h264 || !h264_count_seen) {
            while let Ok(hev) = host.event_rx.try_recv() {
                match hev {
                    HostEvent::ClientRequestJoinSnapshot { client_id, desired_seat, .. } => {
                        let _ = host.cmd_tx.send(HostCommand::SendJoinSnapshot {
                            client_id,
                            assigned_seat: desired_seat,
                            frame: 1,
                            compressed_state: Vec::new(),
                            state_crc32: 0,
                            cheats: Vec::new(),
                        });
                    }
                    HostEvent::StreamCodecCounts { h264_clients, .. } => {
                        if h264_clients == 1 {
                            h264_count_seen = true;
                        }
                    }
                    _ => {}
                }
            }
            while let Ok(cev) = client.event_rx.try_recv() {
                if let ClientEvent::ReadyToPlay { stream_codec, assigned_seat, .. } = cev {
                    assert_eq!(stream_codec, StreamCodec::H264);
                    assert_eq!(assigned_seat, Some(1));
                    ready_h264 = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready_h264 && h264_count_seen);

        // Broadcast a multi-chunk 14KB simulated H.264 IDR frame + 1470-sample stereo audio over UDP!
        let fake_nal: Vec<u8> = (0..14500).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        let fake_pcm: Vec<i16> = (0..1470).map(|i| ((i * 19) % 3000) as i16).collect();
        let _ = host.cmd_tx.send(HostCommand::BroadcastStreamH264 {
            frame: 10,
            width: 896,
            height: 448,
            aspect_ratio: 4.0 / 3.0,
            is_keyframe: true,
            nal_bytes: fake_nal.clone(),
        });
        let _ = host.cmd_tx.send(HostCommand::BroadcastStreamAudio {
            frame: 10,
            sample_rate: 44100,
            pcm: fake_pcm.clone(),
        });

        let mut got_nal = None;
        let mut got_audio_len = 0usize;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && (got_nal.is_none() || got_audio_len < fake_pcm.len()) {
            while let Ok(cev) = client.event_rx.try_recv() {
                match cev {
                    ClientEvent::StreamH264 { frame, width, height, is_keyframe, nal_bytes, .. } => {
                        assert_eq!((frame, width, height, is_keyframe), (10, 896, 448, true));
                        got_nal = Some(nal_bytes);
                    }
                    ClientEvent::StreamAudio { sample_rate, pcm } => {
                        assert_eq!(sample_rate, 44100);
                        got_audio_len += pcm.len();
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got_nal.as_ref(), Some(&fake_nal));
        assert_eq!(got_audio_len, fake_pcm.len());

        client.leave("h264 test done");
        host.stop("h264 test done");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn downloaded_libretro_cores_load_valid_abi() {
        let cores_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("runtime")
            .join("cores");
        if !cores_dir.exists() {
            return;
        }
        for core_id in ["fbneo", "fceumm", "snes9x", "mgba", "mame2003_plus"] {
            let path = crate::libretro::catalog::core_library_path(&cores_dir, core_id);
            if !path.exists() {
                continue;
            }
            unsafe {
                let lib = libloading::Library::new(&path).expect("load dll");
                let api: libloading::Symbol<crate::libretro::sys::FnRetroApiVersion> =
                    lib.get(b"retro_api_version\0").expect("retro_api_version");
                assert_eq!(api(), crate::libretro::sys::RETRO_API_VERSION);
            }
        }
    }

    #[test]
    fn loads_chinese_path_md_rom_with_genesis_plus_gx() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("dist")
            .join("lanretro-win64")
            .join("runtime");
        let core_path = root.join("cores").join("genesis_plus_gx_libretro.dll");
        let rom_path = root
            .join("roms")
            .join("md")
            .join("世嘉MD 252个HACK修改版游戏分享")
            .join("魂斗罗 8人版V3")
            .join("Contra_-_Hard_Corps_U__IT_GAMER_-_INVASION_v3_0.bin");
        if !core_path.exists() || !rom_path.exists() {
            return;
        }
        let mut core = crate::libretro::core::LibretroCore::load(
            "genesis_plus_gx",
            &core_path,
            &rom_path,
            &root.join("system"),
            &root.join("saves"),
            "Tester",
            None,
        )
        .expect("Genesis Plus GX should load MD ROM inside Chinese folder");
        core.run_frame([0; 4], false);
        let fb = core.frame_buffer().expect("frame buffer");
        assert!(fb.width > 0 && fb.height > 0);
    }
}
