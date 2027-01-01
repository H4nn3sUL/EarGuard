use crate::config::{Mode, Profile};
use std::{collections::VecDeque, f64::consts::PI};

pub fn db(x: f64) -> f32 {
    (20.0 * x.max(1e-8).log10()) as f32
}
pub fn amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.)
}

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}
impl Biquad {
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
    fn k_shelf(fs: f64) -> Self {
        let k = (PI * 1681.974450955533 / fs).tan();
        let q = 0.7071752369554196;
        let vh = 10_f64.powf(3.999843853973347 / 20.);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1. + k / q + k * k;
        Self {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2. * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2. * (k * k - 1.) / a0, (1. - k / q + k * k) / a0],
            z: [0.; 2],
        }
    }
    fn k_highpass(fs: f64) -> Self {
        let k = (PI * 38.13547087602444 / fs).tan();
        let q = 0.5003270373238773;
        let a0 = 1. + k / q + k * k;
        Self {
            b: [1., -2., 1.],
            a: [2. * (k * k - 1.) / a0, (1. - k / q + k * k) / a0],
            z: [0.; 2],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Reading {
    pub lufs: f32,
    pub rms: f32,
    pub peak: f32,
    pub dose: f32,
    pub status: u8,
    pub context: u8,
}
impl Default for Reading {
    fn default() -> Self {
        Self {
            lufs: -100.,
            rms: -160.,
            peak: -160.,
            dose: 0.,
            status: 0,
            context: 0,
        }
    }
}
pub fn context_name(c: u8) -> &'static str {
    match c {
        0 => "Stille",
        1 => "Sprache?",
        2 => "Musik?",
        _ => "Impuls",
    }
}
pub fn status_name(s: u8) -> &'static str {
    match s {
        0 => "Entspannt",
        1 => "Grenzwertig",
        _ => "Zu laut / Peak",
    }
}

const TAPS: usize = 12;
struct Channel {
    shelf: Biquad,
    hp: Biquad,
    hist: [f64; TAPS],
    weight: f64,
}
pub struct Meter {
    channels: Vec<Channel>,
    energy: Vec<f64>,
    pos: usize,
    filled: usize,
    sum: f64,
    raw: f64,
    raw_n: usize,
    peak: f64,
    prev_peak: f32,
    phases: [[f64; TAPS]; 3],
    hop: usize,
    fs: usize,
    dose: f64,
    crossings: usize,
    prev: f64,
    diff: f64,
}
impl Meter {
    pub fn new(fs: usize, count: usize, mask: u32) -> Self {
        let mut bits = (0..32).filter(|i| mask & (1u32 << i) != 0);
        let channels = (0..count)
            .map(|i| {
                let bit = if mask != 0 {
                    bits.next().unwrap_or(i as u32)
                } else {
                    i as u32
                };
                // Windows speaker positions: LFE excluded, surround channels weighted +1.5 dB.
                let weight = if mask == 0 {
                    if i == 3 && count >= 6 {
                        0.
                    } else {
                        1.
                    }
                } else {
                    match bit {
                        3 => 0.,
                        4 | 5 | 9 | 10 => 1.41,
                        _ => 1.,
                    }
                };
                Channel {
                    shelf: Biquad::k_shelf(fs as f64),
                    hp: Biquad::k_highpass(fs as f64),
                    hist: [0.; TAPS],
                    weight,
                }
            })
            .collect();
        let mut phases = [[0.; TAPS]; 3];
        for (p, coeff) in phases.iter_mut().enumerate() {
            let frac = (p + 1) as f64 / 4.;
            for (i, c) in coeff.iter_mut().enumerate() {
                let t = i as f64 - 5. - frac;
                let sinc = if t.abs() < 1e-9 {
                    1.
                } else {
                    (PI * t).sin() / (PI * t)
                };
                let w = 0.42 - 0.5 * (2. * PI * i as f64 / (TAPS - 1) as f64).cos()
                    + 0.08 * (4. * PI * i as f64 / (TAPS - 1) as f64).cos();
                *c = sinc * w;
            }
            let total: f64 = coeff.iter().sum();
            for c in coeff {
                *c /= total;
            }
        }
        Self {
            channels,
            energy: vec![0.; fs * 3],
            pos: 0,
            filled: 0,
            sum: 0.,
            raw: 0.,
            raw_n: 0,
            peak: 0.,
            prev_peak: -100.,
            phases,
            hop: 0,
            fs,
            dose: 0.,
            crossings: 0,
            prev: 0.,
            diff: 0.,
        }
    }
    pub fn reset_dose(&mut self) {
        self.dose = 0.;
    }
    // One interleaved frame. All storage is allocated at construction.
    pub fn push(&mut self, frame: &[f32], warning: f32) -> Option<Reading> {
        let mut e = 0.;
        let mut mono = 0.;
        for (ch, &sample) in self.channels.iter_mut().zip(frame) {
            let x = if sample.is_finite() {
                sample as f64
            } else {
                0.
            };
            mono += x;
            self.raw += x * x;
            self.peak = self.peak.max(x.abs());
            ch.hist.copy_within(1.., 0);
            ch.hist[TAPS - 1] = x;
            for phase in &self.phases {
                let v: f64 = ch.hist.iter().zip(phase).map(|(a, b)| a * b).sum();
                self.peak = self.peak.max(v.abs());
            }
            let y = ch.shelf.tick(x);
            let y = ch.hp.tick(y);
            e += ch.weight * y * y;
        }
        self.raw_n += frame.len();
        mono /= frame.len().max(1) as f64;
        if (mono >= 0.) != (self.prev >= 0.) {
            self.crossings += 1;
        }
        self.diff += (mono - self.prev).powi(2);
        self.prev = mono;
        self.sum += e - self.energy[self.pos];
        self.energy[self.pos] = e;
        self.pos = (self.pos + 1) % self.energy.len();
        self.filled = (self.filled + 1).min(self.energy.len());
        self.hop += 1;
        if self.hop < self.fs / 10 {
            return None;
        }
        // EBU short-term window is 3 s. Suppress startup until the window is full.
        let lufs = if self.filled < self.energy.len() || self.sum <= 1e-10 {
            -100.
        } else {
            (-0.691 + 10. * (self.sum / self.energy.len() as f64).log10()) as f32
        };
        let rms = db((self.raw / self.raw_n.max(1) as f64).sqrt());
        let peak = db(self.peak);
        let impulsive = peak > -12. && (peak - self.prev_peak > 12. || peak - rms > 18.);
        // Relative digital exposure indicator, not a medical dose or SPL measurement.
        if lufs > -20. {
            self.dose += (self.hop as f64 / self.fs as f64) * 2_f64.powf((lufs as f64 + 20.) / 3.)
                / 3600.
                * 100.;
        }
        let status = if peak >= warning || impulsive {
            2
        } else if lufs > -20. || self.dose >= 50. {
            1
        } else {
            0
        };
        let context = if impulsive {
            3
        } else if rms < -55. {
            0
        } else if self.crossings as f64 / (self.hop as f64) > 0.035 && self.diff > 0.00001 {
            1
        } else {
            2
        };
        let r = Reading {
            lufs,
            rms,
            peak,
            dose: self.dose as f32,
            status,
            context,
        };
        self.prev_peak = peak;
        self.peak = 0.;
        self.raw = 0.;
        self.raw_n = 0;
        self.crossings = 0;
        self.diff = 0.;
        self.hop = 0;
        Some(r)
    }
}

// Five milliseconds of look-ahead. Storage is allocated only at initialization.
pub struct Processor {
    gain: f32,
    limit: f32,
    attack: f32,
    release: f32,
    gain_smooth: f32,
    delay: Vec<[f32; 8]>,
    peaks: VecDeque<(u64, f32)>,
    index: u64,
}
impl Processor {
    pub fn new(fs: usize) -> Self {
        let coeff = |seconds: f32| (-1. / (seconds * fs as f32)).exp();
        let length = (fs / 200).max(1) + 1;
        Self {
            gain: 1.,
            limit: 1.,
            attack: coeff(0.001),
            release: coeff(0.25),
            gain_smooth: coeff(1.5),
            delay: vec![[0.; 8]; length],
            peaks: VecDeque::with_capacity(length + 1),
            index: 0,
        }
    }
    pub fn process(&mut self, frame: &mut [f32], mode: Mode, p: &Profile, reading: Reading) {
        let length = self.delay.len();
        let slot = (self.index % length as u64) as usize;
        let delayed = self.delay[slot];
        self.delay[slot].fill(0.);
        self.delay[slot][..frame.len()].copy_from_slice(frame);
        let peak = frame.iter().fold(0.0_f32, |a, x| a.max(x.abs()));
        while self.peaks.back().is_some_and(|(_, v)| *v <= peak) {
            self.peaks.pop_back();
        }
        self.peaks.push_back((self.index, peak));
        let oldest = self.index.saturating_sub((length - 1) as u64);
        while self.peaks.front().is_some_and(|(i, _)| *i < oldest) {
            self.peaks.pop_front();
        }
        let future_peak = self.peaks.front().map_or(0., |(_, v)| *v);
        self.index += 1;
        if mode == Mode::Monitor {
            self.gain = 1.;
            self.limit = 1.;
            frame.copy_from_slice(&delayed[..frame.len()]);
            return;
        }
        let desired = if mode == Mode::Smart && reading.lufs > -60. {
            let delta = (p.target - reading.lufs).clamp(-12., 6.);
            if p.context && reading.context == 2 {
                amp(delta.min(0.))
            } else {
                amp(delta)
            }
        } else {
            1.
        };
        self.gain = self.gain_smooth * self.gain + (1. - self.gain_smooth) * desired;
        let peak = future_peak * self.gain;
        let ceiling = amp(p.ceiling);
        // A 6 dB soft knee approaches the ceiling before the transient arrives.
        let over = db(peak as f64) - p.ceiling;
        let reduction = if over <= -3. {
            0.
        } else if over < 3. {
            (over + 3.).powi(2) / 12.
        } else {
            over
        };
        let target = amp(-reduction);
        let c = if target < self.limit {
            self.attack
        } else {
            self.release
        };
        self.limit = c * self.limit + (1. - c) * target;
        for (x, d) in frame.iter_mut().zip(delayed) {
            // Sample-domain safety clamp also covers abrupt ceiling changes.
            *x = (d * self.gain * self.limit).clamp(-ceiling, ceiling);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    fn profile() -> Profile {
        Config::load(std::path::Path::new("__earguard_test_missing__.json"))
            .profile()
            .clone()
    }
    #[test]
    fn short_term_sine_is_in_expected_range() {
        let fs = 48000;
        let mut m = Meter::new(fs, 1, 0);
        let mut r = Reading::default();
        for i in 0..fs * 4 {
            let x = (0.1 * (2. * PI * 1000. * i as f64 / fs as f64).sin()) as f32;
            if let Some(v) = m.push(&[x], -3.) {
                r = v;
            }
        }
        assert!((r.lufs + 23.).abs() < 0.3, "LUFS {}", r.lufs);
        assert!((r.rms + 23.01).abs() < 0.1);
        assert!((r.peak + 20.).abs() < 0.2);
    }
    #[test]
    fn detects_intersample_peak() {
        let mut m = Meter::new(48000, 1, 0);
        let mut peak = -160_f32;
        for i in 0..4800 {
            let x = (0.9 * (2. * PI * 12000. * i as f64 / 48000. + PI / 4.).sin()) as f32;
            if let Some(r) = m.push(&[x], -3.) {
                peak = r.peak;
            }
        }
        assert!(peak > db(0.9 / 2_f64.sqrt()) + 1., "{peak}");
    }
    #[test]
    fn guard_limits_transient_and_monitor_preserves_samples() {
        let p = profile();
        let mut guard = Processor::new(48000);
        let mut bypass = Processor::new(48000);
        let mut out_peak = 0_f32;
        let mut bypass_peak = 0_f32;
        for i in 0..2000 {
            let x = if i == 500 { 1. } else { 0.01 };
            let mut a = [x];
            let mut b = [x];
            guard.process(&mut a, Mode::PeakGuard, &p, Reading::default());
            bypass.process(&mut b, Mode::Monitor, &p, Reading::default());
            out_peak = out_peak.max(a[0].abs());
            bypass_peak = bypass_peak.max(b[0].abs());
        }
        assert!(out_peak <= amp(p.ceiling) + 1e-5);
        assert_eq!(bypass_peak, 1.);
    }
    #[test]
    fn smart_gain_changes_slowly() {
        let p = profile();
        let mut proc = Processor::new(48000);
        let r = Reading {
            lufs: -35.,
            context: 1,
            ..Reading::default()
        };
        let mut first = 0.;
        let mut last = 0.;
        for i in 0..48000 {
            let mut a = [0.01];
            proc.process(&mut a, Mode::Smart, &p, r);
            if i == 1000 {
                first = a[0];
            }
            if i == 47999 {
                last = a[0];
            }
        }
        assert!(first > 0.01 && first < 0.0105);
        assert!(last > first && last < 0.02);
    }
}
