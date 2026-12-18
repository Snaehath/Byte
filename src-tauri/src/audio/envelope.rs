//! Voice envelope: a compact timeline of how a synthesized reply sounds, so the
//! orb can move with the voice while it plays.
//!
//! For every frame (~60 per second) it measures overall loudness plus energy in
//! three bands that roughly follow speech: low (voicing / vowel body), mid
//! (formants, where most of the "shape" of a word lives) and high (sibilants and
//! consonant bursts like "s", "t", "ch"). Values are normalized per reply and
//! quantized to 0-255 to keep the IPC payload small.

use std::path::Path;

use serde::Serialize;

/// Frames per second in the envelope; matches a typical display refresh.
const FRAME_RATE: f32 = 60.0;

#[derive(Debug, Clone, Serialize)]
pub struct VoiceEnvelope {
    /// Milliseconds between frames.
    pub hop_ms: f32,
    /// Interleaved frames: [energy, low, mid, high] per frame, each 0-255.
    pub frames: Vec<u8>,
}

/// RBJ biquad filter (direct form I).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

enum Kind {
    Low,
    Band,
    High,
}

impl Biquad {
    fn new(kind: Kind, sample_rate: f32, freq: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * (freq / sample_rate).min(0.49);
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2) = match kind {
            Kind::Low => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::High => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
            Kind::Band => (alpha, 0.0, -alpha),
        };
        let a0 = 1.0 + alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Read a WAV file and build its envelope. Returns `None` if the file can't be
/// read; the orb then simply falls back to its normal speaking animation.
pub fn from_wav(path: &Path) -> Option<VoiceEnvelope> {
    let mut reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            reader.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * scale).collect()
        }
    };
    let mono: Vec<f32> = interleaved
        .chunks(channels)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect();

    Some(analyze(&mono, spec.sample_rate as f32))
}

fn analyze(samples: &[f32], sample_rate: f32) -> VoiceEnvelope {
    let hop = ((sample_rate / FRAME_RATE).round() as usize).max(1);
    let hop_ms = hop as f32 * 1000.0 / sample_rate;

    let mut low = Biquad::new(Kind::Low, sample_rate, 450.0, 0.707);
    let mut mid = Biquad::new(Kind::Band, sample_rate, 1400.0, 0.8);
    let mut high = Biquad::new(Kind::High, sample_rate, 3200.0, 0.707);

    // Raw RMS per frame: [energy, low, mid, high]
    let mut raw: Vec<[f32; 4]> = Vec::with_capacity(samples.len() / hop + 1);
    for chunk in samples.chunks(hop) {
        let mut acc = [0.0f32; 4];
        for &x in chunk {
            let (l, m, h) = (low.process(x), mid.process(x), high.process(x));
            acc[0] += x * x;
            acc[1] += l * l;
            acc[2] += m * m;
            acc[3] += h * h;
        }
        let n = chunk.len() as f32;
        raw.push(acc.map(|v| (v / n).sqrt()));
    }

    // Normalize each band against a loud-but-not-peak reference (95th
    // percentile) so a single plosive doesn't flatten the rest of the reply.
    let mut refs = [0.0f32; 4];
    for (band, r) in refs.iter_mut().enumerate() {
        let mut vals: Vec<f32> = raw.iter().map(|f| f[band]).collect();
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((vals.len() as f32 * 0.95) as usize).min(vals.len().saturating_sub(1));
        *r = vals.get(idx).copied().unwrap_or(0.0).max(1e-4);
    }

    let mut frames = Vec::with_capacity(raw.len() * 4);
    for f in &raw {
        for band in 0..4 {
            // Gate out room noise / silence, then a gentle curve so quiet
            // syllables still register.
            let v = (f[band] / refs[band]).clamp(0.0, 1.0);
            let v = ((v - 0.04) / 0.96).max(0.0).powf(0.8);
            frames.push((v * 255.0).round() as u8);
        }
    }

    VoiceEnvelope { hop_ms, frames }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, sr: f32, secs: f32) -> Vec<f32> {
        (0..(sr * secs) as usize)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin() * 0.5)
            .collect()
    }

    fn band_mean(env: &VoiceEnvelope, band: usize) -> f32 {
        let vals: Vec<f32> = env.frames.chunks(4).skip(3).map(|f| f[band] as f32).collect();
        vals.iter().sum::<f32>() / vals.len() as f32
    }

    #[test]
    fn frame_count_matches_duration() {
        let sr = 22050.0;
        let env = analyze(&tone(200.0, sr, 1.0), sr);
        assert_eq!(env.frames.len() % 4, 0);
        let n = env.frames.len() / 4;
        assert!((59..=61).contains(&n), "got {n} frames");
        assert!((env.hop_ms - 16.67).abs() < 0.2);
    }

    #[test]
    fn silence_is_zero() {
        let env = analyze(&vec![0.0; 22050], 22050.0);
        assert!(env.frames.iter().all(|&v| v == 0));
    }

    #[test]
    fn bands_follow_frequency() {
        let sr = 22050.0;
        // Low tone then high tone: low band should dominate the first half,
        // high band the second half.
        let mut s = tone(150.0, sr, 0.5);
        s.extend(tone(5000.0, sr, 0.5));
        let env = analyze(&s, sr);
        let half = env.frames.len() / 8 * 4;
        let first = VoiceEnvelope { hop_ms: env.hop_ms, frames: env.frames[..half].to_vec() };
        let second = VoiceEnvelope { hop_ms: env.hop_ms, frames: env.frames[half..].to_vec() };
        assert!(band_mean(&first, 1) > band_mean(&first, 3) * 3.0);
        assert!(band_mean(&second, 3) > band_mean(&second, 1) * 3.0);
    }
}
