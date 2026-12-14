use super::super::arrangement::Deck;

const WEIGHTS: [f32; 15] = [
    0.5502835,
    0.7049026,
    0.42881733,
    2.9209273,
    -1.3063722,
    0.49383515,
    0.0088409735,
    0.77442646,
    0.36610124,
    -0.13335562,
    0.06738033,
    0.15080881,
    0.519136,
    0.6547083,
    3.1258318,
];

#[derive(Clone, Copy, Default)]
struct Features {
    relative: f32,
    power: f32,
    correlation: f32,
    residual: f32,
    side: f32,
    brightness: f32,
    crest: f32,
    strength: f32,
}

impl Features {
    fn read(voice: &[f32], mix: &[f32], rate: u32, channels: usize) -> Self {
        let n = voice.len() as f32;
        let mut v = 0.0;
        let mut m = 0.0;
        let mut x = 0.0;
        let mut peak = 0.0_f32;
        let mut shared = 0.0;
        let mut high = 0.0;
        let mut side = 0.0;
        for (i, (&value, &sample)) in voice.iter().zip(mix).enumerate() {
            let other = sample - value;
            v += value * value;
            m += other * other;
            x += sample * sample;
            shared += value * other;
            peak = peak.max(value * value);
            if i >= channels {
                high += (value - voice[i - channels]).powi(2);
            }
            if channels == 2 && i % 2 == 1 {
                side += (value - voice[i - 1]).powi(2);
            }
        }
        let v = v / n;
        let m = m / n;
        let x = x / n;
        let high = high / (n - channels as f32).max(1.0) * (rate as f32 / 44100.0).powi(2);
        Self {
            relative: (v / (0.01 * x).max(0.003_f32.powi(2)) + 1e-5)
                .log10()
                .clamp(-4.0, 2.0),
            power: (v + 1e-10).log10().clamp(-8.0, -1.0),
            residual: m / (v + 1e-7),
            correlation: (shared / n) / ((v + 1e-7) * (m + 1e-7)).sqrt(),
            side: side * 2.0 / n / (4.0 * v + 1e-7),
            brightness: ((high + 1e-8) / (v + 1e-8)).log10().clamp(-3.0, 1.0),
            crest: (1.0 + peak / (v + 1e-7)).log10(),
            strength: (v / (v + 0.0625 * m + 0.00006)).sqrt(),
        }
    }

    fn probability(self, ctx: &[Self], i: usize) -> f32 {
        let window = |radius: isize| {
            let mut min = f32::INFINITY;
            let mut max = f32::NEG_INFINITY;
            let mut sum = 0.0;
            for k in -radius..=radius {
                let value = ctx[i.saturating_add_signed(k).min(ctx.len() - 1)].relative;
                min = min.min(value);
                max = max.max(value);
                sum += value;
            }
            (min, max, sum / (2 * radius + 1) as f32)
        };
        let (low, high, local) = window(2);
        let (_, top, broad) = window(6);
        let input = [
            1.0,
            self.relative,
            self.power,
            self.correlation,
            self.correlation.abs(),
            self.side,
            self.brightness,
            self.crest,
            low,
            high,
            local,
            broad,
            top,
            self.relative.max(0.0),
            self.strength,
        ];
        let logit = input.iter().zip(WEIGHTS).map(|(x, w)| x * w).sum::<f32>();
        let p = 1.0 / (1.0 + (-logit).exp());
        let unique = 1.0 - ((self.correlation.abs() - 0.18) / 0.42).clamp(0.0, 1.0);
        let spill = super::smooth(0.60, 0.94, self.correlation.abs())
            * super::smooth(0.04, 0.24, self.residual);
        p.min(self.strength + unique * 0.19) * (0.5 + unique * 0.5) * (1.0 - spill)
    }
}

pub(in crate::crossfade) fn detect(deck: Deck<'_>, rate: u32, channels: usize) -> Vec<f32> {
    let step = (rate as usize / 25).max(1) * channels;
    let frames: Vec<_> = deck
        .vocals
        .chunks(step)
        .zip(deck.pcm.chunks(step))
        .map(|(v, x)| Features::read(v, x, rate, channels))
        .collect();
    frames
        .iter()
        .enumerate()
        .map(|(i, f)| f.probability(&frames, i))
        .collect()
}

pub(in crate::crossfade) fn last_line(voice: &[f32]) -> Option<(f32, f32)> {
    let parts = super::super::arrangement::phrases(voice.iter().copied(), 0.04, 0.5);
    let line = parts.iter().rev().find(|line| {
        let start = (line.from * 25.0).round() as usize;
        let end = ((line.to * 25.0).round() as usize).min(voice.len());
        let present = voice[start..end].iter().filter(|&&v| v > 0.5).count();
        line.strength > 0.70 && present >= 15 && present * 2 >= end - start
    })?;
    Some((line.from, line.to))
}

pub(in crate::crossfade) fn room(a: &[f32], b: &[f32]) -> Option<f32> {
    let ending = &a[a.len().saturating_sub(55)..];
    if ending.iter().filter(|&&p| p > 0.5).count() < 15 {
        return None;
    }
    let open = b.windows(5).position(|w| w.iter().filter(|&&p| p > 0.52).count() >= 4);
    Some(open.unwrap_or(b.len()).min(125) as f32 * 0.04)
}

pub(in crate::crossfade) fn conflict(a: &[f32], b: &[f32]) -> Option<f32> {
    let first = b
        .windows(5)
        .take(40)
        .position(|w| w.iter().filter(|&&p| p > 0.52).count() >= 4)?;
    let left = a.get(first.saturating_sub(6)..)?;
    if left.iter().take(22).filter(|&&v| v > 0.5).count() < 5
        || left.iter().filter(|&&v| v > 0.5).count() < 40
    {
        return None;
    }
    Some(first as f32 * 0.04)
}

pub(in crate::crossfade) fn tradeoff(a: &[f32], b: &[f32]) -> f32 {
    let mut time = 0.0;
    let mut run = 0.0;
    let mut peak = 0.0_f32;
    for (&x, &y) in a.iter().zip(b) {
        let pressure = ((x.min(y) - 0.25) / 0.55).clamp(0.0, 1.0);
        time += pressure * 0.04;
        run = (run + 0.04 * (2.0 * pressure - 1.0)).max(0.0);
        peak = peak.max(run);
    }
    let cost = (time - 0.45).max(0.0) + 0.5 * (peak - 0.4).max(0.0);
    1.15 * (1.0 - (-cost / 3.2).exp())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measures_open_space_only_for_an_active_ending() {
        let mut a = vec![0.9; 200];
        let mut b = vec![0.0; 200];
        b[4] = 0.95;
        b[63..].fill(0.8);
        assert!((room(&a, &b).unwrap() - 2.5).abs() < 0.05);
        a[130..].fill(0.1);
        assert!(room(&a, &b).is_none());
        a[151..154].fill(0.95);
        let line = last_line(&a).unwrap();
        assert_eq!(line.0, 0.0);
        assert!((line.1 - 5.2).abs() < 0.01);
        assert!(last_line(&a[130..]).is_none());
    }

    #[test]
    fn leakage_is_not_a_soloist() {
        let mut v = vec![0.0; 1764 * 2];
        for (i, x) in v.iter_mut().enumerate() {
            *x = 0.1 * (i as f32 * 0.03).sin();
        }
        let mix: Vec<_> = v.iter().map(|x| x * 3.0).collect();
        let same = Features::read(&v, &mix, 44100, 2);
        let solo = Features::read(&v, &v, 44100, 2);
        assert!(same.probability(&[same], 0) < 0.5);
        assert!(solo.probability(&[solo], 0) > 0.9);
        let silence = Features::read(&[0.0], &[0.0], 48000, 1);
        assert!(silence.probability(&[silence], 0) < 0.01);
    }
    #[test]
    fn alternate_cues_can_avoid_discarding_an_entire_verse() {
        let a = vec![0.9; 180];
        let b = vec![0.92; 180];
        assert_eq!(tradeoff(&a, &[0.0; 180]), 0.0);
        assert_eq!(tradeoff(&a, &b[..8]), 0.0);
        assert!(tradeoff(&a, &b) > tradeoff(&a, &b[..40]));
        assert!(tradeoff(&a, &b) > 0.8);
    }

    #[test]
    fn a_pickup_needs_two_sustained_voices() {
        let a = vec![0.85; 120];
        let mut b = vec![0.0; 120];
        b[4] = 0.9;
        assert!(conflict(&a, &b).is_none());
        b[11..].fill(0.8);
        assert!(conflict(&a[..30], &b).is_none());
        assert_eq!(conflict(&a, &b), Some(0.04 * 10.0));
    }
}
