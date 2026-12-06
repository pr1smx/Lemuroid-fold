use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

pub const ANDROID_AUDIO_RATE: f64 = 48000.0;

pub struct AudioRing {
    pub cons: HeapCons<i16>,
}

impl AudioRing {
    pub fn create() -> (Self, AudioProducer) {
        // ~200ms stereo i16 buffer at 48kHz
        let cap = (ANDROID_AUDIO_RATE as usize) * 2 / 5;
        let rb = HeapRb::<i16>::new(cap.max(16384));
        let (prod, cons) = rb.split();
        let producer = AudioProducer {
            prod,
            source_rate: 44100.0,
            target_rate: ANDROID_AUDIO_RATE,
            phase: 0.0,
            last_l: 0.0,
            last_r: 0.0,
            max_queued_samples: ((ANDROID_AUDIO_RATE as usize) * 2 * 95 / 1000).max(4096),
        };
        (Self { cons }, producer)
    }

    pub fn pull(&mut self, out: &mut [i16]) -> usize {
        self.cons.pop_slice(out)
    }
}

pub struct AudioProducer {
    prod: HeapProd<i16>,
    source_rate: f64,
    target_rate: f64,
    phase: f64,
    last_l: f32,
    last_r: f32,
    max_queued_samples: usize,
}

impl AudioProducer {
    pub fn set_source_sample_rate(&mut self, rate: f64) {
        if (8000.0..=192000.0).contains(&rate) {
            self.source_rate = rate;
        }
    }

    pub fn push_i16_stereo(&mut self, interleaved: &[i16]) {
        if interleaved.len() < 2 || self.prod.occupied_len() > self.max_queued_samples {
            return;
        }
        let ratio = self.source_rate / self.target_rate;
        let frames = interleaved.len() / 2;

        if (ratio - 1.0).abs() < 0.001 {
            let _ = self.prod.push_slice(interleaved);
            return;
        }

        let mut idx = 0usize;
        while idx < frames {
            let cur_l = interleaved[idx * 2] as f32;
            let cur_r = interleaved[idx * 2 + 1] as f32;
            while self.phase < 1.0 {
                let t = self.phase as f32;
                let out_l = (self.last_l + (cur_l - self.last_l) * t).clamp(-32768.0, 32767.0) as i16;
                let out_r = (self.last_r + (cur_r - self.last_r) * t).clamp(-32768.0, 32767.0) as i16;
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
