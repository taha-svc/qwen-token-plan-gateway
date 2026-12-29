//! Audio for `/v1/realtime`: the formats OpenAI clients speak, and streaming conversion to and
//! from what Token Plan speaks (16 kHz PCM16 in, 24 kHz PCM16 out, both mono little-endian).
//!
//! OpenAI's PCM is always 24 kHz, so every PCM client needs 24 → 16 kHz on the way in; G.711
//! (telephony, 8 kHz) needs a codec and a resample both ways.

use serde_json::{Value, json};

/// Token Plan's input and output sample rates (from the B0 probe and the docs).
pub const UPSTREAM_IN_RATE: u32 = 16_000;
pub const UPSTREAM_OUT_RATE: u32 = 24_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    /// Signed 16-bit little-endian mono at `rate` Hz.
    Pcm16 { rate: u32 },
    /// G.711 µ-law, 8 kHz.
    Pcmu,
    /// G.711 A-law, 8 kHz.
    Pcma,
}

/// Sample rates accepted for `audio/pcm`. OpenAI documents only 24 kHz; the others save a
/// client a conversion when it already has audio at that rate.
const PCM_RATES: [u32; 5] = [8_000, 16_000, 24_000, 44_100, 48_000];

impl AudioFormat {
    pub const OPENAI_DEFAULT: Self = Self::Pcm16 { rate: 24_000 };

    pub fn rate(self) -> u32 {
        match self {
            Self::Pcm16 { rate } => rate,
            Self::Pcmu | Self::Pcma => 8_000,
        }
    }

    /// The GA form: `{"type": "audio/pcm", "rate": 24000}`, `{"type": "audio/pcmu"}`, ...
    pub fn from_ga(v: &Value) -> Result<Self, String> {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("audio/pcm");
        match ty {
            "audio/pcm" => {
                let rate = match v.get("rate") {
                    None | Some(Value::Null) => 24_000,
                    Some(r) => r
                        .as_u64()
                        .and_then(|r| u32::try_from(r).ok())
                        .filter(|r| PCM_RATES.contains(r))
                        .ok_or_else(|| format!("audio/pcm rate must be one of {PCM_RATES:?}"))?,
                };
                Ok(Self::Pcm16 { rate })
            }
            "audio/pcmu" => Ok(Self::Pcmu),
            "audio/pcma" => Ok(Self::Pcma),
            other => Err(format!(
                "unsupported audio format {other:?}; use audio/pcm, audio/pcmu or audio/pcma"
            )),
        }
    }

    pub fn to_ga(self) -> Value {
        match self {
            Self::Pcm16 { rate } => json!({ "type": "audio/pcm", "rate": rate }),
            Self::Pcmu => json!({ "type": "audio/pcmu" }),
            Self::Pcma => json!({ "type": "audio/pcma" }),
        }
    }

    /// The beta form: `pcm16` (24 kHz), `g711_ulaw`, `g711_alaw`.
    pub fn from_beta(s: &str) -> Result<Self, String> {
        match s {
            "pcm16" | "pcm" => Ok(Self::OPENAI_DEFAULT),
            "g711_ulaw" => Ok(Self::Pcmu),
            "g711_alaw" => Ok(Self::Pcma),
            other => Err(format!(
                "unsupported audio format {other:?}; use pcm16, g711_ulaw or g711_alaw"
            )),
        }
    }

    pub fn to_beta(self) -> &'static str {
        match self {
            Self::Pcm16 { .. } => "pcm16",
            Self::Pcmu => "g711_ulaw",
            Self::Pcma => "g711_alaw",
        }
    }

    fn decode(self, bytes: &[u8]) -> Vec<i16> {
        match self {
            Self::Pcm16 { .. } => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect(),
            Self::Pcmu => bytes.iter().map(|&b| ulaw_decode(b)).collect(),
            Self::Pcma => bytes.iter().map(|&b| alaw_decode(b)).collect(),
        }
    }

    fn encode(self, samples: &[i16]) -> Vec<u8> {
        match self {
            Self::Pcm16 { .. } => samples.iter().flat_map(|s| s.to_le_bytes()).collect(),
            Self::Pcmu => samples.iter().map(|&s| ulaw_encode(s)).collect(),
            Self::Pcma => samples.iter().map(|&s| alaw_encode(s)).collect(),
        }
    }

    /// Bytes per second of this format, for measuring how much audio passed.
    pub fn bytes_per_second(self) -> u32 {
        match self {
            Self::Pcm16 { rate } => rate * 2,
            Self::Pcmu | Self::Pcma => 8_000,
        }
    }
}

/// Converts a stream of audio chunks from one format to another, keeping resampler state
/// across chunks (no clicks at chunk boundaries) and an odd trailing PCM byte for the next one.
pub struct Transcoder {
    from: AudioFormat,
    to: AudioFormat,
    resampler: Option<Resampler>,
    carry: Option<u8>,
}

impl Transcoder {
    pub fn new(from: AudioFormat, to: AudioFormat) -> Self {
        let resampler = (from.rate() != to.rate()).then(|| Resampler::new(from.rate(), to.rate()));
        Self {
            from,
            to,
            resampler,
            carry: None,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        self.from == self.to
    }

    pub fn process(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.is_passthrough() {
            return chunk.to_vec();
        }
        let joined;
        let mut bytes = chunk;
        if let Some(b) = self.carry.take() {
            joined = [&[b][..], chunk].concat();
            bytes = &joined;
        }
        if matches!(self.from, AudioFormat::Pcm16 { .. }) && bytes.len() % 2 == 1 {
            self.carry = bytes.last().copied();
            bytes = &bytes[..bytes.len() - 1];
        }
        let samples = self.from.decode(bytes);
        let samples = match &mut self.resampler {
            Some(r) => r.process(&samples),
            None => samples,
        };
        self.to.encode(&samples)
    }

    /// The resampler's delayed tail, at the end of a turn or response.
    pub fn flush(&mut self) -> Vec<u8> {
        self.carry = None;
        match &mut self.resampler {
            Some(r) => self.to.encode(&r.flush()),
            None => Vec::new(),
        }
    }
}

/// Streaming rational resampler: a windowed-sinc low-pass FIR split into `up` polyphase
/// branches, evaluated only at the output instants (input position `n * down / up`).
///
/// Positions are counted in the input stream padded with `taps_per_phase - 1` leading zeros,
/// so output `n` reads padded indices `base ..= base + pad` where `base = n * down / up`.
pub struct Resampler {
    up: u64,
    down: u64,
    taps_per_phase: usize,
    /// `phases[p][j]` weighs input `base - j` for an output at phase `p`.
    phases: Vec<Vec<f32>>,
    /// The padded input from padded index `history_start` on.
    history: Vec<f32>,
    history_start: u64,
    /// Real (unpadded) inputs received so far.
    consumed: u64,
    produced: u64,
}

/// Zero crossings of the sinc on each side, per sample of the slower of the two rates.
const HALF_WIDTH: usize = 16;

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        assert!(from > 0 && to > 0, "sample rates must be positive");
        let g = gcd(from as u64, to as u64);
        let (up, down) = (to as u64 / g, from as u64 / g);
        // Cut off just below the lower of the two Nyquist rates, at the upsampled rate.
        let cutoff = 0.92 / up.max(down) as f64;
        let taps_per_phase = 2 * HALF_WIDTH * (down as usize).div_ceil(up as usize);
        let len = taps_per_phase * up as usize;
        let centre = (len - 1) as f64 / 2.0;
        let proto: Vec<f64> = (0..len)
            .map(|i| {
                let t = i as f64 - centre;
                let sinc = if t == 0.0 {
                    cutoff
                } else {
                    (std::f64::consts::PI * cutoff * t).sin() / (std::f64::consts::PI * t)
                };
                let w = 2.0 * std::f64::consts::PI * i as f64 / (len - 1) as f64;
                sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos()) // Blackman window
            })
            .collect();
        // Each phase gets unity DC gain, which also undoes the zero-stuffing loss.
        let phases = (0..up as usize)
            .map(|p| {
                let taps: Vec<f64> = (0..taps_per_phase).map(|j| proto[p + j * up as usize]).collect();
                let sum: f64 = taps.iter().sum();
                taps.iter().map(|t| (t / sum) as f32).collect()
            })
            .collect();
        let mut r = Self {
            up,
            down,
            taps_per_phase,
            phases,
            history: Vec::new(),
            history_start: 0,
            consumed: 0,
            produced: 0,
        };
        r.reset();
        r
    }

    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        self.history.extend(input.iter().map(|&s| s as f32));
        self.consumed += input.len() as u64;
        let pad = (self.taps_per_phase - 1) as u64;
        let mut out = Vec::with_capacity((input.len() as u64 * self.up / self.down) as usize + 1);
        loop {
            let pos = self.produced * self.down;
            let base = pos / self.up;
            if base >= self.consumed {
                break;
            }
            let newest = (base + pad - self.history_start) as usize;
            let acc: f32 = self.phases[(pos % self.up) as usize]
                .iter()
                .enumerate()
                .map(|(j, c)| c * self.history[newest - j])
                .sum();
            out.push(acc.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            self.produced += 1;
        }
        // The next output reads from padded index `next_base` on; drop everything before it.
        let next_base = self.produced * self.down / self.up;
        let drop = ((next_base - self.history_start) as usize).min(self.history.len());
        self.history.drain(..drop);
        self.history_start += drop as u64;
        out
    }

    /// Pushes zeros through so the filter's delayed tail comes out, then starts afresh.
    pub fn flush(&mut self) -> Vec<i16> {
        let tail = self.process(&vec![0; self.taps_per_phase / 2]);
        self.reset();
        tail
    }

    fn reset(&mut self) {
        self.history = vec![0.0; self.taps_per_phase - 1];
        self.history_start = 0;
        self.consumed = 0;
        self.produced = 0;
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

// G.711 (ITU-T), the reference bit manipulations.

fn ulaw_decode(b: u8) -> i16 {
    let b = !b;
    let sign = b & 0x80;
    let exponent = (b >> 4) & 0x07;
    let mantissa = b & 0x0F;
    let magnitude = ((((mantissa as i32) << 3) + 0x84) << exponent) - 0x84;
    (if sign != 0 { -magnitude } else { magnitude }) as i16
}

fn ulaw_encode(s: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32_635;
    let mut v = s as i32;
    let sign = if v < 0 {
        v = -v;
        0x80
    } else {
        0
    };
    v = v.min(CLIP) + BIAS;
    let exponent = (7 - (v.leading_zeros() as i32 - 17)).clamp(0, 7);
    let mantissa = (v >> (exponent + 3)) & 0x0F;
    !(sign | ((exponent as u8) << 4) | mantissa as u8)
}

fn alaw_decode(b: u8) -> i16 {
    let b = b ^ 0x55;
    let sign = b & 0x80;
    let exponent = (b >> 4) & 0x07;
    let mantissa = (b & 0x0F) as i32;
    let magnitude = if exponent == 0 {
        (mantissa << 4) + 8
    } else {
        ((mantissa << 4) + 0x108) << (exponent - 1)
    };
    (if sign != 0 { magnitude } else { -magnitude }) as i16
}

fn alaw_encode(s: i16) -> u8 {
    let mut v = s as i32;
    let sign = if v >= 0 {
        0x80
    } else {
        v = -v - 1;
        0
    };
    v = v.min(32_767);
    let byte = if v < 256 {
        (v >> 4) as u8
    } else {
        let exponent = (31 - v.leading_zeros() as i32 - 7).clamp(1, 7);
        ((exponent as u8) << 4) | ((v >> (exponent + 3)) & 0x0F) as u8
    };
    (sign | byte) ^ 0x55
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, secs: f64, amp: f64) -> Vec<i16> {
        (0..(rate as f64 * secs) as usize)
            .map(|i| (amp * (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin()) as i16)
            .collect()
    }

    fn rms(x: &[i16]) -> f64 {
        (x.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// Amplitude of `hz` in `x` by correlation (a one-bin DFT).
    fn tone(x: &[i16], rate: u32, hz: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64;
            re += s as f64 * w.cos();
            im += s as f64 * w.sin();
        }
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    }

    #[test]
    fn length_follows_the_rate_ratio_for_any_chunking() {
        for (from, to) in [
            (24_000, 16_000),
            (8_000, 16_000),
            (24_000, 8_000),
            (16_000, 24_000),
            (44_100, 16_000),
        ] {
            let input = sine(from, 440.0, 1.0, 8000.0);
            let mut whole = Resampler::new(from, to);
            let a = whole.process(&input);
            let mut chunked = Resampler::new(from, to);
            let mut b = Vec::new();
            // Odd chunk sizes, including ones smaller than the filter.
            for c in input.chunks(37) {
                b.extend(chunked.process(c));
            }
            assert_eq!(a, b, "{from}->{to}: chunking changes the output");
            let expected = input.len() as u64 * to as u64 / from as u64;
            assert!(
                (a.len() as i64 - expected as i64).abs() <= 1,
                "{from}->{to}: {} vs {expected}",
                a.len()
            );
        }
    }

    #[test]
    fn keeps_the_passband_and_removes_what_would_alias() {
        let mut r = Resampler::new(24_000, 16_000);
        let out = r.process(&sine(24_000, 1_000.0, 1.0, 10_000.0));
        // Skip the filter's start-up; a 1 kHz tone keeps its level.
        let amp = tone(&out[400..], 16_000, 1_000.0);
        assert!((amp - 10_000.0).abs() < 300.0, "1 kHz amplitude {amp}");
        // 10 kHz is above the new Nyquist (8 kHz); it must not fold down to 6 kHz.
        let mut r = Resampler::new(24_000, 16_000);
        let out = r.process(&sine(24_000, 10_000.0, 1.0, 10_000.0));
        assert!(rms(&out[400..]) < 150.0, "aliasing left {} rms", rms(&out[400..]));
    }

    #[test]
    fn flush_emits_the_tail_so_nothing_is_lost() {
        let mut r = Resampler::new(24_000, 8_000);
        let input = sine(24_000, 300.0, 0.1, 9000.0);
        let mut out = r.process(&input);
        let body_energy: f64 = out.iter().map(|&s| (s as f64).powi(2)).sum();
        out.extend(r.flush());
        let all_energy: f64 = out.iter().map(|&s| (s as f64).powi(2)).sum();
        assert!(all_energy > body_energy, "the flushed tail carries the delayed signal");
        // After a flush the resampler starts again from silence.
        assert_eq!(
            r.process(&[0; 300]).iter().copied().map(i32::from).map(i32::abs).max(),
            Some(0)
        );
    }

    #[test]
    fn g711_round_trips_within_its_quantisation() {
        for s in [-32_000i16, -8_000, -1_000, -100, -1, 0, 1, 100, 1_000, 8_000, 32_000] {
            for (enc, dec) in [
                (ulaw_encode as fn(i16) -> u8, ulaw_decode as fn(u8) -> i16),
                (alaw_encode, alaw_decode),
            ] {
                let back = dec(enc(s)) as i32;
                let tolerance = (s as i32).abs() / 16 + 16;
                assert!((back - s as i32).abs() <= tolerance, "{s} -> {back}");
            }
        }
        // Known code points: µ-law 0xFF and A-law 0xD5 are (near) silence.
        assert_eq!(ulaw_decode(0xFF), 0);
        assert!(alaw_decode(0xD5).abs() <= 8);
    }

    #[test]
    fn transcoder_handles_odd_bytes_and_formats() {
        let pcm = AudioFormat::encode(AudioFormat::OPENAI_DEFAULT, &sine(24_000, 440.0, 0.2, 5000.0));
        let mut t = Transcoder::new(AudioFormat::OPENAI_DEFAULT, AudioFormat::Pcm16 { rate: 16_000 });
        let mut out = Vec::new();
        for c in pcm.chunks(333) {
            out.extend(t.process(c));
        }
        assert_eq!(out.len() % 2, 0);
        assert!((out.len() as i64 / 2 - 3200).abs() <= 2, "{} samples", out.len() / 2);

        let mut to_ulaw = Transcoder::new(AudioFormat::Pcm16 { rate: 24_000 }, AudioFormat::Pcmu);
        let ulaw = to_ulaw.process(&pcm);
        assert!((ulaw.len() as i64 - 1600).abs() <= 1);
        let mut back = Transcoder::new(AudioFormat::Pcmu, AudioFormat::Pcm16 { rate: 16_000 });
        assert!((back.process(&ulaw).len() as i64 / 2 - 3200).abs() <= 2);

        assert!(Transcoder::new(AudioFormat::OPENAI_DEFAULT, AudioFormat::OPENAI_DEFAULT).is_passthrough());
    }

    #[test]
    fn parses_both_dialects() {
        assert_eq!(
            AudioFormat::from_ga(&json!({"type": "audio/pcm", "rate": 24000})),
            Ok(AudioFormat::OPENAI_DEFAULT)
        );
        assert_eq!(
            AudioFormat::from_ga(&json!({"type": "audio/pcmu"})),
            Ok(AudioFormat::Pcmu)
        );
        assert!(AudioFormat::from_ga(&json!({"type": "audio/pcm", "rate": 22050})).is_err());
        assert!(AudioFormat::from_ga(&json!({"type": "audio/opus"})).is_err());
        assert_eq!(AudioFormat::from_beta("g711_alaw"), Ok(AudioFormat::Pcma));
        assert_eq!(AudioFormat::Pcmu.to_beta(), "g711_ulaw");
        assert_eq!(
            AudioFormat::Pcm16 { rate: 16000 }.to_ga(),
            json!({"type": "audio/pcm", "rate": 16000})
        );
    }
}
