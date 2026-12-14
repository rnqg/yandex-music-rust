use symphonia::core::dsp::{complex::Complex, fft::Fft};

pub(super) struct Rhythm {
    values: Vec<f32>,
    hop: f32,
    offset: f32,
}

impl Rhythm {
    pub fn read(samples: &[[f32; 2]], rate: f32) -> Self {
        let size = 512;
        let hop = (rate * 0.01).round().max(1.0) as usize;
        let fft = Fft::new(size);
        let window: Vec<_> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
        let mut spectrum = vec![Complex::default(); size];
        let mut previous = vec![0.0_f32; size / 2];
        let mut values = Vec::new();
        for block in samples.windows(size).step_by(hop) {
            let energy = |ch| block.iter().map(|frame| frame[ch] * frame[ch]).sum::<f32>();
            let ch = usize::from(energy(1) > energy(0));
            for ((bin, frame), weight) in spectrum.iter_mut().zip(block).zip(&window) {
                *bin = Complex::new(frame[ch] * weight, 0.0);
            }
            fft.fft_inplace(&mut spectrum);
            let mut flux = 0.0;
            for i in 3..size / 2 {
                let bin = spectrum[i];
                let magnitude = (1.0 + 8.0 * bin.re.hypot(bin.im) / size as f32).ln();
                flux += (magnitude - previous[i]).max(0.0);
                previous[i] = magnitude;
            }
            values.push(flux);
        }
        let raw = values.clone();
        for (i, value) in values.iter_mut().enumerate() {
            let neighborhood = &raw[i.saturating_sub(15)..(i + 16).min(raw.len())];
            let mean = neighborhood.iter().sum::<f32>() / neighborhood.len() as f32;
            *value = (*value - 0.8 * mean).max(0.0);
        }
        Self { values, hop: hop as f32 / rate, offset: size as f32 * 0.5 / rate }
    }

    pub fn pulse(&self, from: f32, until: f32) -> Option<(f32, f32)> {
        let bin = |time: f32| ((time - self.offset) / self.hop).max(0.0) as usize;
        let start = bin(from).min(self.values.len());
        let end = bin(until).min(self.values.len());
        let values = &self.values[start..end];
        if values.len() < 600 { return None; }
        let energy: f32 = values.iter().map(|x| x * x).sum();
        if energy < 0.00001 { return None; }
        let mut correlations = vec![0.0; 405];
        for (lag, correlation) in correlations.iter_mut().enumerate().skip(15) {
            let (mut dot, mut left, mut right) = (0.0, 0.0, 0.0);
            for (&a, &b) in values[lag..].iter().zip(values) {
                dot += a * b;
                left += a * a;
                right += b * b;
            }
            *correlation = dot / (left * right).sqrt().max(0.0000001);
        }
        let at = |lag: f32| {
            let i = lag as usize;
            correlations[i] + (correlations[i + 1] - correlations[i]) * lag.fract()
        };
        let mut best = 0.0;
        let mut period = 0.0;
        for step in 264..=800 {
            let lag = step as f32 / 8.0;
            let peaks = [at(lag), at(lag * 2.0), at(lag * 4.0)];
            let contrast = peaks[0] - 0.5 * (at(lag - 4.0) + at(lag + 4.0));
            let score = 0.4 * peaks[0] + 0.35 * peaks[1] + 0.25 * peaks[2]
                + 0.3 * contrast - 0.025 * (lag / 52.0).log2().abs();
            if contrast > 0.08 && peaks.iter().filter(|&&peak| peak > 0.20).count() >= 2 && score > best {
                best = score;
                period = lag;
            }
        }
        if best < 0.28 { return None; }
        let mut phases = [0.0_f32; 64];
        for (i, &value) in values.iter().enumerate() {
            let bin = ((i as f32 / period).fract() * 64.0).round() as usize % 64;
            phases[bin] += value;
        }
        let strength = |i| phases[i] + phases[(i + 1) % 64] + phases[(i + 63) % 64];
        let phase = (0..64).max_by(|&a, &b| strength(a).total_cmp(&strength(b)))?;
        if strength(phase) < phases.iter().sum::<f32>() * 0.13 { return None; }
        Some((period * self.hop, self.offset + (start as f32 + phase as f32 * period / 64.0) * self.hop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_quiet_transients_under_a_loud_sustained_tone_and_rejects_noise() {
        let rate = 5512.5;
        let mut random = 17_u32;
        let mut samples = Vec::new();
        let mut noise = Vec::new();
        for i in 0..(rate * 16.0) as usize {
            let t = i as f32 / rate;
            let phase = (t - 0.17).rem_euclid(60.0 / 112.0);
            let x = 0.6 * (std::f32::consts::TAU * 220.0 * t).sin()
                + 0.05 * (-phase * 45.0).exp() * (std::f32::consts::TAU * 1800.0 * t).sin();
            samples.push([x, -x]);
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let value = (random as f32 / u32::MAX as f32 - 0.5) * 0.6;
            noise.push([value, -value]);
        }
        let rhythm = Rhythm::read(&samples, rate);
        let (period, _) = rhythm.pulse(0.0, 16.0).unwrap();
        assert!((60.0 / period - 112.0).abs() < 1.0);
        assert!(Rhythm::read(&noise, rate).pulse(0.0, 16.0).is_none());
    }
}
