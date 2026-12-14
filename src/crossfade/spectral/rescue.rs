const STEP: usize = 4410 * 2;

fn power(x: &[f32]) -> f32 {
    x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32
}

fn similarity(x: &[f32], y: &[f32], a: f32, b: f32) -> f32 {
    let cross = x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32;
    cross / ((a + 1e-8) * (b + 1e-8)).sqrt()
}

struct Frame {
    voice: f32,
    bed: f32,
    shared: f32,
}

impl Frame {
    fn anchor(&self) -> bool {
        self.voice > 0.00025 && self.voice > 0.35 * self.bed
    }
}

fn around<T>(items: &[T], i: usize, radius: usize) -> &[T] {
    &items[i.saturating_sub(radius)..(i + radius + 1).min(items.len())]
}

pub(super) struct Passage {
    frames: Vec<Frame>,
    suspect: Vec<bool>,
}

impl Passage {
    pub(super) fn find(voice: &[f32], bed: &[f32]) -> Option<Self> {
        let frames: Vec<_> = voice
            .chunks(STEP)
            .zip(bed.chunks(STEP))
            .map(|(x, y)| {
                let voice = power(x);
                let bed = power(y);
                Frame {
                    voice,
                    bed,
                    shared: similarity(x, y, voice, bed),
                }
            })
            .collect();
        let suspect: Vec<_> = (0..frames.len())
            .map(|i| {
                let window = around(&frames, i, 3);
                window
                    .iter()
                    .filter(|x| x.voice < 0.08 * x.bed && x.bed > 0.0004)
                    .count()
                    >= 4
                    && window.iter().map(|x| x.shared).sum::<f32>() > 7.0 / 3.0
                    && around(&frames, i, 20).iter().filter(|x| x.anchor()).count() >= 5
            })
            .collect();
        suspect.contains(&true).then_some(Self { frames, suspect })
    }

    pub(super) fn restore(self, voice: &mut [f32], bed: &mut [f32], guide: &[f32]) {
        let evidence: Vec<_> = self
            .frames
            .iter()
            .zip(voice.chunks(STEP))
            .zip(bed.chunks(STEP))
            .zip(guide.chunks(STEP))
            .map(|(((frame, x), y), z)| {
                let p = power(z);
                let confirmed = frame.anchor()
                    && p > frame.voice * 0.35
                    && similarity(x, z, frame.voice, p) > 0.68;
                let missing = p > 0.00015
                    && p > frame.voice * 2.0
                    && p > frame.bed * 0.20
                    && similarity(y, z, frame.bed, p) > 0.55;
                (confirmed, missing)
            })
            .collect();
        let weights: Vec<_> = (0..evidence.len())
            .map(|i| {
                if evidence[i].1
                    && around(&self.suspect, i, 10).contains(&true)
                    && around(&evidence, i, 3).iter().filter(|x| x.1).count() >= 4
                    && around(&evidence, i, 20).iter().filter(|x| x.0).count() >= 3
                {
                    0.65
                } else {
                    0.0
                }
            })
            .collect();
        let envelope: Vec<f32> = (0..weights.len())
            .map(|i| around(&weights, i, 1).iter().sum::<f32>() / 3.0)
            .collect();
        for first in (0..voice.len()).step_by(2) {
            let pos = first.saturating_sub(STEP / 2);
            let k = pos / STEP;
            let a = envelope[k];
            let b = envelope[(k + 1).min(envelope.len() - 1)];
            if a == 0.0 && b == 0.0 {
                continue;
            }
            let t = (pos % STEP) as f32 / STEP as f32;
            let gain = a + t * (b - a);
            for j in first..first + 2 {
                let part = gain * (guide[j] - voice[j]);
                voice[j] += part;
                bed[j] -= part;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_a_missing_line_only_with_nearby_agreement_and_conserves_both_channels() {
        let n = 21 * STEP + 118;
        let signal: Vec<_> = (0..n)
            .map(|i| {
                let amplitude = if i % 2 == 0 { 0.2 } else { -0.085 };
                amplitude * (0.03 * (i / 2) as f32).sin()
            })
            .collect();
        let run = |start: usize, end: usize, unrelated: bool| {
            let mut voice = signal.clone();
            for x in &mut voice[start..end] {
                *x *= 0.08;
            }
            let mut bed: Vec<_> = signal.iter().zip(&voice).map(|(x, y)| x - y).collect();
            let original = voice.clone();
            let mut guide = signal.clone();
            if unrelated {
                guide[..start].fill(0.0);
                guide[end..].fill(0.0);
            }
            Passage::find(&voice, &bed)
                .unwrap()
                .restore(&mut voice, &mut bed, &guide);
            if unrelated {
                assert_eq!(voice, original);
            } else {
                assert!(power(&voice[start..end]) > 25.0 * power(&original[start..end]));
            }
            for i in 0..n {
                assert!((voice[i] + bed[i] - signal[i]).abs() < 1e-6);
            }
        };
        run(0, 9 * STEP, false);
        run(6 * STEP, 14 * STEP, true);
        run(10 * STEP, n, false);
        assert!(Passage::find(&vec![0.0; n], &signal).is_none());
        assert!(Passage::find(&signal, &signal).is_none());
    }
}
