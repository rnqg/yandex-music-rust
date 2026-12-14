use super::{smooth, Deck};

struct Frame {
    residual: Vec<f32>,
    energy: f32,
    target: f32,
    weight: f32,
    room: f32,
}

pub(super) struct Motif {
    frames: Vec<Frame>,
    block: usize,
    channels: usize,
    stride: usize,
}

impl Motif {
    pub(super) fn solo_bass(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        length: f32,
        tension: &[(f32, f32)],
    ) -> Option<Self> {
        let low = a.bass?;
        let melody = b.bass?;
        let hop = rate as usize / 10 * channels;
        let n = (melody.len() / hop).min(55);
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt();
        let mut notes = 0;
        let mut first = None;
        for i in 0..n {
            let at = i * hop..(i + 1) * hop;
            let lead = rms(&melody[at.clone()]);
            let mix = rms(&b.pcm[at.clone()]);
            if lead < 0.006 || lead < 0.72 * mix {
                continue;
            }
            let old = rms(&a.pcm[at.clone()]);
            if rms(&low[at.clone()]) > 0.16 * lead
                || old > 0.095
                || rms(&a.vocals[at.clone()]) > 0.12 * lead
                || rms(&b.vocals[at]) > 0.12 * lead
            {
                return None;
            }
            first.get_or_insert(i);
            notes += 1;
        }
        if notes < 5 || first? > 18 {
            return None;
        }
        let last = n * hop;
        let mut risks = crate::crossfade::harmony::Harmony::low_conflicts(
            &a.harmonic[..last],
            &melody[..last],
            rate,
            channels,
        );
        risks.extend_from_slice(tension);
        let mut result = Self::analyze(
            a,
            Deck {
                harmonic: melody,
                ..b
            },
            rate,
            channels,
            length,
            &risks,
        )?;
        for (i, frame) in result.frames.iter_mut().enumerate() {
            let at = i * result.block..(i + 1) * result.block;
            let lead = rms(&melody[at.clone()]);
            let level = rms(&a.pcm[at.clone()]);
            let room = 1.0 - smooth(0.06, 0.22, rms(&low[at]) / (lead + 0.001));
            let balance = (0.50 * level / (lead + 0.001)).clamp(0.24, 0.74);
            frame.target = balance * smooth(0.0, 0.18, i as f32 / 12.0);
            frame.room *= room;
            frame.weight *= room;
        }
        Some(result)
    }

    fn exposed_pickup(
        a: Deck<'_>,
        b: Deck<'_>,
        block: usize,
        count: usize,
    ) -> Option<(usize, f32)> {
        let bass = b.bass?;
        let limit = count.min(b.pcm.len() / block);
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt();
        let mut levels = Vec::new();
        for i in 0..limit {
            let at = i * block..(i + 1) * block;
            let source = rms(&b.pcm[at.clone()]);
            if rms(&b.vocals[at.clone()]) > 0.006 + source * 0.15
                || rms(&bass[at.clone()]) > 0.004 + source * 0.13
            {
                break;
            }
            let h = rms(&b.harmonic[at.clone()]);
            if source > 0.01 && h < 0.82 * source {
                break;
            }
            levels.push(h);
        }
        let n = levels.len();
        if n < 20 {
            return None;
        }
        let first = levels.iter().position(|&x| x > 0.006)?;
        if first + 16 > n {
            return None;
        }
        let part = (n - first) / 3;
        let start = rms(&levels[first..first + part]);
        let middle = rms(&levels[first + part..n - part]);
        let last = rms(&levels[n - part..]);
        let loud = rms(&a.pcm[first * block..n * block]);
        if !(0.014..0.095).contains(&last)
            || middle < start * 1.12
            || last < middle * 1.12
            || last < start * 1.9
            || loud < last * 1.45
            || rms(&a.harmonic[first * block..n * block]) < 0.38 * loud
        {
            return None;
        }
        let mut envelope = levels[first..].chunks(4).map(rms).collect::<Vec<_>>();
        let mut gaps = 0;
        for pair in envelope.windows(2) {
            if pair[1] + 0.002 < 0.60 * pair[0] {
                gaps += 1;
            }
        }
        if gaps > 1 {
            return None;
        }
        envelope.sort_by(f32::total_cmp);
        let body = envelope[envelope.len() / 2];
        Some((n, smooth(1.7, 4.0, loud / (body + 0.002))))
    }

    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        length: f32,
        tension: &[(f32, f32)],
    ) -> Option<Self> {
        if a.bass.is_none() || b.bass.is_none() || length < 3.0 {
            return None;
        }
        let block = (rate as usize / 12).max(1) * channels;
        let stride = (rate as usize / 12000).max(1) * channels;
        let dt = block as f32 / (rate as f32 * channels as f32);
        let count = ((length * 0.53).min(5.5) / dt) as usize;
        let pickup = Self::exposed_pickup(a, b, block, count);
        #[cfg(test)]
        if let Some((n, amount)) = pickup {
            println!("rising pickup {:.3} strength {amount:.3}", n as f32 * dt);
        }
        let mut frames = Vec::new();
        let mut total = 0.0;
        for i in 0..count.min(b.pcm.len() / block) {
            let time = (i as f32 + 0.5) * dt;
            let sample = |s: &[f32]| {
                s[i * block..(i + 1) * block]
                    .chunks_exact(channels)
                    .step_by(stride / channels)
                    .flat_map(|x| x.iter().copied())
                    .collect::<Vec<_>>()
            };
            let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>();
            let h = sample(b.harmonic);
            let mut other = sample(b.pcm);
            let norm = h.len() as f32;
            let rms = |x: &[f32]| (dot(x, x) / norm).sqrt();
            let level = rms(&h);
            let dominance = level / (0.001 + rms(&other));
            for (x, y) in other.iter_mut().zip(&h) {
                *x -= y;
            }
            let left = sample(a.pcm);
            let mut residual = h.clone();
            let remove = |x: &mut [f32], y: &[f32]| {
                let k = dot(x, y) / (dot(y, y) + 1.0e-8);
                for (u, v) in x.iter_mut().zip(y) {
                    *u -= k * v;
                }
            };
            remove(&mut other, &left);
            remove(&mut residual, &left);
            remove(&mut residual, &other);
            let energy = dot(&residual, &residual);
            let independent = energy / (dot(&h, &h) + 1.0e-8);
            let risk = tension
                .iter()
                .filter(|(t, _)| (t - time).abs() < 0.50)
                .map(|&(_, x)| x)
                .fold(0.0, f32::max);
            let vocal = rms(&sample(b.vocals)) / (0.004 + level);
            let weight = smooth(0.002, 0.010, level)
                * smooth(0.42, 0.84, dominance)
                * smooth(0.32, 0.75, independent)
                * (1.0 - smooth(0.18, 0.55, vocal))
                * (1.0 - smooth(0.14, 0.46, risk));
            let space = 1.0 - smooth(0.012, 0.085, rms(&sample(a.harmonic)));
            let opening = pickup.map_or(0.0, |(n, strength)| {
                let progress = (i as f32 + 0.5) / n as f32;
                strength * smooth(0.0, 0.22, progress) * (1.0 - smooth(0.82, 1.0, progress))
            });
            let target = (0.36 + 0.37 * space).max(1.03 * opening) * smooth(0.0, 0.24, time);
            total += weight * dt;
            let room = (1.0 - smooth(0.14, 0.46, risk)) * (1.0 - smooth(0.18, 0.55, vocal));
            frames.push(Frame {
                residual,
                energy,
                target,
                weight,
                room,
            });
        }
        (total >= 0.32).then_some(Self {
            frames,
            block,
            channels,
            stride,
        })
    }

    fn gain(&self, frame: &Frame, output: &[f32]) -> f32 {
        let signal = output
            .chunks_exact(self.channels)
            .step_by(self.stride / self.channels)
            .flatten();
        let dot = signal.zip(&frame.residual).map(|(x, y)| x * y).sum::<f32>();
        (dot / frame.energy.max(1.0e-8)).clamp(-0.2, 1.5)
    }

    pub(super) fn loss(&self, output: &[f32]) -> f32 {
        let mut weight = 0.0;
        let mut cost = 0.0;
        for (frame, chunk) in self.frames.iter().zip(output.chunks_exact(self.block)) {
            weight += frame.weight;
            let gain = self.gain(frame, chunk);
            cost += frame.weight
                * ((frame.target - gain).max(0.0).powi(2) + (gain - 1.10).max(0.0).powi(2));
        }
        cost / weight.max(6.0)
    }

    pub(super) fn restore(&self, output: &mut [f32], instrument: &[f32]) -> bool {
        let mut gains: Vec<_> = self
            .frames
            .iter()
            .zip(output.chunks_exact(self.block))
            .map(|(frame, chunk)| {
                let actual = self.gain(frame, chunk);
                frame.weight * (frame.target - actual).clamp(0.0, 0.70)
            })
            .collect();
        if gains.iter().all(|&x| x < 0.09) {
            return false;
        }
        for _ in 0..3 {
            let old = gains.clone();
            for (i, g) in gains.iter_mut().enumerate() {
                let left = if i == 0 { 0.0 } else { old[i - 1] };
                let right = old.get(i + 1).copied().unwrap_or(0.0);
                *g = (left + 2.0 * old[i] + right) * 0.25;
            }
        }
        for (i, gain) in gains.iter_mut().enumerate() {
            let room = self.frames[i]
                .room
                .min(self.frames.get(i + 1).map_or(0.0, |f| f.room));
            *gain *= room;
        }
        let end = gains.len() * self.block;
        for (i, (out, src)) in output[..end]
            .chunks_exact_mut(self.channels)
            .zip(instrument.chunks_exact(self.channels))
            .enumerate()
        {
            let at = i * self.channels;
            let j = at / self.block;
            let x = smooth(0.0, self.block as f32, (at % self.block) as f32);
            let before = if j == 0 { 0.0 } else { gains[j - 1] };
            let after = if j + 1 == gains.len() { 0.0 } else { gains[j] };
            let g = before + (after - before) * x;
            for (sample, source) in out.iter_mut().zip(src) {
                *sample += g * source;
            }
        }
        true
    }
}

pub(super) struct Prelude {
    hop: usize,
    channels: usize,
    frames: Vec<(f32, f32, f32)>,
}

impl Prelude {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        tension: &[(f32, f32)],
    ) -> Option<Self> {
        use symphonia::core::dsp::{complex::Complex, fft::Fft};
        let bass = b.bass?;
        let hop = rate as usize / 10 * channels;
        let size = a.pcm.len().min(b.pcm.len()) / hop;
        if size < 35 || a.bass.is_none() {
            return None;
        }
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let limit = (size - 7).min(65);
        let mut end = None;
        let mut levels = Vec::new();
        for i in 0..limit {
            let at = i * hop..(i + 1) * hop;
            let source = &b.pcm[at.clone()];
            let level = rms(source);
            let stem = &b.harmonic[at.clone()];
            let rest = (source
                .iter()
                .zip(stem)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
                / hop as f32)
                .sqrt();
            if rms(&b.vocals[at.clone()]) > 0.006 + 0.16 * level
                || rms(&bass[at.clone()]) > 0.004 + 0.18 * level
                || rest > 0.006 + 0.27 * level
            {
                end = Some(i);
                break;
            }
            levels.push(level);
        }
        let n = end.filter(|&i| i >= 13)?;
        let boundary = n * hop;
        let level = rms(&levels);
        let next = rms(&b.pcm[boundary..boundary + 5 * hop]);
        if !(0.004..=0.105).contains(&level)
            || next < 1.24 * level
            || levels.iter().filter(|&&v| v >= 0.30 * level).count() * 4 < 3 * n
            || rms(&a.pcm[..boundary]) < 0.8 * level
        {
            return None;
        }
        let bins = (hop / channels).next_power_of_two();
        let fft = Fft::new(bins);
        let mut spectrum = vec![Complex::default(); bins];
        let mut frames = Vec::with_capacity(n);
        let mut diffuse = 0.0;
        let mut low = f32::INFINITY;
        let mut high = 0.0_f32;
        for (i, &amplitude) in levels.iter().enumerate() {
            let at = i * hop..(i + 1) * hop;
            let music = &b.harmonic[at.clone()];
            spectrum.fill(Complex::default());
            for (j, frame) in music.chunks_exact(channels).enumerate() {
                let w = 0.5
                    - 0.5 * (std::f32::consts::TAU * j as f32 * channels as f32 / hop as f32).cos();
                spectrum[j] = Complex::new(w * frame[0], w * frame[channels - 1]);
            }
            fft.fft_inplace(&mut spectrum);
            let mut bands = [0.0; 40];
            for (k, z) in spectrum.iter().enumerate() {
                let hz = k.min(bins - k) * rate as usize / bins;
                bands[(hz / 125).min(39)] += z.re * z.re + z.im * z.im;
            }
            let total = bands.iter().sum::<f32>().max(1.0e-8);
            let concentration = bands.iter().copied().fold(0.0, f32::max) / total;
            let air = bands[8..].iter().sum::<f32>() / total;
            let weight = smooth(0.003, 0.015, amplitude);
            let openness = (1.0 - smooth(0.25, 0.65, concentration)) * smooth(0.08, 0.32, air);
            diffuse += weight * openness;
            if weight > 0.6 {
                low = low.min(air);
                high = high.max(air);
            }
            let time = (i as f32 + 0.5) * 0.1;
            let clash = tension
                .iter()
                .map(|&(s, v)| v * (1.0 - smooth(0.08, 0.36, (s - time).abs())))
                .fold(0.0, f32::max);
            let protection = smooth(0.008, 0.05, rms(&a.vocals[at.clone()]));
            let room = (1.0 - protection) * (1.0 - clash * (1.0 - openness));
            let envelope =
                smooth(0.0, 0.18 * n as f32, i as f32) * smooth(0.0, 2.5, (n - i) as f32);
            let ratio = rms(&a.pcm[at]) / (amplitude + 0.0001);
            let target = (0.50 + 0.22 * openness + 0.10 * ratio.min(3.0)) * envelope * room;
            frames.push((target, weight * room, envelope * room));
        }
        if diffuse < 0.32 * n as f32 || high - low < 0.16 {
            return None;
        }
        Some(Self {
            hop,
            channels,
            frames,
        })
    }

    fn contribution(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32], i: usize) -> f32 {
        let span = i * self.hop..(i + 1) * self.hop;
        let x = &a.pcm[span.clone()];
        let y = &b.harmonic[span.clone()];
        let z = &mix[span];
        let dot =
            |u: &[f32], v: &[f32]| u.iter().zip(v).step_by(5).map(|(a, b)| a * b).sum::<f32>();
        let bleed = dot(x, y) / (dot(x, x) + 1e-6);
        let power = dot(y, y) - bleed * dot(x, y);
        ((dot(z, y) - bleed * dot(z, x)) / (power + 1e-5)).clamp(0.0, 1.5)
    }

    pub(super) fn loss(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32]) -> f32 {
        let mut sum = 0.0;
        for (i, &(target, weight, _)) in self.frames.iter().enumerate() {
            let gain = self.contribution(a, b, mix, i);
            sum += weight * ((target - gain).max(0.0).powi(2) + (gain - 1.15).max(0.0).powi(2));
        }
        sum / self.frames.len() as f32
    }

    pub(super) fn layer(&self, a: Deck<'_>, b: Deck<'_>, mix: &mut [f32], depth: f32) {
        let n = self.frames.len();
        let mut gain = vec![0.0; n + 1];
        for (i, &(target, _, _)) in self.frames.iter().enumerate() {
            gain[i] = (target - self.contribution(a, b, mix, i)).clamp(0.0, 0.95);
        }
        for _ in 0..3 {
            let old = gain.clone();
            for j in 1..n {
                gain[j] = 0.25 * (old[j - 1] + 2.0 * old[j] + old[j + 1]);
            }
        }
        for (g, &(_, _, room)) in gain.iter_mut().zip(&self.frames) {
            *g *= room * depth;
        }
        for (i, block) in mix.chunks_exact_mut(self.hop).take(n).enumerate() {
            for (j, frame) in block.chunks_exact_mut(self.channels).enumerate() {
                let t = (j * self.channels) as f32 / self.hop as f32;
                let g = gain[i] + (gain[i + 1] - gain[i]) * smooth(0.0, 1.0, t);
                let offset = i * self.hop + j * self.channels;
                for (ch, sample) in frame.iter_mut().enumerate() {
                    *sample += g * b.harmonic[offset + ch];
                }
            }
        }
    }
}

pub(super) struct Rise {
    shape: Vec<f32>,
    axis: Vec<f32>,
    norm: f64,
}

impl Rise {
    fn sweeping(samples: &[f32], hop: usize, rate: u32, channels: usize) -> bool {
        let factor = (rate as usize / 8000).max(1);
        let sr = rate as f32 / factor as f32;
        let mut periods = Vec::new();
        for chunk in samples.chunks_exact(hop) {
            let mono: Vec<_> = chunk
                .chunks_exact(channels * factor)
                .map(|w| w.iter().sum::<f32>() / w.len() as f32)
                .collect();
            let power = mono.iter().map(|x| x * x).sum::<f32>();
            if power < 0.000025 * mono.len() as f32 {
                continue;
            }
            let mut last = 0.0;
            let mut rising = false;
            for k in (sr / 980.0) as usize..(sr / 110.0) as usize {
                let v = mono.iter().zip(&mono[k..]).map(|(x, y)| x * y).sum::<f32>() / power;
                if rising && v < last && last > 0.32 {
                    periods.push((k - 1) as f32);
                    break;
                }
                rising = v > last;
                last = v;
            }
        }
        let n = periods.len();
        if n < 9 || n * 2 < samples.len() / hop {
            return false;
        }
        let avg = |s: &[f32]| s.iter().sum::<f32>() / s.len() as f32;
        let travel = (avg(&periods[..n / 4]) / avg(&periods[n - n / 4..])).ln();
        let reversals = periods
            .windows(2)
            .filter(|pair| pair[1] > pair[0] * 1.08)
            .count();
        let largest = periods
            .windows(2)
            .map(|p| (p[1] / p[0]).ln().abs())
            .fold(0.0, f32::max);
        travel > 0.26 && reversals * 6 < n && largest < 0.22
    }

    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        length: f32,
        tension: &[(f32, f32)],
    ) -> Option<Self> {
        let bass = b.bass?;
        let hop = rate as usize / 10 * channels;
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let mut levels = Vec::new();
        let mut boundary = None;
        for (i, frame) in b
            .pcm
            .chunks_exact(hop)
            .take(((length * 5.0) as usize).min(65))
            .enumerate()
        {
            let at = i * hop;
            let level = rms(frame);
            if level > 0.145
                || rms(&b.vocals[at..at + hop]) > 0.004 + 0.09 * level
                || rms(&bass[at..at + hop]) > 0.005 + 0.12 * level
            {
                boundary = Some(i);
                break;
            }
            levels.push(level);
        }
        let count = boundary.filter(|&n| n >= 14)?;
        let end = count * hop;
        let duration = end as f32 / (rate as f32 * channels as f32);
        if tension
            .iter()
            .any(|&(t, risk)| t >= 0.0 && t < duration && risk > 0.32)
            && !Self::sweeping(&b.pcm[..end], hop, rate, channels)
        {
            return None;
        }
        let early = rms(&levels[..count / 3]);
        let late = rms(&levels[count - count / 4..]);
        let arrival = rms(&b.pcm[end..(end + hop * 3).min(b.pcm.len())]);
        let drops = levels
            .windows(2)
            .filter(|v| v[1] + 0.003 < 0.75 * v[0])
            .count();
        if late < 0.035
            || late < 3.5 * early
            || arrival < 1.65 * late
            || drops * 8 > count
            || rms(&a.pcm[..end]) < 1.5 * late
        {
            return None;
        }
        let mut shape = Vec::with_capacity(end);
        let mut axis = Vec::with_capacity(end);
        let dot = |x: &[f32], y: &[f32]| {
            x.iter()
                .zip(y)
                .map(|(&l, &r)| f64::from(l) * f64::from(r))
                .sum::<f64>()
        };
        for (i, (outgoing, incoming)) in a.pcm[..end]
            .chunks_exact(hop)
            .zip(b.pcm[..end].chunks_exact(hop))
            .enumerate()
        {
            let leakage = (dot(outgoing, incoming) / (dot(outgoing, outgoing) + 1.0e-9)) as f32;
            for (j, (&x, &y)) in outgoing.iter().zip(incoming).enumerate() {
                let t = ((i * hop + j) / channels) as f32 / rate as f32;
                let gain = smooth(0.0, duration * 0.36, t)
                    * (1.0 - smooth(duration - 0.18, duration - 0.01, t));
                shape.push(y * gain);
                axis.push((y - x * leakage) * gain);
            }
        }
        let norm = dot(&shape, &axis);
        if norm <= 0.75 * dot(&shape, &shape) {
            return None;
        }
        Some(Self { shape, axis, norm })
    }

    pub(super) fn presence(&self, pcm: &[f32]) -> f32 {
        (self
            .axis
            .iter()
            .zip(pcm)
            .map(|(&x, &y)| f64::from(x) * f64::from(y))
            .sum::<f64>()
            / self.norm) as f32
    }

    pub(super) fn lift(&self, pcm: &mut [f32]) -> bool {
        let gain = (0.90 - self.presence(pcm)).min(0.76);
        if gain < 0.12 {
            return false;
        }
        for (x, y) in pcm.iter_mut().zip(&self.shape) {
            *x += gain * y;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_texture_can_precede_a_word_without_lifting_vocals_or_static_notes() {
        let n = 40000;
        let mut seed = 4521u32;
        let voice = |i: usize| 0.18 * (i as f32 * 0.14).sin();
        let texture: Vec<_> = (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                match i {
                    0..16000 => 0.04 * (seed as i32 as f32 / i32::MAX as f32),
                    16000..24000 => 0.035 * (i as f32 * 0.32).sin(),
                    _ => 0.0,
                }
            })
            .collect();
        let note: Vec<_> = (0..n)
            .map(|i| {
                if i < 24000 {
                    0.04 * (i as f32 * 0.32).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let words: Vec<_> = (0..n)
            .map(|i| if i < 24000 { 0.0 } else { voice(i) })
            .collect();
        let sound: Vec<_> = texture.iter().zip(&words).map(|(x, y)| x + y).collect();
        let pitched: Vec<_> = note.iter().zip(&words).map(|(x, y)| x + y).collect();
        let bed: Vec<_> = (0..n).map(|i| 0.11 * (i as f32 * 0.18).sin()).collect();
        let zero = vec![0.0; n];
        let a = Deck {
            pcm: &bed,
            harmonic: &bed,
            bass: Some(&zero),
            vocals: &zero,
        };
        let b = Deck {
            pcm: &sound,
            harmonic: &texture,
            vocals: &words,
            ..a
        };
        let motion = Prelude::analyze(a, b, 8000, 1, &[(2.4, 1.0)]).unwrap();
        let mut mix = bed.clone();
        let before = motion.loss(a, b, &mix);
        motion.layer(a, b, &mut mix, 1.0);
        assert!(motion.loss(a, b, &mix) < before * 0.4);
        assert!(motion.contribution(a, b, &mix, 12) > 0.60);
        assert!(motion.contribution(a, b, &mix, 24) < 0.10);
        assert_eq!(&mix[24000..], &bed[24000..]);
        assert_eq!(mix[0], bed[0]);
        let static_note = Deck {
            pcm: &pitched,
            harmonic: &note,
            ..b
        };
        assert!(Prelude::analyze(a, static_note, 8000, 1, &[]).is_none());
        assert!(Prelude::analyze(
            a,
            Deck {
                vocals: &sound,
                ..b
            },
            8000,
            1,
            &[]
        )
        .is_none());
    }

    #[test]
    fn opening_bass_is_a_melody_only_with_space_below_the_outgoing_music() {
        let n = 64000;
        let silent = vec![0.0; n];
        let piano: Vec<_> = (0..n).map(|i| 0.038 * (i as f32 * 0.215).sin()).collect();
        let bass: Vec<_> = (0..n)
            .map(|i| {
                if (4000..19000).contains(&i) {
                    0.070 * (i as f32 * 0.08).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let a = Deck {
            pcm: &piano,
            harmonic: &piano,
            vocals: &silent,
            bass: Some(&silent),
        };
        let b = Deck {
            pcm: &bass,
            harmonic: &silent,
            vocals: &silent,
            bass: Some(&bass),
        };
        let analyze = |deck| Motif::solo_bass(deck, b, 8000, 1, 8.0, &[]);
        let lead = analyze(a).unwrap();
        let mut mix = piano.clone();
        let initial = lead.loss(&mix);
        assert!(lead.restore(&mut mix, &bass));
        assert!(lead.loss(&mix) < initial * 0.30);
        assert_eq!(&mix[19000..], &piano[19000..]);
        assert!(analyze(Deck {
            bass: Some(&bass),
            ..a
        })
        .is_none());
        assert!(analyze(Deck {
            vocals: &piano,
            ..a
        })
        .is_none());
    }

    #[test]
    fn plucked_pickup_keeps_the_crescendo_under_a_loud_sustained_chord() {
        let n = 80000;
        let zero = vec![0.0; n];
        let sine = |i: usize, hz: f32| (std::f32::consts::TAU * hz * i as f32 / 8000.0).sin();
        let bed: Vec<_> = (0..n).map(|i| 0.28 * sine(i, 262.0)).collect();
        let guitar: Vec<_> = (0..n)
            .map(|i| {
                let shape = 1.0 - 0.42 * (i % 2160) as f32 / 2160.0;
                let ramp = (i as f32 / 38000.0).min(1.0);
                shape * (0.012 + 0.086 * ramp) * sine(i, 392.0)
            })
            .collect();
        let vocal: Vec<_> = (0..n)
            .map(|i| {
                if i > 38000 {
                    0.14 * sine(i, 523.0)
                } else {
                    0.0
                }
            })
            .collect();
        let pcm: Vec<_> = guitar.iter().zip(&vocal).map(|(x, y)| x + y).collect();
        let a = Deck {
            pcm: &bed,
            vocals: &zero,
            harmonic: &bed,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &pcm,
            vocals: &vocal,
            harmonic: &guitar,
            ..a
        };
        assert!(Motif::exposed_pickup(a, b, 666, 63).is_some());
        assert!(Motif::exposed_pickup(a, a, 666, 63).is_none());
        assert!(Motif::exposed_pickup(
            a,
            Deck {
                vocals: &guitar,
                ..b
            },
            666,
            63
        )
        .is_none());
        let m = Motif::analyze(a, b, 8000, 1, 10.0, &[]).unwrap();
        let original: Vec<_> = bed.iter().zip(&guitar).map(|(x, y)| x + 0.25 * y).collect();
        let mut mix = original.clone();
        let before = m.loss(&mix);
        assert!(m.restore(&mut mix, &guitar));
        assert!(m.loss(&mix) < before * 0.18);
        let energy = |start: usize| {
            (start..start + 8000)
                .map(|i| (mix[i] - bed[i]).powi(2))
                .sum::<f32>()
        };
        assert!(energy(23000) > energy(6000) * 2.0);
        assert_eq!(&mix[38000..], &original[38000..]);
        let danger: Vec<_> = (0..60).map(|i| (i as f32 * 0.1, 0.8)).collect();
        assert!(Motif::analyze(a, b, 8000, 1, 10.0, &danger).is_none());
    }

    #[test]
    fn glissando_is_distinct_from_a_sustained_note_or_a_pitch_jump() {
        let wave = |f: fn(f32) -> f32| {
            (0..24000)
                .map(|i| (std::f32::consts::TAU * f(i as f32 / 8000.0)).sin() * 0.05)
                .collect::<Vec<_>>()
        };
        let detected = |f| Rise::sweeping(&wave(f), 800, 8000, 1);
        assert!(detected(|t| t * (280.0 + 45.0 * t)));
        assert!(!detected(|t| t * 280.0));
        assert!(!detected(|t| if t < 1.5 { t * 280.0 } else { t * 560.0 }));
    }

    #[test]
    fn restores_a_rising_intro_up_to_but_never_over_the_first_line() {
        let tone = |hz: f32| {
            (0..64000)
                .map(|i| (std::f32::consts::TAU * hz * i as f32 / 8000.0).sin())
                .collect::<Vec<_>>()
        };
        let left: Vec<_> = tone(230.0).into_iter().map(|x| x * 0.37).collect();
        let incoming: Vec<_> = tone(520.0)
            .into_iter()
            .enumerate()
            .map(|(i, x)| {
                x * if i < 24000 {
                    0.14 * (i as f32 / 24000.0).powi(2)
                } else {
                    0.39
                }
            })
            .collect();
        let zero = vec![0.0; left.len()];
        let a = Deck {
            pcm: &left,
            harmonic: &left,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &incoming,
            harmonic: &incoming,
            ..a
        };
        let analyze = |deck| Rise::analyze(a, deck, 8000, 1, 8.0, &[]);
        let rise = analyze(b).unwrap();
        let mut mix = left.clone();
        assert!(rise.presence(&mix).abs() < 0.01);
        assert!(rise.lift(&mut mix));
        assert!(rise.presence(&mix) > 0.70);
        assert_eq!(&mix[24000..], &left[24000..]);
        assert!(!rise.lift(&mut incoming.clone()));
        assert!(analyze(Deck {
            vocals: &incoming,
            ..b
        })
        .is_none());
        assert!(analyze(Deck {
            bass: Some(&incoming),
            ..b
        })
        .is_none());
        assert!(analyze(a).is_none());
        assert!(Rise::analyze(a, b, 8000, 1, 8.0, &[(2.0, 0.6)]).is_none());
    }

    #[test]
    fn early_riff_is_distinct_from_the_outgoing_chord_and_a_later_drop() {
        let tone = |hz: f32| {
            (0..64000)
                .map(|i| 0.03 * (std::f32::consts::TAU * hz * i as f32 / 8000.0).sin())
                .collect::<Vec<_>>()
        };
        let left = tone(220.0);
        let h = tone(370.0);
        let mut right = h.clone();
        for x in &mut right[32000..] {
            *x *= 7.0;
        }
        let zero = vec![0.0; h.len()];
        let a = Deck {
            pcm: &left,
            harmonic: &left,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &right,
            harmonic: &h,
            ..a
        };
        let plan = Motif::analyze(a, b, 8000, 1, 8.0, &[]).unwrap();
        let mut mix = left.clone();
        let loss = plan.loss(&mix);
        assert!(loss > 0.1);
        assert!(plan.restore(&mut mix, &h));
        assert!(plan.loss(&mix) < loss * 0.15);
        assert_eq!(&mix[35000..], &left[35000..]);
        assert_eq!(mix[0], left[0]);
        assert!(!plan.restore(&mut h.clone(), &h));
        assert!(Motif::analyze(a, a, 8000, 1, 8.0, &[]).is_none());
        assert!(Motif::analyze(a, Deck { vocals: &h, ..b }, 8000, 1, 8.0, &[]).is_none());
        let clash: Vec<_> = (0..12).map(|i| (i as f32 * 0.4, 0.8)).collect();
        assert!(Motif::analyze(a, b, 8000, 1, 8.0, &clash).is_none());
    }
}
