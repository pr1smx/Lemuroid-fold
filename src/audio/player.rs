use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Lock-free audio producer passed to LibretroCore audio callbacks.
pub struct AudioProducer {
    prod: HeapProd<f32>,
    source_rate: f64,
    target_rate: f64,
    phase: f64,
    last_l: f32,
    last_r: f32,
    max_queued_samples: usize,
}

impl AudioProducer {
    pub fn set_source_sample_rate(&mut self, rate: f64) {
        if rate >= 8000.0 && rate <= 192000.0 {
            self.source_rate = rate;
        }
    }

    pub fn push_i16_stereo(&mut self, interleaved: &[i16]) {
        if interleaved.len() < 2 {
            return;
        }
        // Prevent latency buildup: if queue exceeds ~90ms, drop incoming chunk
        if self.prod.occupied_len() > self.max_queued_samples {
            return;
        }

        let ratio = self.source_rate / self.target_rate;
        let frames = interleaved.len() / 2;

        if (ratio - 1.0).abs() < 0.001 {
            for frame in 0..frames {
                let l = interleaved[frame * 2] as f32 / 32768.0;
                let r = interleaved[frame * 2 + 1] as f32 / 32768.0;
                let _ = self.prod.try_push(l);
                let _ = self.prod.try_push(r);
            }
            return;
        }

        // Linear interpolation resampling to device sample rate
        let mut idx = 0usize;
        while idx < frames {
            let cur_l = interleaved[idx * 2] as f32 / 32768.0;
            let cur_r = interleaved[idx * 2 + 1] as f32 / 32768.0;
            while self.phase < 1.0 {
                let t = self.phase as f32;
                let out_l = self.last_l + (cur_l - self.last_l) * t;
                let out_r = self.last_r + (cur_r - self.last_r) * t;
                let _ = self.prod.try_push(out_l);
                let _ = self.prod.try_push(out_r);
                self.phase += ratio;
            }
            self.phase -= 1.0;
            self.last_l = cur_l;
            self.last_r = cur_r;
            idx += 1;
        }
    }
}

pub struct AudioPlayer {
    _stream: cpal::Stream,
    volume_bits: Arc<AtomicU32>,
    target_rate: f64,
}

impl AudioPlayer {
    pub fn start(initial_volume: f32) -> Result<(Self, AudioProducer)> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("未找到可用的音频输出设备"))?;
        let supported = device.default_output_config()?;
        let channels = supported.channels() as usize;
        let target_rate = supported.sample_rate().0 as f64;

        // ~200ms ring buffer capacity (stereo f32)
        let cap = ((target_rate as usize) * 2 / 5).max(8192);
        let rb = HeapRb::<f32>::new(cap);
        let (prod, cons) = rb.split();

        let volume_bits = Arc::new(AtomicU32::new(initial_volume.clamp(0.0, 1.0).to_bits()));
        let vol_clone = Arc::clone(&volume_bits);

        let config: cpal::StreamConfig = supported.clone().into();
        let err_fn = |err| tracing::warn!("音频流错误: {}", err);

        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => {
                let mut cons = cons;
                device.build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        fill_f32(&mut cons, data, channels, &vol_clone);
                    },
                    err_fn,
                    None,
                )?
            }
            cpal::SampleFormat::I16 => {
                let mut cons = cons;
                device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        let vol = f32::from_bits(vol_clone.load(Ordering::Relaxed));
                        for frame in data.chunks_mut(channels.max(1)) {
                            let l = cons.try_pop().unwrap_or(0.0) * vol;
                            let r = cons.try_pop().unwrap_or(0.0) * vol;
                            let li = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
                            let ri = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
                            if frame.len() >= 2 {
                                frame[0] = li;
                                frame[1] = ri;
                                for s in &mut frame[2..] {
                                    *s = 0;
                                }
                            } else if let Some(s) = frame.first_mut() {
                                *s = ((li as i32 + ri as i32) / 2) as i16;
                            }
                        }
                    },
                    err_fn,
                    None,
                )?
            }
            cpal::SampleFormat::U16 => {
                let mut cons = cons;
                device.build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        let vol = f32::from_bits(vol_clone.load(Ordering::Relaxed));
                        for frame in data.chunks_mut(channels.max(1)) {
                            let l = cons.try_pop().unwrap_or(0.0) * vol;
                            let r = cons.try_pop().unwrap_or(0.0) * vol;
                            let lu = ((l.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                            let ru = ((r.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                            if frame.len() >= 2 {
                                frame[0] = lu;
                                frame[1] = ru;
                                for s in &mut frame[2..] {
                                    *s = 32768;
                                }
                            } else if let Some(s) = frame.first_mut() {
                                *s = ((lu as u32 + ru as u32) / 2) as u16;
                            }
                        }
                    },
                    err_fn,
                    None,
                )?
            }
            other => return Err(anyhow!("不支持的音频采样格式: {:?}", other)),
        };

        stream.play()?;

        let producer = AudioProducer {
            prod,
            source_rate: 44100.0,
            target_rate,
            phase: 0.0,
            last_l: 0.0,
            last_r: 0.0,
            // ~95ms stereo f32 cap to keep latency crisp
            max_queued_samples: ((target_rate as usize) * 2 * 95 / 1000).max(4096),
        };

        Ok((
            Self {
                _stream: stream,
                volume_bits,
                target_rate,
            },
            producer,
        ))
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn sample_rate(&self) -> f64 {
        self.target_rate
    }
}

fn fill_f32(cons: &mut HeapCons<f32>, data: &mut [f32], channels: usize, vol_bits: &AtomicU32) {
    let vol = f32::from_bits(vol_bits.load(Ordering::Relaxed));
    let ch = channels.max(1);
    for frame in data.chunks_mut(ch) {
        let l = cons.try_pop().unwrap_or(0.0) * vol;
        let r = cons.try_pop().unwrap_or(0.0) * vol;
        if frame.len() >= 2 {
            frame[0] = l;
            frame[1] = r;
            for s in &mut frame[2..] {
                *s = 0.0;
            }
        } else if let Some(s) = frame.first_mut() {
            *s = (l + r) * 0.5;
        }
    }
}
