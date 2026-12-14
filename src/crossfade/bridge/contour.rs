use super::smooth;

#[derive(Clone, Copy)]
struct Frame {
    level: f32,
    confidence: f32,
}

fn observe(reference: &[f32], mix: &[f32]) -> Frame {
    let mut xx = 0.0;
    let mut yy = 0.0;
    let mut xy = 0.0;
    for (&x, &y) in reference.iter().zip(mix) {
        xx += x * x;
        yy += y * y;
        xy += x * y;
    }
    let n = reference.len() as f32;
    let similarity = xy / ((xx + n * 1e-8) * (yy + n * 1e-8)).sqrt();
    let level = xx / n;
    let confidence = smooth(0.82, 0.97, similarity)
        * smooth(0.000002, 0.000025, level)
        * smooth(0.000002, 0.000025, yy / n);
    Frame { level, confidence }
}

pub(super) fn preserve(reference: &[f32], mix: &[f32], step: usize, gain: &mut [f32]) {
    let frames: Vec<_> = reference
        .chunks_exact(step)
        .zip(mix.chunks_exact(step))
        .map(|(x, y)| observe(x, y))
        .collect();
    let n = frames.len();
    if n < 36 {
        return;
    }
    let original = gain.to_vec();
    for i in 8..n - 8 {
        let start = i.saturating_sub(15);
        let end = (i + 16).min(n);
        let mut weight = 0.0;
        let mut target = 0.0;
        let mut level = 0.0;
        let mut coherence = 0.0;
        let mut total = 0.0;
        let mut crest = 0.0_f32;
        for j in start..end {
            let taper = (16 - i.abs_diff(j)) as f32;
            let f = frames[j];
            let w = taper * f.confidence;
            weight += w;
            target += w * original[j];
            level += w * f.level;
            total += taper;
            crest = crest.max(f.level);
            if i.abs_diff(j) < 4 {
                coherence += f.confidence;
            }
        }
        let reliability = smooth(0.55, 0.87, weight / total) * smooth(0.50, 0.92, coherence / 7.0);
        if reliability <= 0.0 {
            continue;
        }
        let power = level / weight;
        let quiet = 1.0 - smooth(0.0025, 0.009, power);
        let shape = smooth(1.6, 3.8, crest / (power + 0.000001));
        let margin = smooth(8.0, 18.0, i.min(n - i) as f32);
        let correction = (target / weight - original[i]).clamp(-3.0, 3.0);
        gain[i] += correction * quiet * shape * reliability * margin;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn leaves_the_stereo_image_and_the_decay_of_unmasked_notes_intact() {
        let rate = 8000;
        let step = rate / 20 * 2;
        let piano: Vec<_> = (0..rate * 8)
            .flat_map(|i| {
                let t = (i % rate) as f32 / rate as f32;
                let value = 0.12 * (-3.0 * t).exp() * (t * 440.0 * std::f32::consts::TAU).sin();
                [value, -value]
            })
            .collect();
        let other: Vec<_> = (0..rate * 8)
            .flat_map(|i| {
                let value = 0.14 * (i as f32 * 0.051).sin();
                [value, value]
            })
            .collect();
        let mut blind = piano.clone();
        let mut guided = piano.clone();
        let mut unrelated = piano.clone();
        super::super::smooth_entry(&mut blind, &[], rate as u32, 2, 7.0);
        super::super::smooth_entry(&mut guided, &piano, rate as u32, 2, 7.0);
        super::super::smooth_entry(&mut unrelated, &other, rate as u32, 2, 7.0);
        assert_eq!(blind, unrelated);
        let motion = |y: &[f32]| {
            let ratios: Vec<_> = y
                .chunks_exact(step)
                .zip(piano.chunks_exact(step))
                .skip(40)
                .take(60)
                .map(|(v, x)| {
                    let power = |p: &[f32]| p.iter().map(|s| s * s).sum::<f32>();
                    10.0 * (power(v) / power(x)).log10()
                })
                .collect();
            ratios.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                - ratios.iter().copied().fold(f32::INFINITY, f32::min)
        };
        assert!(motion(&blind) > 3.0);
        assert!(
            motion(&guided) < 0.6 * motion(&blind),
            "{} {}",
            motion(&guided),
            motion(&blind)
        );
        assert!(guided.as_chunks::<2>().0.iter().all(|p| p[0] == -p[1]));
        assert_eq!(guided[..step * 5], blind[..step * 5]);
        assert_eq!(
            guided[guided.len() - step * 5..],
            blind[blind.len() - step * 5..]
        );
    }
}
