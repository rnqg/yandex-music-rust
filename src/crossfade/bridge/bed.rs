use super::{smooth, Bridge, Deck};

struct Split {
    state: [[f32; 2]; 2],
    alpha: [f32; 2],
}

impl Split {
    fn new(rate: u32) -> Self {
        Self {
            state: [[0.0; 2]; 2],
            alpha: [145.0, 1550.0].map(|hz| {
                let k = (std::f32::consts::PI * hz / rate as f32).tan();
                k / (1.0 + k)
            }),
        }
    }
    fn next(&mut self, x: f32, ch: usize) -> [f32; 3] {
        let v = &mut self.state[ch];
        let [lo, hi] = [0, 1].map(|i| {
            let delta = self.alpha[i] * (x - v[i]);
            let level = v[i] + delta;
            v[i] = level + delta;
            level
        });
        [lo, hi - lo, x - hi]
    }
}

pub(super) struct Bed {
    data: Vec<[f32; 3]>,
    target: Vec<[f32; 3]>,
    block: usize,
    rate: u32,
    end: f32,
    channels: usize,
}

impl Bed {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if !plan.locked || plan.length < plan.period * 12.0 {
            return None;
        }
        let (x, y) = (a.bass?, b.bass?);
        let mut filters = [Split::new(rate), Split::new(rate)];
        let block = ((plan.period * rate as f32).round() as usize).max(1) * channels;
        let mut data = Vec::with_capacity(a.pcm.len());
        let mut target = Vec::new();
        let mut beats = 0;
        for start in (0..a.pcm.len()).step_by(block) {
            let stop = (start + block).min(a.pcm.len());
            let mut energy = [[0.0; 3]; 2];
            let mut voice = 0.0;
            let mut total = 0.0;
            for k in start..stop {
                let left =
                    filters[0].next(a.pcm[k] - a.vocals[k] - x[k] - a.harmonic[k], k % channels);
                let right =
                    filters[1].next(b.pcm[k] - b.vocals[k] - y[k] - b.harmonic[k], k % channels);
                data.push(left);
                for i in 0..3 {
                    energy[0][i] += left[i] * left[i];
                    energy[1][i] += right[i] * right[i];
                }
                voice += b.vocals[k] * b.vocals[k];
                total += a.pcm[k] * a.pcm[k];
            }
            let t = (start + stop) as f32 / (2.0 * channels as f32 * rate as f32 * plan.length);
            let protect = (total / (total + 4.0 * voice + 0.001)).sqrt();
            let desired = std::array::from_fn(|i| {
                let p = energy[0][i];
                let q = energy[1][i];
                let diff = 10.0 * ((p + 0.0001) / (q + 0.0001)).log10();
                let sustain =
                    smooth(2.5, 12.0, diff) * smooth(0.30, 0.54, t) * (1.0 - smooth(0.65, 0.99, t));
                sustain * protect * [0.75, 0.68, 0.92][i] * (p / block as f32).sqrt()
            });
            if desired[0] > 0.018 || desired[1] > 0.009 || desired[2] > 0.005 {
                beats += 1;
            }
            target.push(desired);
        }
        (beats >= 3).then_some(Self {
            data,
            target,
            block,
            rate,
            channels,
            end: plan.length,
        })
    }

    fn gains(&self, mix: &[f32]) -> (Vec<[f32; 3]>, f32) {
        let mut filter = Split::new(self.rate);
        let mut deficit = 0.0;
        let mut gains = Vec::new();
        for (j, chunk) in mix.chunks(self.block).enumerate() {
            let mut xx = [0.0; 3];
            let mut xy = [0.0; 3];
            for (i, &sample) in chunk.iter().enumerate() {
                let observed = filter.next(sample, i % self.channels);
                let part = self.data[j * self.block + i];
                for k in 0..3 {
                    xx[k] += part[k] * part[k];
                    xy[k] += part[k] * observed[k];
                }
            }
            let correction = std::array::from_fn(|k| {
                let rms = (xx[k] / chunk.len() as f32).sqrt();
                let fraction =
                    (self.target[j][k] / rms.max(0.001) - xy[k] / (xx[k] + 0.001)).clamp(0.0, 0.78);
                let weight = (self.target[j][k] / [0.04, 0.022, 0.012][k]).min(1.0);
                deficit += weight * fraction;
                weight * fraction
            });
            gains.push(correction);
        }
        (gains, deficit / self.target.len() as f32)
    }

    pub(super) fn loss(&self, mix: &[f32]) -> f32 {
        self.gains(mix).1
    }

    pub(super) fn carry(&self, mix: &mut [f32]) -> bool {
        let (mut gain, cost) = self.gains(mix);
        if cost < 0.015 {
            return false;
        }
        for _ in 0..2 {
            let original = gain.clone();
            for i in 1..gain.len() - 1 {
                gain[i] = std::array::from_fn(|k| {
                    0.25 * (original[i - 1][k] + 2.0 * original[i][k] + original[i + 1][k])
                });
            }
        }
        for (i, sample) in mix.iter_mut().enumerate() {
            let time = (i / self.channels) as f32 / self.rate as f32;
            let pos = (i / self.channels) as f32 / (self.block / self.channels) as f32;
            let j = (pos - 0.5).max(0.0) as usize;
            let w = smooth(j as f32 + 0.5, j as f32 + 1.5, pos);
            let next = (j + 1).min(gain.len() - 1);
            for k in 0..3 {
                *sample += self.data[i][k]
                    * (1.0 - smooth(self.end - 0.8, self.end, time))
                    * (gain[j][k] + w * (gain[next][k] - gain[j][k]));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_tops_over_a_new_kick_without_doubling_matching_drums() {
        let mut a = vec![0.0; 96000];
        let mut b = a.clone();
        let zero = b.clone();
        for i in 0..a.len() {
            let kick = (i as f32 * 0.04).sin() * 0.13;
            b[i] = kick;
            a[i] = kick + (i as f32 * 2.7).sin() * 0.1;
        }
        let left = Deck {
            pcm: &a,
            vocals: &zero,
            bass: Some(&zero),
            harmonic: &zero,
        };
        let plan = Bridge {
            length: 12.0,
            period: 0.5,
            cut: 5.0,
            width: 2.0,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: true,
            tempo: None,
        };
        let right = Deck { pcm: &b, ..left };
        assert!(Bed::analyze(left, left, plan, 8000, 1).is_none());
        let bed = Bed::analyze(left, right, plan, 8000, 1).unwrap();
        let mut mix = b.clone();
        assert!(bed.carry(&mut mix));
        assert!(bed.loss(&mix) < bed.loss(&b) * 0.6);
        assert_eq!(&mix[..4000], &b[..4000]);
        assert_eq!(mix.last(), b.last());
    }
}

pub(super) struct Pickup {
    drums: Vec<f32>,
    targets: Vec<(f32, f32)>,
    block: usize,
    channels: usize,
}

impl Pickup {
    fn highpass(signal: &mut [f32], rate: u32, channels: usize, hz: f32) {
        let end = signal.len();
        let k = (std::f32::consts::PI * hz / rate as f32).tan();
        let alpha = k / (1.0 + k);
        for reverse in [false, true] {
            let mut state = [0.0; 2];
            for index in 0..end {
                let i = if reverse { end - 1 - index } else { index };
                let memory = &mut state[i % channels];
                let delta = alpha * (signal[i] - *memory);
                signal[i] -= *memory + delta;
                *memory += 2.0 * delta;
            }
        }
    }

    pub(super) fn chord(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<(Self, Option<f32>)> {
        if rate < 8000 || !(1..=2).contains(&channels) || plan.length < 4.8 {
            return None;
        }
        let block = rate as usize / 20 * channels;
        let frames = 64;
        let end = block * frames;
        let (low, next) = (a.bass?, b.bass?);
        if [
            a.pcm, a.vocals, a.harmonic, b.pcm, b.vocals, b.harmonic, low, next,
        ]
        .iter()
        .any(|s| s.len() < end)
        {
            return None;
        }
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32;
        let floor = power(&a.pcm[..end]);
        let opening = power(&b.pcm[..end]);
        if !(0.00015..=0.035).contains(&floor)
            || !(0.0003..=0.016).contains(&opening)
            || power(&a.harmonic[..end]) + power(&a.vocals[..end]) > floor * 0.025
            || power(&b.vocals[..end]) > opening * 0.02
            || power(&b.harmonic[..end]) < opening * 0.45
            || power(&b.harmonic[..block * 12]) < opening * 0.50
        {
            return None;
        }
        let percussion = (0..end)
            .map(|i| (b.pcm[i] - b.vocals[i] - b.harmonic[i] - next[i]).powi(2))
            .sum::<f32>()
            / end as f32;
        if percussion > opening * 0.04 {
            return None;
        }
        let mut backing: Vec<_> = a.pcm[..end].chunks_exact(block).map(power).collect();
        backing.sort_unstable_by(f32::total_cmp);
        let typical = backing[frames / 2];
        if typical < 0.000035 || typical > 0.34 * floor || typical > 0.95 * opening {
            return None;
        }
        let mut signal = b.harmonic[..end].to_vec();
        Self::highpass(&mut signal, rate, channels, 185.0);
        let level = power(&signal[..20 * block]);
        if level < 0.055 * opening {
            return None;
        }
        let conflicts =
            crate::crossfade::harmony::Harmony::low_conflicts(&signal, &low[..end], rate, channels);
        if power(&low[..end]) > 0.0001 && conflicts.is_empty() {
            return None;
        }
        let exchange = conflicts.iter().any(|&(t, risk)| t < 1.6 && risk > 0.42);
        let trim = exchange.then(|| {
            (typical / power(&b.pcm[..20 * block]))
                .sqrt()
                .clamp(0.18, 0.5)
        });
        let gain = (0.7 * (typical / level).sqrt()).clamp(0.13, 0.42);
        let targets = signal
            .chunks_exact(block)
            .enumerate()
            .map(|(i, w)| {
                let t = (i as f32 + 0.5) * 0.05;
                let clash = conflicts
                    .iter()
                    .map(|&(at, risk)| risk * (1.0 - smooth(0.12, 0.40, (at - t).abs())))
                    .fold(0.0_f32, f32::max);
                let weight = smooth(0.004, 0.075, power(w) / level)
                    * if exchange {
                        1.0
                    } else {
                        1.0 - smooth(0.12, 0.42, clash)
                    };
                let amount = gain
                    * smooth(0.0, 0.26, t)
                    * (1.0 + smooth(0.6, 2.4, t) * 0.65)
                    * (1.0 - smooth(2.6, 3.16, t));
                (weight, amount)
            })
            .collect::<Vec<_>>();
        if targets.iter().take(20).map(|p| p.0).sum::<f32>() < 8.0 {
            return None;
        }
        Some((
            Self {
                drums: signal,
                targets,
                block,
                channels,
            },
            trim,
        ))
    }

    pub(super) fn exchange(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        mix: &mut [f32],
        trim: f32,
        period: f32,
        drum_scale: f32,
    ) -> bool {
        let Some(bass) = a.bass else {
            return false;
        };
        let end = 80 * self.block;
        if [a.pcm, b.pcm, bass, a.vocals, b.vocals, a.harmonic, mix]
            .iter()
            .any(|s| s.len() < end)
        {
            return false;
        }
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32;
        let start = 48 * self.block;
        if power(&a.vocals[start..end])
            + power(&b.vocals[start..end])
            + power(&a.harmonic[start..end])
            > 0.00006
        {
            return false;
        }
        let beat = period.clamp(0.32, 0.70);
        let threshold = 0.24 * power(&b.pcm[..self.block * 20]);
        let attack = b.pcm[..20 * self.block]
            .chunks_exact(self.block)
            .position(|w| power(w) > threshold)
            .unwrap_or(0);
        let entry = (attack as f32 * 0.05 + beat * 0.26).clamp(0.14, 0.45);
        let accent = a.pcm[..start]
            .chunks_exact(self.block)
            .map(power)
            .fold(0.0_f32, f32::max);
        let average = power(&b.pcm[..start]);
        let room = ((average / (accent + 0.000001)).sqrt().clamp(0.13, 0.50) * drum_scale).min(0.8);
        for (i, frame) in mix[..end].chunks_exact_mut(self.channels).enumerate() {
            let t = i as f32 * self.channels as f32 / (self.block * 20) as f32;
            let old = 1.0 - smooth(0.0, entry + 0.08, t);
            let drums = (1.0 - (1.0 - room) * smooth(beat, 3.0 * beat, t))
                * (1.0 - smooth(3.0 * beat, 3.86, t));
            let new = smooth(0.0, entry, t) * (trim + (1.0 - trim) * smooth(beat, 3.2, t));
            let back = smooth(2.4, 3.95, t);
            for (j, sample) in frame.iter_mut().enumerate() {
                let k = i * self.channels + j;
                let signal = bass[k] * old + (a.pcm[k] - bass[k]) * drums + b.pcm[k] * new;
                *sample += (1.0 - back) * (signal - *sample);
            }
        }
        true
    }

    pub(super) fn swell(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if rate < 8000 || !(1..=2).contains(&channels) || plan.length < 5.0 {
            return None;
        }
        let block = rate as usize / 20 * channels;
        let count = ((plan.length * 12.0) as usize)
            .min(110)
            .min(b.pcm.len() / block);
        let end = block * count;
        let bass = b.bass?;
        if count < 48
            || [a.pcm, a.vocals, b.vocals, b.harmonic, bass]
                .iter()
                .any(|s| s.len() < end)
        {
            return None;
        }
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32;
        let mut signal: Vec<_> = (0..end)
            .map(|i| b.pcm[i] - b.vocals[i] - b.harmonic[i] - bass[i])
            .collect();
        Self::highpass(&mut signal, rate, channels, 520.0);
        let env: Vec<_> = signal.chunks_exact(block).map(power).collect();
        let (peak, &level) = env.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        if peak < 9 || peak + 24 >= count || level < 0.0007 {
            return None;
        }
        let active = env.iter().filter(|&&e| e > 0.045 * level).count();
        let start = peak - 8;
        let finish = peak + 20;
        if active < 8
            || env[start..peak]
                .iter()
                .filter(|&&e| e > 0.06 * level)
                .count()
                < 4
            || env[peak + 1..peak + 10]
                .iter()
                .filter(|&&e| e > 0.05 * level)
                .count()
                < 3
            || env[..start].iter().any(|&e| e > 0.12 * level)
            || env[finish..].iter().any(|&e| e > 0.06 * level)
            || power(&b.harmonic[finish * block..end]) < 0.00002
        {
            return None;
        }
        let region = start * block..finish * block;
        let bed = power(&a.pcm[region.clone()]);
        if bed < 0.0002
            || power(&a.vocals[region.clone()]) > 0.06 * bed
            || power(&b.vocals[region.clone()]) > 0.02 * level
            || power(&b.harmonic[region]) > 0.20 * level
        {
            return None;
        }
        let gain = (0.25 * bed / level).sqrt().min(0.82);
        let targets = env
            .iter()
            .map(|&e| (smooth(0.002, 0.045, e / level), gain))
            .collect();
        Some(Self {
            drums: signal,
            targets,
            block,
            channels,
        })
    }

    pub(super) fn accents(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if rate < 8000 || !(1..=2).contains(&channels) || plan.length < 5.0 {
            return None;
        }
        let block = rate as usize / 20 * channels;
        let frames = ((plan.length * 9.0) as usize)
            .min(90)
            .min(b.pcm.len() / block);
        let end = frames * block;
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32;
        let floor = power(&a.pcm[..end]);
        let opening = power(&b.pcm[..end]);
        if floor < 0.0001
            || opening < floor
            || opening < 0.0005
            || power(&a.vocals[..end]) > 0.12 * floor
            || power(&b.vocals[..end]) > 0.10 * opening
        {
            return None;
        }
        let left_bass = a.bass?;
        let drums = (0..end)
            .map(|i| (a.pcm[i] - a.harmonic[i] - a.vocals[i] - left_bass[i]).powi(2))
            .sum::<f32>()
            / end as f32;
        if drums > 0.08 * floor {
            return None;
        }
        let levels: Vec<_> = b.pcm[..end].chunks_exact(block).map(power).collect();
        let mut attacks = Vec::new();
        let mut gap = false;
        for (i, &v) in levels.iter().enumerate() {
            if v < 0.012 * opening {
                gap = true;
            } else if v > 0.40 * opening && gap {
                if attacks.last().is_none_or(|&last| i >= last + 4) {
                    attacks.push(i);
                }
                gap = false;
            }
        }
        if attacks.len() < 3 || attacks.last()? - attacks[0] < 16 {
            return None;
        }
        let mut signal: Vec<_> = (0..end).map(|i| b.pcm[i] - b.vocals[i]).collect();
        Self::highpass(&mut signal, rate, channels, 440.0);
        let level = power(&signal);
        if level < 0.025 * opening {
            return None;
        }
        let gain = (floor / level).sqrt().min(1.0);
        let targets = signal
            .chunks_exact(block)
            .enumerate()
            .map(|(i, part)| {
                let time = (i as f32 + 0.5) * 0.05;
                let ramp = smooth(0.0, end as f32 / (rate as f32 * channels as f32), time);
                let weight = smooth(0.035, 0.4, power(part) / level);
                let target = gain * (0.25 + 0.36 * ramp) * smooth(0.0, 0.45, time);
                (weight, target)
            })
            .collect();
        Some(Self {
            drums: signal,
            targets,
            block,
            channels,
        })
    }

    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if plan.tempo.is_some() || plan.length < 6.0 || !(1..=2).contains(&channels) {
            return None;
        }
        let (x, y) = (a.bass?, b.bass?);
        let block = (rate as usize / 10).max(1) * channels;
        let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32;
        let profile: Vec<_> = b.pcm.chunks_exact(block).map(power).collect();
        let mean = |s: &[f32]| s.iter().sum::<f32>() / s.len().max(1) as f32;
        let drop = (profile.len() / 2..profile.len().saturating_sub(5))
            .filter(|&i| i >= 20)
            .filter_map(|i| {
                let peak = mean(&profile[i..i + 5]);
                let contrast = peak / (mean(&profile[i - 4..i]) + 0.00001);
                (peak > 0.001 && contrast > 4.0).then_some((i, contrast))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?
            .0;
        let end = drop * block;
        let floor = power(&a.pcm[..end]).max(0.00004);
        if mean(&profile[drop..drop + 5]) < 4.0 * floor || mean(&profile[..drop - 4]) < 0.45 * floor
        {
            return None;
        }
        let drum =
            |d: Deck<'_>, bass: &[f32], i: usize| d.pcm[i] - d.harmonic[i] - d.vocals[i] - bass[i];
        let occupied = (0..end).map(|i| drum(a, x, i).powi(2)).sum::<f32>() / end as f32;
        if occupied > floor * 0.08 || power(&a.vocals[..end]) > floor * 0.25 {
            return None;
        }
        let mut filter = Split::new(rate);
        let drums: Vec<_> = (0..end)
            .map(|i| {
                let [_, mid, high] = filter.next(drum(b, y, i), i % channels);
                mid + high
            })
            .collect();
        let mut targets = Vec::new();
        let mut hits = 0;
        let mut first = drop;
        let mut last = 0;
        for (i, chunk) in drums.chunks_exact(block).enumerate() {
            let t = (i as f32 + 0.5) * 0.1;
            let source = power(chunk);
            let dominance = source / (profile[i] + 0.00001);
            let weight = smooth(0.001, 0.005, source) * smooth(0.08, 0.4, dominance);
            if weight > 0.2 && i > 0 && source > 1.55 * power(&drums[(i - 1) * block..i * block]) {
                hits += 1;
                first = first.min(i);
                last = i;
            }
            let ramp = smooth(0.0, drop as f32 * 0.1, t);
            let target = ((floor / (source + 0.0001)).sqrt() * (0.32 + 0.92 * ramp))
                .min(0.12 + 0.44 * ramp)
                * smooth(0.0, plan.period * 2.0, t);
            targets.push((weight, target));
        }
        if hits < 3 || last < first + 7 {
            return None;
        }
        Some(Self {
            drums,
            targets,
            block,
            channels,
        })
    }

    fn gains(&self, pcm: &[f32]) -> Vec<f32> {
        self.drums
            .chunks_exact(self.block)
            .zip(pcm.chunks_exact(self.block))
            .zip(&self.targets)
            .map(|((drum, mix), &(weight, target))| {
                let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
                let present = (dot(drum, mix) / (dot(drum, drum) + 1.0e-8_f32)).max(0.0);
                weight * (target - present).max(0.0)
            })
            .collect()
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        let gains = self.gains(pcm);
        let sum: f32 = self.targets.iter().map(|t| t.0 * t.1).sum();
        0.45 * gains.iter().sum::<f32>() / sum.max(1.0)
    }

    pub(super) fn layer(&self, pcm: &mut [f32]) -> bool {
        let gains = self.gains(pcm);
        if gains.iter().all(|&x| x < 0.055) {
            return false;
        }
        let mut prior = 0.0;
        for (i, (x, y)) in pcm
            .chunks_exact_mut(self.block)
            .zip(self.drums.chunks_exact(self.block))
            .enumerate()
        {
            let to = if i + 1 == gains.len() {
                0.0
            } else {
                gains[i].max(gains[i + 1])
            };
            for (j, (dst, &src)) in x.iter_mut().zip(y).enumerate() {
                let t = (j / self.channels) as f32 / (self.block / self.channels) as f32;
                *dst += src * (prior + smooth(0.0, 1.0, t) * (to - prior));
            }
            prior = to;
        }
        true
    }
}

#[cfg(test)]
mod pickup_tests {
    use super::*;

    #[test]
    fn dissonant_bass_releases_at_the_first_chord_while_percussion_continues() {
        let n = 8000 * 6;
        let zero = vec![0.0; n];
        let sine = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / 8000.0).sin();
        let bass: Vec<_> = (0..n).map(|i| 0.031 * sine(i, 110.0)).collect();
        let old: Vec<_> = (0..n)
            .map(|i| {
                bass[i]
                    + if i % 8000 > 7200 {
                        0.35 * sine(i, 1150.0)
                    } else {
                        0.0
                    }
            })
            .collect();
        let music: Vec<_> = (0..n).map(|i| 0.11 * sine(i, 466.16)).collect();
        let a = Deck {
            pcm: &old,
            harmonic: &zero,
            vocals: &zero,
            bass: Some(&bass),
        };
        let b = Deck {
            pcm: &music,
            harmonic: &music,
            bass: Some(&zero),
            vocals: &zero,
        };
        let plan = Bridge {
            length: 6.0,
            period: 0.5,
            cut: 3.0,
            width: 1.0,
            locked: false,
            clash: true,
            tempo: None,
            style: super::super::Style::BeatFade,
        };
        let (guide, amount) = Pickup::chord(a, b, plan, 8000, 1).unwrap();
        let mut mix = old.clone();
        mix[16000..].copy_from_slice(&music[16000..]);
        let original = mix.clone();
        assert!(guide.exchange(a, b, &mut mix, amount.unwrap(), 0.5, 1.0));
        let amplitude = |start: usize, size: usize, hz: f32| {
            2.0 * (start..start + size)
                .map(|i| mix[i] * sine(i, hz))
                .sum::<f32>()
                / size as f32
        };
        assert!(amplitude(3600, 2400, 110.0).abs() < 0.002);
        assert!(amplitude(3600, 2400, 466.16) > 0.015);
        assert!(amplitude(7250, 700, 1150.0) > 0.08);
        assert!(guide.loss(&mix) < guide.loss(&original));
        assert_eq!(mix[0], old[0]);
        assert_eq!(mix[32000..], original[32000..]);
        let mut late = zero.clone();
        late[22000..].copy_from_slice(&music[22000..]);
        assert!(!guide.exchange(a, Deck { vocals: &late, ..b }, &mut mix, 0.3, 0.5, 1.0));
    }

    #[test]
    fn opening_chord_fills_sparse_drums_without_adding_a_second_bass_or_voice() {
        let n = 8000 * 6;
        let zero = vec![0.0; n];
        let pattern: Vec<_> = (0..n)
            .map(|i| {
                let hit = if i % 8000 > 7200 { 0.25 } else { 0.026 };
                hit * (i as f32 * 1.03).sin()
            })
            .collect();
        let music: Vec<_> = (0..n).map(|i| 0.082 * (i as f32 * 0.306).sin()).collect();
        let a = Deck {
            pcm: &pattern,
            harmonic: &zero,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &music,
            harmonic: &music,
            ..a
        };
        let plan = Bridge {
            length: 6.0,
            period: 0.5,
            cut: 3.0,
            width: 1.0,
            locked: false,
            clash: false,
            tempo: None,
            style: super::super::Style::BeatFade,
        };
        let probe = |l, r| Pickup::chord(l, r, plan, 8000, 1);
        let (chord, trim) = probe(a, b).unwrap();
        assert!(trim.is_none());
        let mut mix = pattern.clone();
        let initial = chord.loss(&mix);
        assert!(chord.layer(&mut mix));
        assert!(chord.loss(&mix) < initial * 0.2);
        assert_eq!(mix[0], pattern[0]);
        assert_eq!(&mix[25600..], &pattern[25600..]);
        assert!(probe(
            Deck {
                harmonic: &pattern,
                ..a
            },
            b
        )
        .is_none());
        assert!(probe(
            a,
            Deck {
                vocals: &music,
                ..b
            }
        )
        .is_none());
        assert!(probe(
            a,
            Deck {
                harmonic: &zero,
                bass: Some(&music),
                ..b
            }
        )
        .is_none());
        assert!(probe(
            a,
            Deck {
                pcm: &music[..1024],
                ..b
            }
        )
        .is_none());
    }
    #[test]
    fn isolated_opening_swell_can_cross_a_beat_without_duplicating_the_low_end() {
        let n = 64000;
        let zero = vec![0.0; n];
        let sine = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / 8000.0).sin();
        let bed: Vec<_> = (0..n).map(|i| 0.18 * sine(i, 120.0)).collect();
        let strings: Vec<_> = (0..n)
            .map(|i| 0.04 * sine(i, 400.0) * smooth(1.7, 2.1, i as f32 / 8000.0))
            .collect();
        let intro: Vec<_> = (0..n)
            .map(|i| {
                let time = i as f32 / 8000.0;
                let envelope = smooth(0.65, 1.3, time) * (1.0 - smooth(1.3, 2.0, time));
                strings[i] + envelope * (0.25 * sine(i, 2100.0) + 0.4 * sine(i, 55.0))
            })
            .collect();
        let a = Deck {
            pcm: &bed,
            vocals: &zero,
            harmonic: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &intro,
            harmonic: &strings,
            ..a
        };
        let plan = Bridge {
            length: 8.0,
            period: 0.5,
            cut: 4.0,
            width: 1.5,
            style: super::super::Style::BeatFade,
            locked: false,
            clash: false,
            tempo: None,
        };
        let swell = Pickup::swell(a, b, plan, 8000, 1).unwrap();
        let mut mixed = bed.clone();
        assert!(swell.layer(&mut mixed));
        assert!(swell.loss(&mixed) < 0.20 * swell.loss(&bed));
        let level = |hz: f32| {
            (8000..12800)
                .map(|i| (mixed[i] - bed[i]) * sine(i, hz))
                .sum::<f32>()
                .abs()
                / 2400.0
        };
        assert!(level(2100.0) > 0.05 && level(55.0) < 0.005);
        assert_eq!(&mixed[20000..], &bed[20000..]);
        assert!(Pickup::swell(Deck { vocals: &bed, ..a }, b, plan, 8000, 1).is_none());
        assert!(Pickup::swell(
            a,
            Deck {
                vocals: &intro,
                ..b
            },
            plan,
            8000,
            1
        )
        .is_none());
        assert!(Pickup::swell(a, a, plan, 8000, 1).is_none());
    }

    #[test]
    fn separated_attacks_need_a_clear_instrumental_space() {
        let n = 80000;
        let tone = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / 8000.0).sin();
        let guitar: Vec<_> = (0..n).map(|i| 0.08 * tone(i, 220.0)).collect();
        let pulses: Vec<_> = (0..n)
            .map(|i| {
                if i % 3200 < 2000 {
                    0.20 * tone(i, 960.0)
                } else {
                    0.0
                }
            })
            .collect();
        let silence = vec![0.0; n];
        let a = Deck {
            pcm: &guitar,
            harmonic: &guitar,
            vocals: &silence,
            bass: Some(&silence),
        };
        let b = Deck {
            pcm: &pulses,
            harmonic: &pulses,
            ..a
        };
        let plan = Bridge {
            length: 10.0,
            cut: 6.0,
            width: 2.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: true,
            locked: false,
            tempo: None,
        };
        let pickup = Pickup::accents(a, b, plan, 8000, 1).unwrap();
        let mut mix = guitar.clone();
        let before = pickup.loss(&mix);
        assert!(pickup.layer(&mut mix));
        assert!(pickup.loss(&mix) < before * 0.5);
        let lag = |offset: usize| {
            (8250..9700)
                .map(|i| (mix[i] - guitar[i]) * pulses[i + offset - 1])
                .sum::<f32>()
        };
        assert!(lag(1) > lag(0) && lag(1) > lag(2));
        assert_eq!(mix[0], guitar[0]);
        assert_eq!(&mix[36000..], &guitar[36000..]);
        assert!(!pickup.layer(&mut pulses.clone()));
        assert!(Pickup::accents(a, a, plan, 8000, 1).is_none());
        assert!(Pickup::accents(
            a,
            Deck {
                vocals: &pulses,
                ..b
            },
            plan,
            8000,
            1
        )
        .is_none());
        assert!(Pickup::accents(
            Deck {
                harmonic: &silence,
                ..a
            },
            b,
            plan,
            8000,
            1
        )
        .is_none());
    }

    #[test]
    fn pre_drop_hits_enter_only_when_the_outgoing_rhythm_is_clear() {
        let rate = 8000;
        let n = rate * 10;
        let tone = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / rate as f32).sin();
        let guitar: Vec<_> = (0..n).map(|i| 0.07 * tone(i, 210.0)).collect();
        let beat: Vec<_> = (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                if t >= 7.0 {
                    0.45 * tone(i, 840.0)
                } else if t < 6.45 && t % 0.5 < 0.15 {
                    0.18 * tone(i, 640.0)
                } else {
                    0.0
                }
            })
            .collect();
        let zero = vec![0.0; n];
        let a = Deck {
            pcm: &guitar,
            harmonic: &guitar,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &beat,
            harmonic: &zero,
            ..a
        };
        let plan = Bridge {
            length: 10.0,
            cut: 6.0,
            width: 2.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: true,
            locked: false,
            tempo: None,
        };
        let pickup = Pickup::analyze(a, b, plan, rate as u32, 1).unwrap();
        let mut mix = guitar.clone();
        let before = pickup.loss(&mix);
        assert!(pickup.layer(&mut mix));
        assert!(pickup.loss(&mix) < before * 0.4);
        assert_eq!(&mix[7 * rate..], &guitar[7 * rate..]);
        assert_eq!(mix[0], guitar[0]);
        assert!(Pickup::analyze(
            Deck {
                harmonic: &zero,
                ..a
            },
            b,
            plan,
            rate as u32,
            1
        )
        .is_none());
        assert!(!pickup.layer(&mut beat.clone()));
    }
}

pub(super) struct BassLine<'a> {
    bass: &'a [f32],
    lead: &'a [f32],
    block: usize,
    channels: usize,
    target: Vec<f32>,
}

impl<'a> BassLine<'a> {
    pub(super) fn analyze(
        a: Deck<'a>,
        b: Deck<'a>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        let bass = a.bass?;
        let next = b.bass?;
        if plan.clash || plan.length < 4.0 || !(1..=2).contains(&channels) || rate < 8000 {
            return None;
        }
        let block = rate as usize / 10 * channels;
        let n = ((plan.length - 0.3) * 10.0) as usize;
        let n = n.min(bass.len() / block);
        if n < 24
            || [a.pcm, b.pcm, a.vocals, b.vocals, next]
                .iter()
                .any(|s| s.len() < n * block)
        {
            return None;
        }
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let initial = 0..block * 12;
        let lead = rms(&b.vocals[initial.clone()]);
        let low = rms(&bass[initial.clone()]);
        if lead < 0.036
            || lead < 0.8 * rms(&b.pcm[initial.clone()])
            || low < 0.012
            || low < 0.42 * rms(&a.pcm[initial.clone()])
            || rms(&a.vocals[initial.clone()]) > low * 0.24
            || rms(&next[initial]) > low * 0.16
        {
            return None;
        }
        let mut lowpass = [Split::new(rate), Split::new(rate)];
        let mut stop = n;
        let mut sounding = 0;
        for i in 0..n {
            let at = i * block..(i + 1) * block;
            let mut bottom = 0.0;
            let mut backing = 0.0;
            for k in at.clone() {
                let x = b.pcm[k] - b.vocals[k];
                let lo = lowpass[0].next(x, k % channels)[0];
                bottom += lowpass[1].next(lo, k % channels)[0].powi(2);
                backing += x * x;
            }
            let kick = (bottom / block as f32).sqrt();
            let rest = (backing / block as f32).sqrt();
            if rms(&next[at.clone()]) > (0.18 * low).clamp(0.002, 0.006)
                || kick > (0.32 * low).clamp(0.005, 0.015)
                || rest > (lead * 0.52).min(0.075)
                || rms(&a.vocals[at.clone()]) > (0.30 * low).max(0.007)
            {
                stop = i;
                break;
            }
            if rms(&bass[at]) > 0.007 {
                sounding += 1;
            }
        }
        if stop < 24 || sounding * 2 < stop {
            return None;
        }
        let end = stop * block;
        let risks = crate::crossfade::harmony::Harmony::low_conflicts(
            &b.vocals[..end],
            &bass[..end],
            rate,
            channels,
        );
        let safe = risks.iter().filter(|(_, risk)| *risk < 0.22).count();
        if safe < 3 || safe * 4 < risks.len() * 3 {
            return None;
        }
        let mut target = Vec::new();
        for i in 0..stop {
            let t = (i as f32 + 0.5) * 0.1;
            let risk = risks
                .iter()
                .map(|&(at, c)| c * (1.0 - smooth(0.12, 0.42, (at - t).abs())))
                .fold(0.0_f32, f32::max);
            let at = i * block..(i + 1) * block;
            let strength = smooth(0.003, 0.02, rms(&bass[at]));
            let compatible = 1.0 - smooth(0.16, 0.48, risk);
            target.push((0.66 + 0.25 * strength) * compatible * (1.0 - 0.65 * risk));
        }
        let mut consecutive = 0;
        if !target.iter().any(|&v| {
            consecutive = if v > 0.38 { consecutive + 1 } else { 0 };
            consecutive >= 20
        }) {
            return None;
        }
        let span = (target.len() as f32 * 0.1 - 0.15).min(plan.length - 0.45);
        let width = (plan.period * 1.6).clamp(0.55, 1.15);
        for (i, v) in target.iter_mut().enumerate() {
            let t = (i as f32 + 0.5) * 0.1;
            *v *= 1.0 - smooth(span - width, span, t);
        }
        Some(Self {
            bass,
            lead: b.vocals,
            channels,
            block,
            target,
        })
    }

    fn envelope(&self, pcm: &[f32]) -> (f32, Vec<f32>) {
        let mut correction = Vec::with_capacity(self.target.len());
        let mut loss = 0.0;
        for (i, &target) in self.target.iter().enumerate() {
            let at = i * self.block..(i + 1) * self.block;
            let mut xx = 0.0;
            let mut yy = 0.0;
            let mut xy = 0.0;
            let mut xz = 0.0;
            let mut yz = 0.0;
            let mut zz = 0.0;
            for k in at.step_by(3) {
                let (x, y, z) = (self.bass[k], self.lead[k], pcm[k]);
                xx += x * x;
                yy += y * y;
                xy += x * y;
                xz += x * z;
                yz += y * z;
                zz += z * z;
            }
            let residual = xx - xy * xy / (yy + 0.0001);
            let gain = (xz - xy * yz / (yy + 0.0001)) / (residual + 0.0001);
            let clear = smooth(0.55, 0.90, residual / (xx + 0.0001));
            let room = (0.52 * ((zz + 0.0001) / (xx + 0.0001)).sqrt()).min(target);
            let gap = (room - gain).clamp(0.0, target) * clear;
            let strength = smooth(0.006, 0.022, (xx * 3.0 / self.block as f32).sqrt());
            correction.push(gap * strength);
            loss += gap * strength;
        }
        (loss / self.target.len() as f32, correction)
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        self.envelope(pcm).0
    }

    pub(super) fn add(&self, pcm: &mut [f32], amount: f32) {
        let (_, mut correction) = self.envelope(pcm);
        correction[0] = 0.0;
        correction.push(0.0);
        let frames = self.block / self.channels;
        for (i, pair) in correction.windows(2).enumerate() {
            for j in 0..frames {
                let t = smooth(0.0, frames as f32, j as f32);
                let gain = amount * (pair[0] + t * (pair[1] - pair[0]));
                let start = i * self.block + j * self.channels;
                for k in start..start + self.channels {
                    pcm[k] += gain * self.bass[k];
                }
            }
        }
    }
}

#[cfg(test)]
mod bass_tests {
    use super::*;
    #[test]
    fn bass_under_a_solo_stops_before_the_new_downbeat_and_avoids_semitones() {
        let n = 8000 * 6;
        let tone = |f: f32, volume: f32| {
            (0..n)
                .map(|i| volume * (std::f32::consts::TAU * f * i as f32 / 8000.0).sin())
                .collect::<Vec<_>>()
        };
        let bass = tone(110.0, 0.06);
        let voice = tone(440.0, 0.16);
        let dissonant = tone(466.16, 0.16);
        let silent = vec![0.0; n];
        let mut next = bass.clone();
        next[..36000].fill(0.0);
        let a = Deck {
            pcm: &bass,
            bass: Some(&bass),
            harmonic: &silent,
            vocals: &silent,
        };
        let b = Deck {
            pcm: &voice,
            bass: Some(&next),
            harmonic: &silent,
            vocals: &voice,
        };
        let plan = Bridge {
            length: 6.0,
            cut: 2.5,
            width: 1.0,
            period: 0.5,
            locked: false,
            clash: false,
            tempo: None,
            style: super::super::Style::VocalB,
        };
        let line = BassLine::analyze(a, b, plan, 8000, 1).unwrap();
        let mut mix: Vec<_> = voice
            .iter()
            .enumerate()
            .map(|(i, x)| if i < 16000 { x + bass[i] } else { *x })
            .collect();
        let old = mix.clone();
        let before = line.loss(&mix);
        line.add(&mut mix, 1.0);
        assert!(before > 0.15 && line.loss(&mix) < before * 0.40);
        assert_eq!(mix[..15000], old[..15000]);
        assert_eq!(mix[36000..], old[36000..]);
        let mut high = voice.clone();
        let clap = tone(2800.0, 0.06);
        for i in 20000..20300 {
            high[i] += clap[i];
        }
        let soft_clap = BassLine::analyze(a, Deck { pcm: &high, ..b }, plan, 8000, 1).unwrap();
        assert_eq!(line.target.len(), soft_clap.target.len());
        let mut kick = voice.clone();
        for i in 24000..24800 {
            kick[i] += bass[i];
        }
        let stopped = BassLine::analyze(a, Deck { pcm: &kick, ..b }, plan, 8000, 1).unwrap();
        assert_eq!(stopped.target.len(), 30);
        let mut intro = voice.clone();
        intro[..3600].copy_from_slice(&dissonant[..3600]);
        let late = BassLine::analyze(
            a,
            Deck {
                pcm: &intro,
                vocals: &intro,
                ..b
            },
            plan,
            8000,
            1,
        )
        .unwrap();
        assert!(late.target[2] < 0.04 && late.target[25] > 0.75);
        assert!(BassLine::analyze(
            a,
            Deck {
                pcm: &voice[..4000],
                ..b
            },
            plan,
            8000,
            1
        )
        .is_none());
        assert!(BassLine::analyze(
            a,
            Deck {
                bass: Some(&bass),
                ..b
            },
            plan,
            8000,
            1
        )
        .is_none());
        assert!(BassLine::analyze(
            a,
            Deck {
                vocals: &dissonant,
                pcm: &dissonant,
                ..b
            },
            plan,
            8000,
            1
        )
        .is_none());
        assert!(BassLine::analyze(
            Deck {
                vocals: &voice,
                ..a
            },
            b,
            plan,
            8000,
            1
        )
        .is_none());
    }
}
