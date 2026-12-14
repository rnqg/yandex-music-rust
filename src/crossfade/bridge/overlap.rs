use super::{diction::fit, smooth, Deck};

struct Frame {
    first: usize,
    last: usize,
    matrix: [[f32; 4]; 2],
    power: [f32; 2],
    risk: f32,
}

pub(super) struct Overlap {
    frames: Vec<Frame>,
    stride: usize,
}

fn components(left: Deck<'_>, right: Deck<'_>, i: usize) -> [f32; 4] {
    [
        left.harmonic[i],
        right.harmonic[i],
        left.pcm[i] - left.harmonic[i],
        right.pcm[i] - right.harmonic[i],
    ]
}

impl Overlap {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        tension: &[(f32, f32)],
    ) -> Self {
        let block = (rate as usize / 10).max(1) * channels;
        let stride = ((rate as usize / 8000).max(1) * channels) | 1;
        let mut frames = Vec::new();
        if a.bass.is_some() && b.bass.is_some() {
            for first in (0..a.pcm.len()).step_by(block) {
                let last = (first + block).min(a.pcm.len());
                let mut count = 0.0;
                let mut gram = [[0.0; 4]; 4];
                for i in (first..last).step_by(stride) {
                    let x = components(a, b, i);
                    for j in 0..4 {
                        for k in 0..4 {
                            gram[j][k] += x[j] * x[k];
                        }
                    }
                    count += 1.0;
                }
                let center = (first + last) as f32 / (2 * channels * rate as usize) as f32;
                let risk = tension
                    .iter()
                    .map(|&(t, r)| r * (1.0 - smooth(0.10, 0.38, (center - t).abs())))
                    .fold(0.0, f32::max);
                let power = [gram[0][0], gram[1][1]];
                let matrix = fit(gram, count);
                frames.push(Frame {
                    first,
                    last,
                    matrix,
                    power,
                    risk,
                });
            }
        }
        Self { frames, stride }
    }

    pub(super) fn loss(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32]) -> (f32, f32) {
        let mut peak = 0.0_f32;
        let mut sum = 0.0;
        let mut levels = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            let mut cross = [0.0; 4];
            let mut total = 0.0;
            for i in (frame.first..frame.last).step_by(self.stride) {
                let value = mix[i];
                for (p, x) in cross.iter_mut().zip(components(a, b, i)) {
                    *p += x * value;
                }
                total += value * value + 0.00004;
            }
            let gain = frame.matrix.map(|row| {
                row.iter()
                    .zip(cross)
                    .map(|(x, y)| x * y)
                    .sum::<f32>()
                    .clamp(0.0, 1.5)
            });
            let audible = [0, 1].map(|i| (gain[i] * (frame.power[i] / total).sqrt()).min(1.0));
            let cost = frame.risk * (2.0 * audible[0] * audible[1]).min(1.0);
            peak = peak.max(cost);
            sum += cost;
            levels.push((gain, audible));
        }
        let mut abrupt = 0.0_f32;
        for pair in levels.windows(5) {
            let (before, left) = pair[0];
            let (after, right) = pair[4];
            let swap = (before[0] - after[0]).min(after[1] - before[1]);
            let exposed = left[0].min(right[1]);
            abrupt = abrupt.max(smooth(0.36, 0.93, swap) * smooth(0.24, 0.78, exposed));
        }
        (0.33 * peak + 0.020 * sum, abrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hears_a_fast_chord_swap_and_distinguishes_a_clash_from_a_drum() {
        let n = 64000;
        let tone = |f: f32| {
            (0..n)
                .map(|i| (i as f32 * f).sin() * 0.15)
                .collect::<Vec<_>>()
        };
        let x = tone(0.17);
        let y = tone(0.184);
        let drum = tone(0.041);
        let silent = vec![0.0; n];
        let a = Deck {
            pcm: &x,
            harmonic: &x,
            bass: Some(&silent),
            vocals: &silent,
        };
        let b = Deck {
            pcm: &y,
            harmonic: &y,
            ..a
        };
        let score = Overlap::analyze(a, b, 8000, 1, &[(4.0, 0.9)]);
        let render = |width: f32| {
            (0..n)
                .map(|i| {
                    let t = smooth(-width, width, i as f32 / 8000.0 - 4.0);
                    x[i] * (1.0 - t) + y[i] * t
                })
                .collect::<Vec<_>>()
        };
        let hard = score.loss(a, b, &render(0.06));
        let blend = score.loss(a, b, &render(1.3));
        assert!(hard.1 > 0.8 && blend.1 < 0.01);
        assert!(blend.0 > hard.0 + 0.10);
        assert!(score.loss(a, b, &drum).0 < 0.01);
        assert!(score.loss(a, b, &x).0 < 0.01);
    }
}
