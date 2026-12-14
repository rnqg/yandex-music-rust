use super::super::arrangement::Deck;

fn levels(pcm: &[f32], block: usize) -> Vec<f32> {
    pcm.chunks(block)
        .map(|p| p.iter().map(|x| x * x).sum::<f32>() / p.len() as f32)
        .collect()
}

fn average(values: &[f32]) -> f32 {
    values.iter().sum::<f32>() / values.len().max(1) as f32
}

fn holes(power: &[f32]) -> Vec<f32> {
    let mut missing = vec![0.0_f32; power.len()];
    for width in [6, 12, 22, 32] {
        let span = width + 20;
        for (i, p) in power.windows(span).enumerate() {
            let outer = average(&p[..10]).min(average(&p[span - 10..]));
            let inner = average(&p[10..span - 10]);
            let need = (0.56 * outer - inner).max(0.0);
            if outer < 0.00010 || need <= 0.0 {
                continue;
            }
            for (j, m) in missing[i + 10..i + 10 + width].iter_mut().enumerate() {
                let edge = (j + 1).min(width - j) as f32;
                *m = m.max(need * (edge / 4.0).min(1.0));
            }
        }
    }
    missing
}

pub(super) fn restore(
    mix: &mut [f32],
    a: Deck<'_>,
    b: Deck<'_>,
    rate: u32,
    channels: usize,
    length: f32,
    tension: &[(f32, f32)],
) -> bool {
    let step = (rate as usize / 20).max(1) * channels;
    let missing = holes(&levels(mix, step));
    if missing.iter().all(|&x| x == 0.0) {
        return false;
    }
    let mut candidates = Vec::new();
    for track in [a.harmonic, b.harmonic] {
        let bed = levels(track, step);
        let mut gain = vec![0.0_f32; bed.len()];
        let mut benefit = 0.0;
        for (i, (x, y)) in mix.chunks(step).zip(track.chunks(step)).enumerate() {
            let at = i as f32 / 20.0;
            let position = at / length;
            if missing[i] <= 0.0 || !(0.16..0.84).contains(&position) || bed[i] < 0.0001 {
                continue;
            }
            let cross = x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32;
            let present = cross / bed[i];
            if !(-0.15..0.75).contains(&present) {
                continue;
            }
            let tension = tension
                .iter()
                .filter(|(t, _)| (at - t).abs() < 0.38)
                .map(|x| x.1)
                .fold(0.0, f32::max);
            let want = (present.powi(2) + missing[i] / bed[i]).sqrt() - present;
            let room = (0.8 - present).min(0.66) * (1.0 - 0.8 * tension);
            gain[i] = want.min(room);
            benefit += (gain[i] * gain[i] * bed[i] + 2.0 * gain[i] * cross).max(0.0);
        }
        candidates.push((benefit, gain, track));
    }
    let Some((benefit, mut gain, track)) =
        candidates.into_iter().max_by(|a, b| a.0.total_cmp(&b.0))
    else {
        return false;
    };
    if benefit < 0.00022 {
        return false;
    }
    for _ in 0..3 {
        let original = gain.clone();
        for (i, value) in gain.iter_mut().enumerate() {
            *value = average(&original[i.saturating_sub(3)..(i + 4).min(original.len())]);
        }
    }
    for (i, (m, s)) in mix.chunks_mut(step).zip(track.chunks(step)).enumerate() {
        let start = gain[i];
        let end = gain.get(i + 1).copied().unwrap_or(0.0);
        for (j, (x, y)) in m.iter_mut().zip(s).enumerate() {
            let at = (i * step + j) / channels;
            let t = at as f32 / rate as f32;
            let window = super::smooth(0.0, 0.65, t) * super::smooth(0.0, 0.65, length - t);
            let g = start + (end - start) * ((j / channels) * channels) as f32 / step as f32;
            *x += y * g * window;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sustain_requires_a_real_gap_and_an_unheard_instrument() {
        let tone: Vec<_> = (0..64000)
            .map(|i| (i as f32 * 0.323).sin() * 0.16)
            .collect();
        let zero = vec![0.0; tone.len()];
        let empty = Deck {
            pcm: &zero,
            harmonic: &zero,
            vocals: &zero,
            bass: Some(&zero),
        };
        let next = Deck {
            pcm: &tone,
            harmonic: &tone,
            ..empty
        };
        let mut gap = tone.clone();
        assert!(!restore(&mut gap, empty, next, 8000, 1, 7.8, &[]));
        gap[27000..35000].fill(0.0);
        assert!(!restore(&mut gap, empty, empty, 8000, 1, 7.8, &[]));
        assert!(restore(&mut gap, empty, next, 8000, 1, 7.8, &[]));
        assert!(gap[30000..32000].iter().any(|v| v.abs() > 0.05));
        assert_eq!(&gap[62000..], &tone[62000..]);
    }
}
