use super::{diction::fit, smooth, Deck};
use symphonia::core::dsp::{complex::Complex, fft::Fft};

#[derive(Clone, Copy)]
struct Peak {
    bin: usize,
    hz: f32,
    power: f32,
}

#[derive(Clone, Copy)]
struct Pair {
    peaks: [Peak; 2],
    severity: f32,
}

#[derive(Default)]
pub(super) struct Detector {
    previous: Option<Pair>,
    run: usize,
    signal: [Vec<f32>; 2],
    confidence: Vec<f32>,
    scratch: Vec<Complex>,
}

fn closest(powers: &[[f32; 4]], hz: f32, scale: f32, previous: Option<Pair>) -> Option<Pair> {
    let start = (145.0 / hz).ceil() as usize;
    let end = ((1550.0 / hz) as usize).min(powers.len().saturating_sub(5));
    if start >= end {
        return None;
    }
    let peaks = |side: usize| {
        let power = |k: usize| powers[k][side] * scale;
        let floor = (start..end).map(power).sum::<f32>();
        let mut peaks = Vec::new();
        for k in start..end {
            let v = power(k);
            if v < 0.000032 || v < 0.035 * floor || v <= power(k - 1) || v < power(k + 1) {
                continue;
            }
            let edge = (power(k - 2) + power(k + 2)) / v;
            if edge > 0.52 {
                continue;
            }
            let [l, c, r] = [k - 1, k, k + 1].map(|i| (power(i) + 1e-12).ln());
            let offset = (0.5 * (l - r) / (l + r - 2.0 * c).min(-1e-5)).clamp(-0.5, 0.5);
            let level = v + power(k - 1) + power(k + 1);
            let mut shared = 0.0;
            let mut own = 0.0;
            for band in &powers[k - 1..=k + 1] {
                let energy = band[side] * scale;
                let weight = energy / v;
                own += weight * energy;
                shared += weight * band[1 - side] * scale;
            }
            if shared > 0.38 * own {
                continue;
            }
            peaks.push(Peak {
                bin: k,
                hz: (k as f32 + offset) * hz,
                power: level,
            });
        }
        peaks
    };
    let music = peaks(0);
    if music.is_empty() {
        return None;
    }
    let voice = peaks(1);
    let mut best = None;
    let mut score = 0.0;
    for &a in &music {
        for &b in &voice {
            let gap = (a.hz - b.hz).abs();
            let interval = 12.0 * (a.hz / b.hz).log2().abs();
            let width = 24.7 + 0.108 * a.hz.min(b.hz);
            let distance = gap / width;
            if a.bin.abs_diff(b.bin) < 2 || gap < 1.65 * hz || !(0.52..2.0).contains(&interval) {
                continue;
            }
            let severity = smooth(0.52, 0.90, interval)
                * (1.0 - smooth(1.16, 2.0, interval))
                * smooth(0.12, 0.28, distance)
                * (1.0 - smooth(0.54, 0.94, distance));
            let pair = Pair {
                peaks: [a, b],
                severity,
            };
            let stable = previous.is_some_and(|p| p.follows(pair, hz));
            let weight = severity * (a.power * b.power).sqrt() * if stable { 1.8 } else { 1.0 };
            if weight > score && severity > 0.15 {
                best = Some(pair);
                score = weight;
            }
        }
    }
    best
}

impl Pair {
    fn follows(self, next: Self, hz: f32) -> bool {
        self.peaks
            .iter()
            .zip(next.peaks)
            .all(|(a, b)| (a.hz - b.hz).abs() < (1.2 * hz).max(0.026 * b.hz))
    }

    fn shared_image(self, spectra: [&[Vec<Complex>]; 2]) -> f32 {
        if spectra[0].len() != 2 {
            return 1.0;
        }
        let [a, b] = [0, 1].map(|i| {
            let bin = self.peaks[i].bin;
            let powers = [0, 1].map(|ch| {
                spectra[i][ch][bin - 1..=bin + 1]
                    .iter()
                    .map(|z| z.re * z.re + z.im * z.im)
                    .sum::<f32>()
            });
            let total = powers[0] + powers[1];
            powers.map(|p| (p / total.max(1.0e-12)).sqrt())
        });
        (a[0] * b[0] + a[1] * b[1]).clamp(0.0, 1.0)
    }
}

impl Detector {
    pub(super) fn observe(
        &mut self,
        powers: &[[f32; 4]],
        resolution: (f32, f32),
        start: usize,
        fft: &Fft,
        spectra: [&[Vec<Complex>]; 2],
        win: &[f32],
    ) {
        let size = win.len();
        let hop = size / 4;
        let channels = spectra[0].len();
        let (hz, scale) = resolution;
        let Some(mut pair) = closest(powers, hz, scale, self.previous) else {
            self.previous = None;
            self.run = 0;
            return;
        };
        pair.severity *= pair.shared_image(spectra);
        let matching = self.previous.is_some_and(|p| p.follows(pair, hz));
        self.run = if matching { self.run + 1 } else { 1 };
        self.previous = Some(pair);
        if self.run < 3 || start < size {
            return;
        }
        let first = start - size;
        let section = first / hop;
        self.confidence.resize(section + 1, 0.0);
        self.confidence[section] = pair.severity;
        self.scratch.resize(size, Complex::default());
        for (side, deck) in spectra.into_iter().enumerate() {
            let signal = &mut self.signal[side];
            signal.resize(start * channels, 0.0);
            let center = pair.peaks[side].bin;
            for (ch, spectrum) in deck.iter().enumerate() {
                self.scratch.fill(Complex::default());
                for k in center - 1..=center + 1 {
                    let z = spectrum[k];
                    self.scratch[k] = z;
                    self.scratch[size - k] = Complex::new(z.re, -z.im);
                }
                fft.ifft_inplace(&mut self.scratch);
                for (i, (z, w)) in self.scratch.iter().zip(win).enumerate() {
                    signal[(first + i) * channels + ch] += z.re * w / 1.5;
                }
            }
        }
    }
}

struct Section {
    first: usize,
    last: usize,
    projection: [[f32; 4]; 2],
    power: [f32; 2],
    severity: f32,
}

#[derive(Default)]
pub(super) struct Exposure {
    signal: [Vec<f32>; 2],
    sections: Vec<Section>,
    channels: usize,
    hop: usize,
    seconds: f32,
}

fn components(decks: [Deck<'_>; 2], signal: &[Vec<f32>; 2], i: usize) -> [f32; 4] {
    [
        signal[0][i],
        signal[1][i],
        decks[0].pcm[i] - signal[0][i],
        decks[1].pcm[i] - signal[1][i],
    ]
}

impl Detector {
    pub(super) fn finish(
        self,
        decks: [Deck<'_>; 2],
        hop: usize,
        rate: u32,
        channels: usize,
    ) -> Exposure {
        if hop == 0 || self.confidence.len() < 3 {
            return Exposure::default();
        }
        let mut sections = Vec::new();
        let stride = hop * channels;
        for (index, w) in self.confidence.windows(3).enumerate() {
            if w.contains(&0.0) {
                continue;
            }
            let first = (index + 1) * stride;
            let last = first + 4 * stride;
            if last > decks[0].pcm.len().min(decks[1].pcm.len()) {
                break;
            }
            let mut gram = [[0.0; 4]; 4];
            for i in first..last {
                let x = components(decks, &self.signal, i);
                for j in 0..4 {
                    for k in 0..4 {
                        gram[j][k] += x[j] * x[k];
                    }
                }
            }
            let count = (last - first) as f32;
            let power = [gram[0][0] / count, gram[1][1] / count];
            if power[0].min(power[1]) < 0.00004
                || gram[0][1].abs() > 0.25 * (gram[0][0] * gram[1][1]).sqrt()
            {
                continue;
            }
            sections.push(Section {
                first,
                last,
                projection: fit(gram, count),
                power,
                severity: w.iter().sum::<f32>() / 3.0,
            });
        }
        Exposure {
            signal: self.signal,
            sections,
            channels,
            hop,
            seconds: hop as f32 / rate as f32,
        }
    }
}

impl Exposure {
    fn levels(&self, window: &Section, decks: [Deck<'_>; 2], mix: &[f32]) -> (f32, f32) {
        let mut dot = [0.0; 4];
        let mut power = 0.0;
        for (i, &sample) in mix.iter().enumerate().take(window.last).skip(window.first) {
            for (p, s) in dot.iter_mut().zip(components(decks, &self.signal, i)) {
                *p += s * sample;
            }
            power += sample * sample;
        }
        let gain = window.projection.map(|row| {
            row.iter()
                .zip(dot)
                .map(|(x, y)| x * y)
                .sum::<f32>()
                .clamp(0.0, 1.5)
        });
        let rms = (power / (window.last - window.first) as f32 + 0.00004).sqrt();
        let [bed, lead] = [0, 1].map(|i| gain[i] * window.power[i].sqrt());
        let voice = smooth(0.05, 0.27, lead / rms) * smooth(0.004, 0.022, lead);
        let music = smooth(0.003, 0.014, bed) * (1.0 + 9.0 * bed / rms).ln().min(2.0) * 0.5;
        let exposed = window.severity * voice * music;
        (exposed, gain[0])
    }

    pub(super) fn loss(&self, decks: [Deck<'_>; 2], mix: &[f32]) -> f32 {
        let mut peak = 0.0_f32;
        let mut duration = 0.0;
        let mut recent = 0.0;
        let mut end = 0;
        for section in &self.sections {
            let (level, _) = self.levels(section, decks, mix);
            if section.first > end {
                recent = 0.0;
            }
            recent += 0.30 * (level - recent);
            peak = peak.max(recent);
            duration += level * self.seconds;
            end = section.first + self.hop * self.channels;
        }
        0.19 * peak + 0.32 * duration.min(1.0)
    }

    pub(super) fn soften(&self, decks: [Deck<'_>; 2], mix: &[f32], delta: &mut [f32]) {
        if self.sections.is_empty() {
            return;
        }
        let stride = self.hop * self.channels;
        let mut envelope = vec![0.0_f32; mix.len() / stride + 2];
        for section in &self.sections {
            let (risk, gain) = self.levels(section, decks, mix);
            let amount = gain * smooth(0.035, 0.45, risk);
            let at = section.first / stride + 2;
            for (v, w) in envelope[at - 2..=at + 2]
                .iter_mut()
                .zip([0.18, 0.75, 1.0, 0.75, 0.18])
            {
                *v = v.max(w * amount);
            }
        }
        for (n, block) in delta.chunks_exact_mut(self.channels).enumerate() {
            let i = n / self.hop;
            if (n + 1) * self.channels > self.signal[0].len() {
                break;
            }
            let t = smooth(0.0, self.hop as f32, (n % self.hop) as f32);
            let edges = n.min(mix.len() / self.channels - 1 - n) as f32;
            let depth = smooth(0.0, 2.0 * self.hop as f32, edges)
                * (envelope[i] + t * (envelope[i + 1] - envelope[i]));
            for (ch, s) in block.iter_mut().enumerate() {
                *s += depth * self.signal[0][n * self.channels + ch];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::clarity::Voices;
    use super::*;

    #[test]
    fn opposite_pan_does_not_create_a_phantom_collision() {
        let n = 32000;
        let signal = |side: usize, hz: f32| {
            (0..n)
                .map(|i| {
                    if i % 2 == side {
                        0.18 * (std::f32::consts::TAU * hz * (i / 2) as f32 / 16000.0).sin()
                    } else {
                        0.0
                    }
                })
                .collect::<Vec<_>>()
        };
        let bed = signal(0, 523.25);
        let zero = vec![0.0; n];
        let a = Deck {
            pcm: &bed,
            harmonic: &bed,
            vocals: &zero,
            bass: Some(&zero),
        };
        for ch in [0, 1] {
            let voice = signal(ch, 554.37);
            let b = Deck {
                pcm: &voice,
                harmonic: &zero,
                vocals: &voice,
                ..a
            };
            let output: Vec<_> = bed.iter().zip(&voice).map(|(x, y)| x + y).collect();
            let [test, _] = Voices::analyse(a, b, 16000, 2, &|| true)
                .unwrap()
                .take_exposure(a, b, 16000, 2);
            let score = test.loss([a, b], &output);
            if ch == 0 {
                assert!(score > 0.1, "{score}");
            } else {
                assert_eq!(score, 0.0);
            }
        }
    }

    #[test]
    fn only_a_sustained_audible_semitone_can_pull_down_the_other_decks_note() {
        for (rate, channels) in [(16000, 1), (44100, 2), (48000, 2)] {
            let n = rate as usize * 2 * channels;
            let silence = vec![0.0; n];
            let tone = |i: usize, hz: f32| {
                ((i / channels) as f32 * std::f32::consts::TAU * hz / rate as f32).sin()
            };
            let bed: Vec<_> = (0..n)
                .map(|i| 0.12 * tone(i, 523.25) + 0.085 * tone(i, 784.0))
                .collect();
            let a = Deck {
                pcm: &bed,
                harmonic: &bed,
                vocals: &silence,
                bass: Some(&silence),
            };
            for (note, short, expected) in [
                (554.37, false, true),
                (523.25, false, false),
                (659.25, false, false),
                (554.37, true, false),
            ] {
                let lead: Vec<_> = (0..n)
                    .map(|i| {
                        let polarity = if i % channels == 0 { 1.0 } else { -1.0 };
                        if short && !(n / 2..n / 2 + n / 60).contains(&i) {
                            0.0
                        } else {
                            polarity * 0.15 * tone(i, note)
                        }
                    })
                    .collect();
                let b = Deck {
                    pcm: &lead,
                    vocals: &lead,
                    harmonic: &silence,
                    ..a
                };
                let mut voices = Voices::analyse(a, b, rate, channels, &|| true).unwrap();
                let [exposure, reverse] = voices.take_exposure(a, b, rate, channels);
                let mix: Vec<_> = bed.iter().zip(&lead).map(|(x, y)| x + y).collect();
                let risk = exposure.loss([a, b], &mix);
                assert!(reverse.loss([b, a], &mix) < 0.001);
                assert!(exposure.loss([a, b], &bed) < 0.01);
                assert!(exposure.loss([a, b], &lead) < 0.01);
                if !expected {
                    assert!(risk < 0.005, "{rate} {note} {short} {risk}");
                    continue;
                }
                assert!(risk > 0.15, "{rate} {note} {risk}");
                let mut delta = silence.clone();
                exposure.soften([a, b], &mix, &mut delta);
                let result: Vec<_> = mix.iter().zip(&delta).map(|(x, y)| x - 0.65 * y).collect();
                assert!(
                    exposure.loss([a, b], &result) + 0.035 < risk,
                    "{rate} {risk}"
                );
                let amount = |hz: f32| {
                    2.0 * (0..n)
                        .step_by(channels)
                        .map(|i| tone(i, hz) * delta[i])
                        .sum::<f32>()
                        .abs()
                        / (n / channels) as f32
                };
                assert!(amount(523.25) > 0.073);
                assert!(amount(784.0) < 0.001 && amount(note) < 0.001);
                assert_eq!(delta[0], 0.0);
                assert_eq!(delta[n - 1], 0.0);
            }
        }
    }
}
