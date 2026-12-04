// SPDX-License-Identifier: GPL-3.0-or-later
//
// Sample conversion and pitch shifting.
//
// libpiper has no pitch control. The provider shifts pitch by a factor p by
// asking libpiper for speech that is p times longer (length_scale * p) and
// then resampling it by p, which brings the duration back and multiplies the
// pitch by p. Formants move with the pitch, which is acceptable for the
// moderate range a screen reader uses (capital letters, voice variants).
// The resampler keeps state across chunks so streaming output stays seamless.

pub struct Resampler {
    step: f64,
    pos: f64,
    tail: Vec<f32>,
}

impl Resampler {
    pub fn new(step: f64) -> Resampler {
        Resampler { step, pos: 0.0, tail: Vec::new() }
    }

    pub fn is_identity(&self) -> bool {
        (self.step - 1.0).abs() < 1e-3
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        let mut buf = std::mem::take(&mut self.tail);
        buf.extend_from_slice(input);
        // cubic (Catmull-Rom) interpolation needs samples i-1 .. i+2
        let at = |i: isize| -> f32 {
            if i < 0 {
                buf[0]
            } else {
                buf[(i as usize).min(buf.len() - 1)]
            }
        };
        while self.pos + 2.0 < buf.len() as f64 {
            let i = self.pos.floor() as isize;
            let t = (self.pos - i as f64) as f32;
            let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            let v = p1
                + 0.5
                    * t
                    * (p2 - p0
                        + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3
                            + t * (3.0 * (p1 - p2) + p3 - p0)));
            out.push(v);
            self.pos += self.step;
        }
        // keep one sample of history before the next position
        let keep_from = (self.pos.floor() as usize).saturating_sub(1).min(buf.len());
        self.tail = buf.split_off(keep_from);
        self.pos -= keep_from as f64;
    }
}

/// f32 [-1, 1] -> S16LE bytes, appended to `out`.
pub fn to_s16le(samples: &[f32], out: &mut Vec<u8>) {
    out.reserve(samples.len() * 2);
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// Map Spiel's pitch (0..2, 1 = normal) to a frequency factor: half an
/// octave down to half an octave up.
pub fn pitch_factor(pitch: f32) -> f64 {
    let p = if pitch.is_finite() { pitch.clamp(0.0, 2.0) } else { 1.0 };
    2f64.powf((p as f64 - 1.0) * 0.5)
}

/// Map Spiel's rate (0.1..10, 1 = normal) to a length_scale multiplier.
pub fn rate_factor(rate: f32) -> f32 {
    let r = if rate.is_finite() { rate.clamp(0.1, 10.0) } else { 1.0 };
    1.0 / r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, sr: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / sr).sin() as f32).collect()
    }

    fn zero_crossings(s: &[f32]) -> usize {
        s.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count()
    }

    #[test]
    fn resampling_in_chunks_shifts_pitch_and_length() {
        let input = sine(200.0, 22050.0, 22050);
        let mut r = Resampler::new(1.25);
        let mut out = Vec::new();
        for c in input.chunks(777) {
            r.process(c, &mut out);
        }
        let expect = (22050.0 / 1.25) as isize;
        assert!((out.len() as isize - expect).abs() < 8, "{} vs {}", out.len(), expect);
        // 200 Hz played 1.25x faster is 250 Hz: ~250 rising crossings per
        // 22050 output samples, scaled to the shorter output.
        let zc = zero_crossings(&out) as f64 * 22050.0 / out.len() as f64;
        assert!((zc - 250.0).abs() < 3.0, "{zc}");
    }

    #[test]
    fn identity_passthrough() {
        let mut r = Resampler::new(1.0);
        let mut out = Vec::new();
        r.process(&[0.1, 0.2], &mut out);
        assert_eq!(out, vec![0.1, 0.2]);
    }

    #[test]
    fn factors() {
        assert!((pitch_factor(1.0) - 1.0).abs() < 1e-9);
        assert!((pitch_factor(2.0) - 2f64.sqrt()).abs() < 1e-9);
        assert_eq!(rate_factor(2.0), 0.5);
        assert_eq!(rate_factor(f32::NAN), 1.0);
    }

    #[test]
    fn s16_clamps() {
        let mut b = Vec::new();
        to_s16le(&[2.0, -2.0, 0.0], &mut b);
        assert_eq!(b, vec![0xff, 0x7f, 0x01, 0x80, 0, 0]);
    }
}
