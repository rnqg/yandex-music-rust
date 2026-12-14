use super::super::arrangement::Deck;
use symphonia::core::dsp::{complex::Complex, fft::Fft};

#[derive(Default)]
pub(super) struct Space {
    detector: super::partials::Detector,
    removed: Vec<f32>,
    scores: Vec<f32>,
    hop: usize,
}

impl Space {
    pub fn analyse(
        bed: &[f32],
        voice: &[f32],
        muted: &[f32],
        rate: u32,
        channels: usize,
        active: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        if bed.len() != voice.len()
            || bed.len() != muted.len()
            || !(1..=2).contains(&channels)
            || !(8000..=96000).contains(&rate)
        {
            return Err("Несовместимые дорожки вокала и инструментов".into());
        }
        let frames = bed.len() / channels;
        let size = match rate {
            ..=16000 => 1024,
            16001..=32000 => 2048,
            32001..=64000 => 4096,
            _ => 8192,
        };
        let hop = size / 4;
        if frames < size || voice.iter().step_by(9).all(|x| x.abs() < 0.003) {
            return Ok(Self::default());
        }
        let win: Vec<_> = (0..size)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos())
            .collect();
        let fft = Fft::new(size);
        let mut removed = vec![0.0; bed.len()];
        let mut scores = Vec::new();
        let mut spectra = vec![vec![Complex::default(); size]; channels];
        let mut detector = super::partials::Detector::default();
        let mut singers = vec![vec![Complex::default(); size]; channels];
        let mut guide = vec![Complex::default(); size];
        let mut mask = vec![0.0; size / 2 + 1];
        let mut powers = vec![[0.0_f32; 4]; size / 2 + 2];
        let mut current = vec![0.0; size / 2 + 1];
        let hz = rate as f32 / size as f32;
        let first = (105.0 / hz).ceil() as usize;
        let last = ((7200.0 / hz) as usize).min(size / 2 - 1);
        let mut previous = 0.0;
        for start in (hop..frames + size).step_by(hop) {
            if !active() {
                return Err("Подготовка сведения отменена".into());
            }
            let i0 = size.saturating_sub(start);
            let stop = (frames + size - start).min(size);
            powers.fill([0.0; 4]);
            for (ch, source) in spectra.iter_mut().enumerate() {
                let solo = &mut singers[ch];
                solo.fill(Complex::default());
                guide.fill(Complex::default());
                source.fill(Complex::default());
                for i in i0..stop {
                    let k = (start + i - size) * channels + ch;
                    source[i].re = bed[k] * win[i];
                    solo[i].re = voice[k] * win[i];
                    guide[i].re = muted[k] * win[i];
                }
                fft.fft_inplace(source);
                fft.fft_inplace(solo);
                fft.fft_inplace(&mut guide);
                for k in 0..=size / 2 {
                    let power = |x: Complex| x.re * x.re + x.im * x.im;
                    powers[k + 1][0] += power(source[k]);
                    powers[k + 1][1] += power(solo[k]);
                    powers[k + 1][2] += power(guide[k]);
                    powers[k + 1][3] += source[k].re * guide[k].re + source[k].im * guide[k].im;
                }
            }
            let norm = 1.0 / (0.1875 * (size * size * channels) as f32);
            detector.observe(
                &powers[1..],
                (hz, norm),
                start,
                &fft,
                [&spectra, &singers],
                &win,
            );
            for k in 1..powers.len() {
                for ch in 0..4 {
                    powers[k][ch] += powers[k - 1][ch];
                }
            }
            let scale = norm;
            let voice_power = (powers[last + 1][1] - powers[first][1]) * scale;
            let gate = super::smooth(0.000008, 0.00028, voice_power);
            let mut interference = 0.0;
            for k in first..=last {
                let freq = hz * k as f32;
                let width = ((24.7 + 0.108 * freq) * 0.55 / hz).round().max(1.0) as usize;
                let low = k.saturating_sub(width);
                let high = (k + width + 1).min(powers.len() - 1);
                let [music, vocal, other, shared] =
                    std::array::from_fn(|j| (powers[high][j] - powers[low][j]) * scale);
                let overlap = (music * vocal).sqrt() / (music + vocal + 0.000006);
                let voiced = vocal / (vocal + 0.000004 + 0.002 * voice_power);
                let presence =
                    super::smooth(100.0, 215.0, freq) * (1.0 - super::smooth(4600.0, 7200.0, freq));
                let coherence = shared / (music * other + 1.0e-12).sqrt();
                let leakage = super::smooth(0.26, 0.84, coherence) * other
                    / (other + 0.38 * music + 0.000006);
                let [bed, _, guide, cross]: [f32; 4] =
                    std::array::from_fn(|j| (powers[k + 2][j] - powers[k - 1][j]) * scale);
                let aligned = cross / (bed * guide + 1.0e-13).sqrt();
                let partial =
                    super::smooth(0.18, 0.80, aligned) * guide / (guide + 0.09 * bed + 0.000002);
                let notch = voiced * (0.14 + 0.61 * overlap);
                let spill = (0.70 * leakage).max(0.94 * partial);
                current[k] = gate * presence * (notch + (1.0 - notch) * spill);
                let source = (powers[k + 1][1] - powers[k][1]) * scale;
                interference += source * music / (music + vocal + 0.000002) * presence;
            }
            let risk = gate * interference / (voice_power + 0.000008);
            previous += 0.4 * (risk - previous);
            scores.push(previous);
            for k in first..=last {
                let wanted = 0.25 * current[k - 1] + 0.5 * current[k] + 0.25 * current[k + 1];
                let speed = if wanted > mask[k] { 0.64 } else { 0.16 };
                mask[k] += speed * (wanted - mask[k]);
            }
            for (ch, source) in spectra.iter_mut().enumerate() {
                for k in 0..=size / 2 {
                    let z = source[k];
                    source[k] = Complex::new(z.re * mask[k], z.im * mask[k]);
                    if k > 0 && k < size / 2 {
                        source[size - k] = Complex::new(source[k].re, -source[k].im);
                    }
                }
                fft.ifft_inplace(source);
                for i in i0..stop {
                    removed[(start + i - size) * channels + ch] += source[i].re * win[i] / 1.5;
                }
            }
        }
        Ok(Self {
            detector,
            removed,
            scores,
            hop,
        })
    }

    pub fn correction(&self, index: usize) -> f32 {
        self.removed.get(index).copied().unwrap_or(0.0)
    }

    fn risk(&self, frame: usize) -> f32 {
        if self.hop == 0 {
            return 0.0;
        }
        self.scores
            .get(frame / self.hop + 1)
            .copied()
            .unwrap_or(0.0)
    }
}

#[derive(Default)]
pub(in crate::crossfade) struct Voices([Space; 2]);

impl Voices {
    pub fn analyse(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        active: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        Ok(Self([
            Space::analyse(a.harmonic, b.vocals, a.vocals, rate, channels, active)?,
            Space::analyse(b.harmonic, a.vocals, b.vocals, rate, channels, active)?,
        ]))
    }
    pub(super) fn take_exposure(
        &mut self,
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
    ) -> [super::partials::Exposure; 2] {
        let [left, right] = &mut self.0;
        [
            std::mem::take(&mut left.detector).finish([a, b], left.hop, rate, channels),
            std::mem::take(&mut right.detector).finish([b, a], right.hop, rate, channels),
        ]
    }
    pub fn correction(&self, deck: usize, index: usize) -> f32 {
        self.0[deck].correction(index)
    }
    pub fn risk(&self, frame: usize, first: f32, second: f32) -> f32 {
        self.0[0].risk(frame) * first + self.0[1].risk(frame) * second
    }
}

#[derive(Clone, Copy, Default)]
struct Balance {
    bed: f32,
    lead: f32,
    focus: f32,
}

pub(super) struct Foreground {
    frames: Vec<Balance>,
    step: usize,
    channels: usize,
}

impl Foreground {
    pub(super) fn levels(h: &[f32], v: &[f32], mix: &[f32]) -> [f32; 4] {
        let dot = |x: &[f32], y: &[f32]| {
            x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32
        };
        let hh = dot(h, h);
        let vv = dot(v, v);
        let hv = dot(h, v);
        let det = hh * vv - hv * hv;
        if det < 1e-10 || det < 0.88 * hh * vv {
            return [0.0; 4];
        }
        let hm = dot(h, mix);
        let vm = dot(v, mix);
        let bed = ((vv * hm - hv * vm) / det).clamp(0.0, 1.5);
        let lead = ((hh * vm - hv * hm) / det).clamp(0.0, 3.0);
        [bed, lead, bed * hh.sqrt(), lead * vv.sqrt()]
    }

    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        raw: &[f32],
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        let step = (rate as usize / 5).max(1) * channels;
        let n = a.pcm.len() / step;
        if n < 12 {
            return None;
        }
        let voice = super::activity::detect(b, rate, channels);
        let mut frames = vec![Balance::default(); n];
        let mut permitted = vec![false; n];
        let mut run = 0;
        let mut best = 0;
        let rms =
            |data: &[f32]| (data.iter().map(|x| x * x).sum::<f32>() / data.len() as f32).sqrt();
        for (i, frame) in frames.iter_mut().enumerate().take(n - 2).skip(1) {
            let at = (i - 1) * step..(i + 2) * step;
            let h = &a.harmonic[at.clone()];
            let v = &b.vocals[at.clone()];
            let [bed, lead, music, singing] = Self::levels(h, v, &raw[at.clone()]);
            let norm = rms(&raw[at.clone()]);
            let prob = voice
                .get((i - 1) * 5..(i + 2) * 5)
                .map_or(0.0, |p| p.iter().sum::<f32>() / 15.0);
            let dominance = music / (singing + 0.006);
            let level = rms(v);
            let clear = rms(&a.vocals[at]) < 0.5 * level;
            permitted[i] = clear && lead > 0.4 && bed > 0.25;
            if !clear
                || prob < 0.35
                || level < 0.022
                || music < 0.075
                || music < 0.36 * norm
                || lead < 0.50
                || bed < 0.32
                || dominance < 1.35
            {
                run = 0;
                continue;
            }
            run += 1;
            best = best.max(run);
            let depth = super::smooth(1.05, 2.0, dominance) * super::smooth(0.23, 0.52, prob);
            let target = (0.46 * norm).min(0.15);
            *frame = Balance {
                bed: depth * bed * 0.57,
                lead: depth
                    * ((target - singing) / level)
                        .clamp(0.0, 1.2)
                        .min((2.7 - lead).max(0.0)),
                focus: depth,
            };
        }
        if best < 5 {
            return None;
        }
        let original = frames.clone();
        for (i, frame) in frames.iter_mut().enumerate() {
            let s = i.saturating_sub(3);
            let e = (i + 4).min(n);
            if original[s..e].iter().filter(|x| x.focus > 0.0).count() < 3 {
                *frame = Balance::default();
                continue;
            }
            let weights = [1.0, 2.0, 3.0, 4.0, 3.0, 2.0, 1.0];
            let avg = |field: fn(&Balance) -> f32| {
                original[s..e]
                    .iter()
                    .enumerate()
                    .map(|(j, x)| field(x) * weights[s + j + 3 - i])
                    .sum::<f32>()
                    / 16.0
            };
            frame.bed = avg(|x| x.bed);
            frame.lead = if permitted[i] { avg(|x| x.lead) } else { 0.0 };
        }
        Some(Self {
            frames,
            step,
            channels,
        })
    }

    pub(super) fn loss(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32]) -> f32 {
        let mut total = 0.0;
        let mut cost = 0.0;
        for (i, frame) in self
            .frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.focus > 0.0)
        {
            let span = i * self.step..(i + 1) * self.step;
            let [_, _, h, v] = Self::levels(
                &a.harmonic[span.clone()],
                &b.vocals[span.clone()],
                &mix[span],
            );
            cost += frame.focus * super::smooth(0.75, 2.45, h / (v + 0.006));
            total += frame.focus;
        }
        cost / total.max(4.0)
    }

    pub(super) fn apply(&self, a: Deck<'_>, b: Deck<'_>, mix: &mut [f32], strength: f32) {
        let end = self.frames.len() * self.step;
        for (i, chunk) in mix[..end].chunks_exact_mut(self.channels).enumerate() {
            let t = i * self.channels;
            let k = t / self.step;
            let prev = self.frames[k];
            let next = self.frames.get(k + 1).copied().unwrap_or_default();
            let u = super::smooth(0.0, self.step as f32, (t % self.step) as f32);
            let fade = super::smooth(0.0, 3.0 * self.step as f32, t.min(end - t) as f32);
            let bed = prev.bed + (next.bed - prev.bed) * u;
            let lead = prev.lead + (next.lead - prev.lead) * u;
            for (j, x) in chunk.iter_mut().enumerate() {
                *x += strength * fade * (lead * b.vocals[t + j] - bed * a.harmonic[t + j]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protects_audible_leads_without_reopening_silenced_or_competing_lines() {
        let tone = |hz: f32, gain: f32| {
            (0..48000)
                .map(|i| gain * (std::f32::consts::TAU * hz * i as f32 / 8000.0).sin())
                .collect::<Vec<_>>()
        };
        let bed = tone(440.0, 0.28);
        let voice = tone(300.0, 0.09);
        let drums = tone(80.0, 0.18);
        let zeros = vec![0.0; 48000];
        let mix = |g: f32| {
            (0..48000)
                .map(|i| bed[i] + drums[i] + g * voice[i])
                .collect::<Vec<_>>()
        };
        let a = Deck {
            pcm: &bed,
            vocals: &zeros,
            harmonic: &bed,
            bass: Some(&zeros),
        };
        let b = Deck {
            pcm: &voice,
            vocals: &voice,
            harmonic: &zeros,
            bass: Some(&zeros),
        };
        let mut raw = mix(1.0);
        let fg = Foreground::analyze(a, b, &raw, 8000, 1).unwrap();
        let initial = fg.loss(a, b, &raw);
        let bounds = [raw[0], raw[47999]];
        let drum = |s: &[f32]| s.iter().zip(&drums).map(|(x, y)| x * y).sum::<f32>();
        let original = drum(&raw);
        fg.apply(a, b, &mut raw, 1.0);
        assert!(fg.loss(a, b, &raw) < initial * 0.4);
        assert_eq!([raw[0], raw[47999]], bounds);
        assert!((drum(&raw) / original - 1.0).abs() < 0.01);
        assert!(Foreground::analyze(a, b, &mix(0.0), 8000, 1).is_none());
        assert!(Foreground::analyze(a, b, &mix(3.0), 8000, 1).is_none());
        assert!(Foreground::analyze(
            Deck {
                vocals: &voice,
                ..a
            },
            b,
            &mix(1.0),
            8000,
            1
        )
        .is_none());
        assert!(Foreground::analyze(a, Deck { vocals: &bed, ..b }, &mix(1.0), 8000, 1).is_none());
    }

    #[test]
    fn muted_singer_leak_is_reduced_only_during_the_other_line() {
        let n = 16000;
        let tone = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / n as f32).sin();
        let hidden: Vec<_> = (0..n * 3).map(|i| 0.18 * tone(i, 325.0)).collect();
        let solo: Vec<_> = (0..n * 3)
            .map(|i| {
                if i < n * 2 {
                    0.15 * tone(i, 970.0)
                } else {
                    0.0
                }
            })
            .collect();
        let bed: Vec<_> = (0..n * 3)
            .map(|i| 0.4 * hidden[i] + 0.12 * tone(i, 1720.0))
            .collect();
        let p = Space::analyse(&bed, &solo, &hidden, n as u32, 1, &|| true).unwrap();
        let removed = |f, start| {
            (start..start + n / 2)
                .map(|i| tone(i, f) * p.correction(i))
                .sum::<f32>()
                * 4.0
                / n as f32
        };
        assert!(removed(325.0, n) > 0.035);
        assert!(removed(1720.0, n).abs() < 0.001);
        assert!(removed(325.0, 5 * n / 2).abs() < 0.001);
    }

    #[test]
    fn leakage_inside_a_louder_chord_keeps_the_neighboring_note() {
        let n = 16000;
        let tone =
            |i: usize, k: usize| (i as f32 * std::f32::consts::TAU * k as f32 / 1024.0).sin();
        let vocal: Vec<_> = (0..n).map(|i| 0.10 * tone(i, 140)).collect();
        let other: Vec<_> = (0..n).map(|i| 0.11 * tone(i, 41)).collect();
        let bed: Vec<_> = (0..n)
            .map(|i| 0.04 * tone(i, 140) + 0.21 * tone(i, 146))
            .collect();
        let space = Space::analyse(&bed, &other, &vocal, n as u32, 1, &|| true).unwrap();
        let removed = |k| {
            (n / 4..n * 3 / 4)
                .map(|i| tone(i, k) * space.correction(i))
                .sum::<f32>()
                * 4.0
                / n as f32
        };
        assert!(removed(140) > 0.025);
        assert!(removed(146).abs() < 0.004);
    }

    #[test]
    fn linked_notch_follows_a_singer_without_ducking_distant_notes() {
        let rate = 16000;
        let sine = |i: usize, hz: f32| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin();
        let bed: Vec<_> = (0..rate * 3)
            .flat_map(|i| {
                let x = (sine(i, 466.0) + sine(i, 2100.0)) * 0.09;
                [x, -x * 0.6]
            })
            .collect();
        let voice: Vec<_> = (0..rate * 3)
            .flat_map(|i| {
                [if i < rate * 2 {
                    sine(i, 440.0) * 0.12
                } else {
                    0.0
                }; 2]
            })
            .collect();
        let space = Space::analyse(&bed, &voice, &voice, rate as u32, 2, &|| true).unwrap();
        let gain = |hz, start| {
            (start..start + rate / 2)
                .map(|i| sine(i, hz) * space.correction(i * 2))
                .sum::<f32>()
                * 4.0
                / rate as f32
        };
        assert!(gain(466.0, rate) > 0.018);
        assert!(gain(2100.0, rate).abs() < 0.001);
        assert!(gain(466.0, rate * 5 / 2).abs() < 0.001);
        assert!(space.risk(rate) > space.risk(rate * 5 / 2) + 0.1);
        for i in 0..rate * 3 {
            assert!((space.correction(i * 2) * 0.6 + space.correction(i * 2 + 1)).abs() < 0.00005);
        }
        assert!(Space::analyse(&bed, &voice, &voice, rate as u32, 2, &|| false).is_err());
    }
}
