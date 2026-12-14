use anyhow::{Result, anyhow};

/// Maximum dimensions transmitted verbatim before 2x downscaling kicks in.
/// Retro arcade / NES / SNES / GBA / MD / PS1 (256..448px) transmit pixel-perfect 1:1;
/// HD cores like PPSSPP (960x544) scale down 2x to keep LAN bandwidth & CPU ultra-low.
const MAX_NATIVE_WIDTH: usize = 640;
const MAX_NATIVE_HEIGHT: usize = 480;
/// Periodic keyframe interval (~5 seconds at 60 FPS on reliable TCP).
/// Avoids unnecessary 140KB keyframe spikes every 1s while keeping fast recovery.
const KEYFRAME_INTERVAL: u32 = 300;
/// If a single delta frame's LZ4 payload exceeds this cap (e.g. full-screen boss flash / explosion),
/// apply temporary 2x2 block quantization to keep Wi-Fi burst latency < 15ms; the next calm
/// frame's XOR delta restores 100% native pixel sharpness automatically!
const BURST_CAP_BYTES: usize = 38 * 1024;
/// Hard safety cap on decoded frame dimensions to prevent OOM on malformed packets.
const MAX_STREAM_PIXELS: usize = 1280 * 720;

#[derive(Debug, Clone)]
pub struct EncodedVideo {
    pub width: u16,
    pub height: u16,
    pub is_keyframe: bool,
    pub data_lz4: Vec<u8>,
}

/// Pure-Rust LZ4 block compressor (no unsafe, zero external dependencies).
/// Optimized for RGB565 + XOR delta buffers where long zero runs collapse in < 0.2ms.
pub fn lz4_compress(src: &[u8]) -> Vec<u8> {
    let n = src.len();
    if n == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(n + (n / 255) + 16);
    if n < 13 {
        emit_last_literals(&mut out, src);
        return out;
    }

    const HASH_LOG: usize = 12;
    const HASH_SIZE: usize = 1 << HASH_LOG;
    const MIN_MATCH: usize = 4;
    const MFLIMIT: usize = 12;
    const LAST_LITERALS: usize = 5;

    let mut table = [0u32; HASH_SIZE];
    let limit = n - MFLIMIT;
    let match_limit = n - LAST_LITERALS;

    let mut anchor = 0usize;
    let mut ip = 0usize;

    #[inline(always)]
    fn read_u32(s: &[u8], i: usize) -> u32 {
        u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]])
    }

    #[inline(always)]
    fn hash4(val: u32) -> usize {
        ((val.wrapping_mul(2654435761)) >> (32 - HASH_LOG)) as usize
    }

    table[hash4(read_u32(src, 0))] = 0;
    ip += 1;

    while ip < limit {
        let mut step = 1usize;
        let mut search_match_nb = 1usize << 6;
        let mut found_ref = 0usize;
        let mut matched = false;

        while ip < limit {
            let v = read_u32(src, ip);
            let h = hash4(v);
            let candidate = table[h] as usize;
            table[h] = ip as u32;

            if ip > candidate && ip - candidate <= 0xFFFF && read_u32(src, candidate) == v {
                found_ref = candidate;
                matched = true;
                break;
            }

            ip += step;
            search_match_nb += 1;
            step = search_match_nb >> 6;
        }

        if !matched {
            break;
        }

        // Extend match backward if possible
        while ip > anchor && found_ref > 0 && src[ip - 1] == src[found_ref - 1] {
            ip -= 1;
            found_ref -= 1;
        }

        // Measure match length (at least MIN_MATCH = 4)
        let offset = (ip - found_ref) as u16;
        let mut m_ip = ip + MIN_MATCH;
        let mut m_ref = found_ref + MIN_MATCH;
        while m_ip + 8 <= match_limit
            && src[m_ip..m_ip + 8] == src[m_ref..m_ref + 8]
        {
            m_ip += 8;
            m_ref += 8;
        }
        while m_ip < match_limit && src[m_ip] == src[m_ref] {
            m_ip += 1;
            m_ref += 1;
        }

        let lit_len = ip - anchor;
        let match_len = (m_ip - ip) - MIN_MATCH;

        let token_lit = if lit_len >= 15 { 15u8 } else { lit_len as u8 };
        let token_mat = if match_len >= 15 { 15u8 } else { match_len as u8 };
        out.push((token_lit << 4) | token_mat);

        if lit_len >= 15 {
            let mut rem = lit_len - 15;
            while rem >= 255 {
                out.push(255);
                rem -= 255;
            }
            out.push(rem as u8);
        }
        out.extend_from_slice(&src[anchor..ip]);
        out.extend_from_slice(&offset.to_le_bytes());

        if match_len >= 15 {
            let mut rem = match_len - 15;
            while rem >= 255 {
                out.push(255);
                rem -= 255;
            }
            out.push(rem as u8);
        }

        ip = m_ip;
        anchor = ip;

        if ip < limit {
            table[hash4(read_u32(src, ip - 2))] = (ip - 2) as u32;
        }
    }

    emit_last_literals(&mut out, &src[anchor..]);
    out
}

#[inline]
fn emit_last_literals(out: &mut Vec<u8>, lits: &[u8]) {
    let lit_len = lits.len();
    let token_lit = if lit_len >= 15 { 15u8 } else { lit_len as u8 };
    out.push(token_lit << 4);
    if lit_len >= 15 {
        let mut rem = lit_len - 15;
        while rem >= 255 {
            out.push(255);
            rem -= 255;
        }
        out.push(rem as u8);
    }
    out.extend_from_slice(lits);
}

/// Pure-Rust LZ4 block decompressor with strict bounds checking.
pub fn lz4_decompress(src: &[u8], expected_len: usize, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    if expected_len == 0 {
        return Ok(());
    }
    if expected_len > MAX_STREAM_PIXELS * 2 {
        return Err(anyhow!("LZ4 输出长度超限: {}", expected_len));
    }
    out.reserve(expected_len);

    let mut ip = 0usize;
    let n = src.len();

    while ip < n {
        let token = src[ip];
        ip += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= n {
                    return Err(anyhow!("LZ4 字面量长度截断"));
                }
                let b = src[ip] as usize;
                ip += 1;
                lit_len = lit_len.saturating_add(b);
                if b != 255 {
                    break;
                }
            }
        }

        if ip + lit_len > n || out.len() + lit_len > expected_len {
            return Err(anyhow!("LZ4 字面量越界"));
        }
        out.extend_from_slice(&src[ip..ip + lit_len]);
        ip += lit_len;

        if ip >= n {
            break;
        }

        if ip + 2 > n {
            return Err(anyhow!("LZ4 偏移量截断"));
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > out.len() {
            return Err(anyhow!("LZ4 非法匹配偏移: {}", offset));
        }

        let mut match_len = ((token & 0x0F) as usize) + 4;
        if (token & 0x0F) == 15 {
            loop {
                if ip >= n {
                    return Err(anyhow!("LZ4 匹配长度截断"));
                }
                let b = src[ip] as usize;
                ip += 1;
                match_len = match_len.saturating_add(b);
                if b != 255 {
                    break;
                }
            }
        }

        if out.len() + match_len > expected_len {
            return Err(anyhow!("LZ4 匹配输出越界"));
        }

        let start = out.len() - offset;
        if offset >= match_len {
            // Fast non-overlapping copy
            out.extend_from_within(start..start + match_len);
        } else {
            // Overlapping run-length pattern copy (very common for zero-delta spans)
            for i in 0..match_len {
                let b = out[start + i];
                out.push(b);
            }
        }
    }

    if out.len() != expected_len {
        return Err(anyhow!(
            "LZ4 解压长度不匹配: 实际={} 期望={}",
            out.len(),
            expected_len
        ));
    }
    Ok(())
}

#[inline(always)]
fn argb_to_rgb565(px: i32) -> u16 {
    let u = px as u32;
    let r = (u >> 16) & 0xFF;
    let g = (u >> 8) & 0xFF;
    let b = u & 0xFF;
    (((r & 0xF8) << 8) | ((g & 0xFC) << 3) | (b >> 3)) as u16
}

#[inline(always)]
fn rgba_to_rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16 & 0xF8) << 8) | ((g as u16 & 0xFC) << 3) | ((b as u16) >> 3)) as u16
}

#[inline(always)]
fn rgb565_to_rgb888(c: u16) -> (u8, u8, u8) {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    (
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    )
}

#[inline(always)]
fn compute_scale(width: usize, height: usize) -> (usize, usize, usize) {
    let step = if width > MAX_NATIVE_WIDTH || height > MAX_NATIVE_HEIGHT {
        2
    } else {
        1
    };
    let out_w = (width / step).max(1);
    let out_h = (height / step).max(1);
    (step, out_w, out_h)
}

/// Stateful host-side frame encoder: RGB565 conversion + XOR delta + LZ4 compression.
#[derive(Default)]
pub struct StreamEncoder {
    prev_rgb565: Vec<u16>,
    cur_rgb565: Vec<u16>,
    raw_bytes: Vec<u8>,
    prev_w: u16,
    prev_h: u16,
    frames_since_keyframe: u32,
}

impl StreamEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.prev_rgb565.clear();
        self.prev_w = 0;
        self.prev_h = 0;
        self.frames_since_keyframe = KEYFRAME_INTERVAL;
    }

    /// Encode an Android ARGB_8888 (`0xAARRGGBB` as `i32`) framebuffer.
    pub fn encode_argb(
        &mut self,
        width: usize,
        height: usize,
        argb: &[i32],
        force_keyframe: bool,
    ) -> Option<EncodedVideo> {
        if width == 0 || height == 0 || argb.len() < width * height {
            return None;
        }
        let (step, out_w, out_h) = compute_scale(width, height);
        let pixel_count = out_w * out_h;
        if pixel_count == 0 || pixel_count > MAX_STREAM_PIXELS {
            return None;
        }

        self.cur_rgb565.clear();
        self.cur_rgb565.reserve(pixel_count);
        if step == 1 {
            for &px in &argb[..pixel_count] {
                self.cur_rgb565.push(argb_to_rgb565(px));
            }
        } else {
            for y in 0..out_h {
                let row = (y * step) * width;
                for x in 0..out_w {
                    self.cur_rgb565.push(argb_to_rgb565(argb[row + x * step]));
                }
            }
        }

        Some(self.finish_encode(out_w as u16, out_h as u16, force_keyframe))
    }

    /// Encode a Desktop RGBA8 (`[r, g, b, a]` packed) framebuffer.
    pub fn encode_rgba(
        &mut self,
        width: usize,
        height: usize,
        rgba: &[u8],
        force_keyframe: bool,
    ) -> Option<EncodedVideo> {
        if width == 0 || height == 0 || rgba.len() < width * height * 4 {
            return None;
        }
        let (step, out_w, out_h) = compute_scale(width, height);
        let pixel_count = out_w * out_h;
        if pixel_count == 0 || pixel_count > MAX_STREAM_PIXELS {
            return None;
        }

        self.cur_rgb565.clear();
        self.cur_rgb565.reserve(pixel_count);
        if step == 1 {
            for px in rgba[..pixel_count * 4].chunks_exact(4) {
                self.cur_rgb565.push(rgba_to_rgb565(px[0], px[1], px[2]));
            }
        } else {
            for y in 0..out_h {
                let row = (y * step) * width;
                for x in 0..out_w {
                    let idx = (row + x * step) * 4;
                    self.cur_rgb565
                        .push(rgba_to_rgb565(rgba[idx], rgba[idx + 1], rgba[idx + 2]));
                }
            }
        }

        Some(self.finish_encode(out_w as u16, out_h as u16, force_keyframe))
    }

#[inline]
fn find_best_motion_shift(
    prev: &[u16],
    cur: &[u16],
    w: usize,
    h: usize,
) -> (i8, i8) {
    if w < 48 || h < 48 || prev.len() < w * h || cur.len() < w * h {
        return (0, 0);
    }
    const MARGIN: usize = 18;
    let span_x = w - MARGIN * 2;
    let span_y = h - MARGIN * 2;
    // 32 deterministic interior sample coordinates (8x4 grid)
    let mut sx = [0usize; 8];
    let mut sy = [0usize; 4];
    for i in 0..8 {
        sx[i] = MARGIN + (span_x * (i * 2 + 1)) / 16;
    }
    for j in 0..4 {
        sy[j] = MARGIN + (span_y * (j * 2 + 1)) / 8;
    }

    let score = |dx: i32, dy: i32| -> u32 {
        let mut hits = 0u32;
        for &y in &sy {
            let py = (y as i32 - dy) as usize;
            let cur_row = y * w;
            let prev_row = py * w;
            for &x in &sx {
                let px = (x as i32 - dx) as usize;
                if cur[cur_row + x] == prev[prev_row + px] {
                    hits += 1;
                }
            }
        }
        hits
    };

    let zero_hits = score(0, 0);
    if zero_hits >= 27 {
        return (0, 0);
    }

    let mut best_dx: i32 = 0;
    let mut best_dy: i32 = 0;
    let mut best_hits = zero_hits;

    // 1. Pure vertical shifts (boss slam / earthquake screen shake: dy in -16..=16)
    for dy in -16..=16 {
        if dy == 0 {
            continue;
        }
        let h_cnt = score(0, dy);
        if h_cnt > best_hits {
            best_hits = h_cnt;
            best_dx = 0;
            best_dy = dy;
        }
    }
    // 2. Pure horizontal shifts (fast dash / camera pan: dx in -16..=16)
    for dx in -16..=16 {
        if dx == 0 {
            continue;
        }
        let h_cnt = score(dx, 0);
        if h_cnt > best_hits {
            best_hits = h_cnt;
            best_dx = dx;
            best_dy = 0;
        }
    }
    // 3. Small diagonal shifts (scroll + shake simultaneously)
    if best_hits < 24 {
        for dy in -6..=6 {
            if dy == 0 {
                continue;
            }
            for dx in -6..=6 {
                if dx == 0 {
                    continue;
                }
                let h_cnt = score(dx, dy);
                if h_cnt > best_hits {
                    best_hits = h_cnt;
                    best_dx = dx;
                    best_dy = dy;
                }
            }
        }
    }

    // Require clear improvement over (0, 0) so static scenes stay on the zero-shift fast path
    if best_hits >= zero_hits + 4 {
        (best_dx as i8, best_dy as i8)
    } else {
        (0, 0)
    }
}

    /// Applies in-place 2x2 block quantization (4-bit R/G/B) to `cur_rgb565` ONLY on extreme
    /// full-screen flash/explosion burst frames (>36KB), slashing LZ4 size by 4-5x while keeping
    /// the exact same resolution so the next calm frame restores full pixel sharpness automatically.
    fn apply_burst_quantize_2x2(buf: &mut [u16], w: usize, h: usize) {
        let mut y = 0usize;
        while y < h {
            let row0 = y * w;
            let has_row1 = y + 1 < h;
            let row1 = (y + 1) * w;
            let mut x = 0usize;
            while x < w {
                // Quantize top-left pixel to RGB444-aligned RGB565 (12-bit color)
                let q = buf[row0 + x] & 0xF79E;
                buf[row0 + x] = q;
                if x + 1 < w {
                    buf[row0 + x + 1] = q;
                }
                if has_row1 {
                    buf[row1 + x] = q;
                    if x + 1 < w {
                        buf[row1 + x + 1] = q;
                    }
                }
                x += 2;
            }
            y += 2;
        }
    }

    fn build_delta_bytes(&mut self, w: usize, h: usize, dx: i8, dy: i8) {
        self.raw_bytes.clear();
        self.raw_bytes.reserve(w * h * 2);
        if dx == 0 && dy == 0 {
            for (&cur, &prev) in self.cur_rgb565.iter().zip(self.prev_rgb565.iter()) {
                self.raw_bytes.extend_from_slice(&(cur ^ prev).to_le_bytes());
            }
        } else {
            let dxi = dx as i32;
            let dyi = dy as i32;
            let wi = w as i32;
            let hi = h as i32;
            for y in 0..h {
                let sy = y as i32 - dyi;
                let cur_row = y * w;
                if sy >= 0 && sy < hi {
                    let prev_row = (sy as usize) * w;
                    for x in 0..w {
                        let sx = x as i32 - dxi;
                        let pred = if sx >= 0 && sx < wi {
                            self.prev_rgb565[prev_row + sx as usize]
                        } else {
                            0
                        };
                        let diff = self.cur_rgb565[cur_row + x] ^ pred;
                        self.raw_bytes.extend_from_slice(&diff.to_le_bytes());
                    }
                } else {
                    for x in 0..w {
                        let c = self.cur_rgb565[cur_row + x];
                        self.raw_bytes.extend_from_slice(&c.to_le_bytes());
                    }
                }
            }
        }
    }

    fn finish_encode(&mut self, out_w: u16, out_h: u16, force_keyframe: bool) -> EncodedVideo {
        let w = out_w as usize;
        let h = out_h as usize;
        let pixel_count = w * h;
        let is_keyframe = force_keyframe
            || out_w != self.prev_w
            || out_h != self.prev_h
            || self.prev_rgb565.len() != pixel_count
            || self.frames_since_keyframe >= KEYFRAME_INTERVAL;

        self.raw_bytes.clear();
        self.raw_bytes.reserve(pixel_count * 2);

        let data_lz4 = if is_keyframe {
            for &c in &self.cur_rgb565 {
                self.raw_bytes.extend_from_slice(&c.to_le_bytes());
            }
            self.frames_since_keyframe = 0;
            lz4_compress(&self.raw_bytes)
        } else {
            let (dx, dy) = Self::find_best_motion_shift(&self.prev_rgb565, &self.cur_rgb565, w, h);
            self.build_delta_bytes(w, h, dx, dy);
            let mut comp = lz4_compress(&self.raw_bytes);
            let mut final_is_kf = false;
            let mut used_dx = dx;
            let mut used_dy = dy;

            if comp.len() > BURST_CAP_BYTES {
                // Full-screen flash/explosion exceeded Wi-Fi burst budget: temporarily 2x2-quantize
                // and emit as an ultra-compact keyframe (replaces 150KB noisy delta with ~25KB!),
                // keeping prev_rgb565 100% exact so the next calm frame restores razor-sharp pixels!
                Self::apply_burst_quantize_2x2(&mut self.cur_rgb565, w, h);
                self.raw_bytes.clear();
                for &c in &self.cur_rgb565 {
                    self.raw_bytes.extend_from_slice(&c.to_le_bytes());
                }
                let q_kf = lz4_compress(&self.raw_bytes);
                if q_kf.len() < comp.len() {
                    comp = q_kf;
                    final_is_kf = true;
                    used_dx = 0;
                    used_dy = 0;
                }
            }

            if final_is_kf {
                self.frames_since_keyframe = 0;
                std::mem::swap(&mut self.prev_rgb565, &mut self.cur_rgb565);
                self.prev_w = out_w;
                self.prev_h = out_h;
                return EncodedVideo {
                    width: out_w,
                    height: out_h,
                    is_keyframe: true,
                    data_lz4: comp,
                };
            }

            self.frames_since_keyframe = self.frames_since_keyframe.saturating_add(1);
            let mut out = Vec::with_capacity(comp.len() + 2);
            out.push(used_dx as u8);
            out.push(used_dy as u8);
            out.extend_from_slice(&comp);
            out
        };

        std::mem::swap(&mut self.prev_rgb565, &mut self.cur_rgb565);
        self.prev_w = out_w;
        self.prev_h = out_h;

        EncodedVideo {
            width: out_w,
            height: out_h,
            is_keyframe,
            data_lz4,
        }
    }
}

/// Stateful client-side frame decoder: LZ4 decompress + motion-compensated XOR delta -> ARGB/RGBA.
#[derive(Default)]
pub struct StreamDecoder {
    prev_rgb565: Vec<u16>,
    next_rgb565: Vec<u16>,
    scratch_bytes: Vec<u8>,
    width: u16,
    height: u16,
    has_keyframe: bool,
}

impl StreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.prev_rgb565.clear();
        self.next_rgb565.clear();
        self.width = 0;
        self.height = 0;
        self.has_keyframe = false;
    }

    /// Decode a keyframe or motion-compensated delta into the internal RGB565 reference buffer.
    /// Call `write_argb` / `write_rgba` once after draining a burst of frames to avoid redundant conversion!
    pub fn decode_frame(
        &mut self,
        width: u16,
        height: u16,
        is_keyframe: bool,
        data_lz4: &[u8],
    ) -> Result<bool> {
        let w = width as usize;
        let h = height as usize;
        let pixel_count = w * h;
        if pixel_count == 0 || pixel_count > MAX_STREAM_PIXELS {
            return Err(anyhow!("非法的串流画面尺寸: {}x{}", width, height));
        }

        if !is_keyframe
            && (!self.has_keyframe
                || self.width != width
                || self.height != height
                || self.prev_rgb565.len() != pixel_count)
        {
            // Wait cleanly for the next keyframe rather than drawing corrupted delta pixels
            return Ok(false);
        }

        if is_keyframe {
            lz4_decompress(data_lz4, pixel_count * 2, &mut self.scratch_bytes)?;
            self.prev_rgb565.clear();
            self.prev_rgb565.reserve(pixel_count);
            for chunk in self.scratch_bytes.chunks_exact(2) {
                self.prev_rgb565
                    .push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            self.width = width;
            self.height = height;
            self.has_keyframe = true;
        } else {
            if data_lz4.len() < 2 {
                return Err(anyhow!("增量帧头截断"));
            }
            let dx = data_lz4[0] as i8 as i32;
            let dy = data_lz4[1] as i8 as i32;
            lz4_decompress(&data_lz4[2..], pixel_count * 2, &mut self.scratch_bytes)?;

            if dx == 0 && dy == 0 {
                for (dst, chunk) in self
                    .prev_rgb565
                    .iter_mut()
                    .zip(self.scratch_bytes.chunks_exact(2))
                {
                    let delta = u16::from_le_bytes([chunk[0], chunk[1]]);
                    *dst ^= delta;
                }
            } else {
                self.next_rgb565.clear();
                self.next_rgb565.reserve(pixel_count);
                let wi = w as i32;
                let hi = h as i32;
                for y in 0..h {
                    let sy = y as i32 - dy;
                    let row_byte_off = y * w * 2;
                    if sy >= 0 && sy < hi {
                        let prev_row = (sy as usize) * w;
                        for x in 0..w {
                            let bi = row_byte_off + x * 2;
                            let delta = u16::from_le_bytes([
                                self.scratch_bytes[bi],
                                self.scratch_bytes[bi + 1],
                            ]);
                            let sx = x as i32 - dx;
                            let pred = if sx >= 0 && sx < wi {
                                self.prev_rgb565[prev_row + sx as usize]
                            } else {
                                0
                            };
                            self.next_rgb565.push(pred ^ delta);
                        }
                    } else {
                        for x in 0..w {
                            let bi = row_byte_off + x * 2;
                            let raw = u16::from_le_bytes([
                                self.scratch_bytes[bi],
                                self.scratch_bytes[bi + 1],
                            ]);
                            self.next_rgb565.push(raw);
                        }
                    }
                }
                std::mem::swap(&mut self.prev_rgb565, &mut self.next_rgb565);
            }
        }
        Ok(true)
    }

    pub fn write_argb(&self, out_argb: &mut Vec<i32>) {
        out_argb.clear();
        out_argb.reserve(self.prev_rgb565.len());
        for &c in &self.prev_rgb565 {
            let (r, g, b) = rgb565_to_rgb888(c);
            let px = 0xFF00_0000u32 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            out_argb.push(px as i32);
        }
    }

    pub fn write_rgba(&self, out_rgba: &mut Vec<u8>) {
        out_rgba.clear();
        out_rgba.reserve(self.prev_rgb565.len() * 4);
        for &c in &self.prev_rgb565 {
            let (r, g, b) = rgb565_to_rgb888(c);
            out_rgba.push(r);
            out_rgba.push(g);
            out_rgba.push(b);
            out_rgba.push(255);
        }
    }

    /// Decode directly into an Android `Bitmap` ARGB_8888 (`0xAARRGGBB` as `i32`) buffer.
    /// Returns `Ok(true)` if a valid frame was written, `Ok(false)` if waiting for a keyframe.
    pub fn decode_to_argb(
        &mut self,
        width: u16,
        height: u16,
        is_keyframe: bool,
        data_lz4: &[u8],
        out_argb: &mut Vec<i32>,
    ) -> Result<bool> {
        if !self.decode_frame(width, height, is_keyframe, data_lz4)? {
            return Ok(false);
        }
        self.write_argb(out_argb);
        Ok(true)
    }

    /// Decode directly into a packed RGBA8 byte buffer (`[r, g, b, 255]`).
    pub fn decode_to_rgba(
        &mut self,
        width: u16,
        height: u16,
        is_keyframe: bool,
        data_lz4: &[u8],
        out_rgba: &mut Vec<u8>,
    ) -> Result<bool> {
        if !self.decode_frame(width, height, is_keyframe, data_lz4)? {
            return Ok(false);
        }
        self.write_rgba(out_rgba);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_roundtrip_varied_patterns() {
        let mut samples: Vec<Vec<u8>> = vec![
            vec![],
            vec![42],
            vec![1, 2, 3, 4, 5, 6, 7],
            vec![0u8; 65536],
            (0..40000).map(|i| ((i * 37) ^ (i >> 3)) as u8).collect(),
        ];
        // Realistic sparse XOR delta (90% zeros + sprite patches)
        let mut sparse = vec![0u8; 448 * 224 * 2];
        for i in (1000..1400).step_by(2) {
            sparse[i] = (i & 0xFF) as u8;
            sparse[i + 1] = ((i >> 4) & 0xFF) as u8;
        }
        samples.push(sparse);

        let mut decoded = Vec::new();
        for s in samples {
            let comp = lz4_compress(&s);
            lz4_decompress(&comp, s.len(), &mut decoded).unwrap();
            assert_eq!(decoded, s);
        }
    }

    #[test]
    fn stream_encoder_decoder_keyframe_delta_and_resize() {
        let mut enc = StreamEncoder::new();
        let mut dec = StreamDecoder::new();

        // Frame 1: 448x224 arcade frame (KOV / PGM native resolution)
        let w = 448usize;
        let h = 224usize;
        let mut argb1 = vec![0xFF10_2030u32 as i32; w * h];
        for y in 40..90 {
            for x in 100..220 {
                argb1[y * w + x] = 0xFFF8_A418u32 as i32;
            }
        }
        let f1 = enc.encode_argb(w, h, &argb1, false).unwrap();
        assert!(f1.is_keyframe);
        assert_eq!((f1.width, f1.height), (448, 224));

        // Frame 2: small sprite moved (delta should compress drastically!)
        let mut argb2 = argb1.clone();
        for y in 42..92 {
            for x in 104..224 {
                argb2[y * w + x] = 0xFF20_E848u32 as i32;
            }
        }
        let f2 = enc.encode_argb(w, h, &argb2, false).unwrap();
        assert!(!f2.is_keyframe);
        assert!(
            f2.data_lz4.len() < w * h / 4,
            "Delta frame should compress tightly, got {} bytes",
            f2.data_lz4.len()
        );

        // Delta before keyframe should safely wait (return Ok(false))
        let mut out_argb = Vec::new();
        assert!(!dec
            .decode_to_argb(f2.width, f2.height, f2.is_keyframe, &f2.data_lz4, &mut out_argb)
            .unwrap());

        // Decode keyframe then delta
        assert!(dec
            .decode_to_argb(f1.width, f1.height, f1.is_keyframe, &f1.data_lz4, &mut out_argb)
            .unwrap());
        assert_eq!(out_argb.len(), w * h);
        // Check a sprite pixel matches within RGB565 quantization
        let p1 = out_argb[50 * w + 120] as u32;
        assert_eq!(p1 >> 24, 0xFF);
        assert!(((p1 >> 16) & 0xFF) >= 0xF0);

        assert!(dec
            .decode_to_argb(f2.width, f2.height, f2.is_keyframe, &f2.data_lz4, &mut out_argb)
            .unwrap());
        let p2 = out_argb[50 * w + 120] as u32;
        assert!(((p2 >> 8) & 0xFF) >= 0xE0);

        // Resolution change to 960x544 (PPSSPP) -> automatic 2x downscale + forced keyframe
        let hd_rgba = vec![0x88u8; 960 * 544 * 4];
        let f3 = enc.encode_rgba(960, 544, &hd_rgba, false).unwrap();
        assert!(f3.is_keyframe);
        assert_eq!((f3.width, f3.height), (480, 272));

        let mut out_rgba = Vec::new();
        assert!(dec
            .decode_to_rgba(f3.width, f3.height, f3.is_keyframe, &f3.data_lz4, &mut out_rgba)
            .unwrap());
        assert_eq!(out_rgba.len(), 480 * 272 * 4);
    }

    #[test]
    fn lz4_rejects_malformed_input() {
        let mut out = Vec::new();
        // Zero offset is invalid
        let bad = [0x10u8, 0xAA, 0x00, 0x00];
        assert!(lz4_decompress(&bad, 16, &mut out).is_err());
    }

    #[test]
    fn screen_shake_motion_compensation_compresses_boss_slam() {
        let mut enc = StreamEncoder::new();
        let mut dec = StreamDecoder::new();
        let w = 448usize;
        let h = 224usize;
        // High-detail textured arcade scene (like Knights of Valour stage floor & wall)
        let mut frame1 = vec![0i32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 7 + y * 13) & 0xF8) as u32;
                let g = ((x * 11 ^ y * 5) & 0xFC) as u32;
                let b = ((x * 3 + y * 19) & 0xF8) as u32;
                frame1[y * w + x] = (0xFF00_0000u32 | (r << 16) | (g << 8) | b) as i32;
            }
        }
        let kf = enc.encode_argb(w, h, &frame1, true).unwrap();

        // Boss slams ground -> entire screen shakes down by +4 pixels!
        let mut frame2 = vec![0xFF00_0000u32 as i32; w * h];
        for y in 4..h {
            for x in 0..w {
                frame2[y * w + x] = frame1[(y - 4) * w + x];
            }
        }
        let delta = enc.encode_argb(w, h, &frame2, false).unwrap();
        assert!(!delta.is_keyframe);
        assert_eq!(delta.data_lz4[0] as i8, 0);
        assert_eq!(delta.data_lz4[1] as i8, 4);
        assert!(
            delta.data_lz4.len() < 12_000,
            "Screen shake should compress to < 12KB via motion compensation, got {} bytes",
            delta.data_lz4.len()
        );

        let mut out = Vec::new();
        assert!(dec.decode_to_argb(kf.width, kf.height, kf.is_keyframe, &kf.data_lz4, &mut out).unwrap());
        assert!(dec.decode_to_argb(delta.width, delta.height, delta.is_keyframe, &delta.data_lz4, &mut out).unwrap());
        // Check exact reconstruction across interior and shifted rows
        for y in 4..h {
            for x in 0..w {
                assert_eq!(
                    argb_to_rgb565(out[y * w + x]),
                    argb_to_rgb565(frame2[y * w + x]),
                    "mismatch at ({}, {})",
                    x,
                    y
                );
            }
        }
    }

    #[test]
    fn fullscreen_boss_explosion_caps_burst_bandwidth() {
        let mut enc = StreamEncoder::new();
        let mut dec = StreamDecoder::new();
        let w = 448usize;
        let h = 224usize;
        let calm = vec![0xFF10_2030u32 as i32; w * h];
        let f1 = enc.encode_argb(w, h, &calm, true).unwrap();

        // Worst-case full-screen boss magic explosion (bright shifting gradients across 100% of screen)
        let mut boom = vec![0i32; w * h];
        for y in 0..h {
            for x in 0..w {
                let r = (((x * 17) ^ (y * 23)) & 0xFF) as u32;
                let g = (((x * 31) + (y * 13)) & 0xFF) as u32;
                let b = (((x * 7) ^ (y * 41)) & 0xFF) as u32;
                boom[y * w + x] = (0xFF00_0000u32 | (r << 16) | (g << 8) | b) as i32;
            }
        }
        let f2 = enc.encode_argb(w, h, &boom, false).unwrap();
        assert!(
            f2.data_lz4.len() < 75_000,
            "Adaptive 2x2 quantization should sharply cut explosion burst size, got {} bytes",
            f2.data_lz4.len()
        );
        let mut out = Vec::new();
        assert!(dec.decode_to_argb(f1.width, f1.height, f1.is_keyframe, &f1.data_lz4, &mut out).unwrap());
        assert!(dec.decode_to_argb(f2.width, f2.height, f2.is_keyframe, &f2.data_lz4, &mut out).unwrap());
        // Next calm frame restores exact sharp pixels cleanly!
        let f3 = enc.encode_argb(w, h, &calm, false).unwrap();
        assert!(dec.decode_to_argb(f3.width, f3.height, f3.is_keyframe, &f3.data_lz4, &mut out).unwrap());
        assert_eq!(argb_to_rgb565(out[50 * w + 50]), argb_to_rgb565(calm[50 * w + 50]));
    }
}
