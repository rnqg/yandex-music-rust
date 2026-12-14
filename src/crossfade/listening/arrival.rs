use super::{mean, profile, Frame, Reference};

#[derive(Clone, Copy)]
struct Accent {
    at: usize,
    direction: f32,
    contrast: f32,
    importance: f32,
}

impl Accent {
    fn contrast_at(self, frames: &[Frame]) -> f32 {
        let before = mean(&frames[self.at - 10..self.at]).level();
        let after = mean(&frames[self.at..self.at + 10]).level();
        (after - before) * self.direction
    }

    fn cost(self, frames: &[Frame]) -> f32 {
        let step = self.contrast_at(frames);
        let excessive = (step - 3.0).max(0.0);
        let flattened = (0.72 * self.contrast - step).max(0.0);
        self.importance
            * (0.009 * excessive * excessive / (1.0 + 0.10 * excessive)
                + 0.10 * flattened * flattened)
    }

    fn detect(frames: &[Frame], end: usize) -> Option<Self> {
        let first = end.saturating_sub(7).max(19);
        let stop = (end + 41).min(frames.len().saturating_sub(19));
        (first..stop)
            .filter_map(|at| {
                let before = mean(&frames[at - 10..at]).level();
                let after = mean(&frames[at..at + 10]).level();
                let direction = (after - before).signum();
                let contrast = (after - before).abs();
                let level = before.max(after);
                let attack = (mean(&frames[at..at + 3]).level()
                    - mean(&frames[at - 3..at]).level())
                    * direction;
                if contrast < 4.0 || level < -37.0 || attack < 0.35 * contrast {
                    return None;
                }
                let (high, low) = if direction > 0.0 {
                    (&frames[at..at + 18], &frames[at - 10..at])
                } else {
                    (&frames[at - 18..at], &frames[at..at + 10])
                };
                let band = |x: &Frame| x.power[1] + x.power[2] + x.power[3] + x.power[4];
                let full = mean(high);
                let sustain = high.iter().filter(|x| x.level() > level - 6.0).count() as f32
                    / high.len() as f32;
                let body = band(&full);
                let audible = (body / (full.power[0] + body + 1e-6)).sqrt();
                let silence = low.iter().filter(|x| x.level() < -60.0).count();
                if silence >= 4 || sustain < 0.44 || mean(high).level() < level - 3.0 {
                    return None;
                }
                let importance = sustain * audible * ((level + 37.0) / 13.0).clamp(0.0, 1.0);
                Some(Self {
                    at,
                    direction,
                    contrast,
                    importance,
                })
            })
            .max_by(|a, b| a.cost(frames).total_cmp(&b.cost(frames)))
            .filter(|a| a.cost(frames) > 0.015)
    }

    fn apply(self, pcm: &mut [f32], rate: u32, channels: usize, depth: f32) {
        let frame = (rate as usize / 20).max(1);
        let center = self.at * frame;
        let edge = |x: f32| {
            let w = x.clamp(0.0, 1.0);
            w * w * (3.0 - 2.0 * w)
        };
        let length = pcm.len() / channels;
        let limit = if self.direction > 0.0 {
            length - center
        } else {
            center
        };
        let release = (limit as f32 / rate as f32 - 0.32).min(1.75);
        if release < 0.65 {
            return;
        }
        let start = center.saturating_sub(2 * rate as usize);
        let stop = (center + 2 * rate as usize).min(length);
        for (i, pair) in pcm[start * channels..stop * channels]
            .chunks_exact_mut(channels)
            .enumerate()
        {
            let t = (i as f32 + start as f32 - center as f32) * self.direction / rate as f32;
            if !(-0.19..release).contains(&t) {
                continue;
            }
            let shape = edge((t + 0.19) / 0.15) * edge((release - t) / (release - 0.38));
            let gain = 10.0_f32.powf(-depth * shape / 20.0);
            for x in pair {
                *x *= gain;
            }
        }
    }
}

impl Reference<'_> {
    pub(in crate::crossfade) fn settle(&self, pcm: &mut [f32]) -> f32 {
        if self.b.len() < self.a.len() + 52 || self.a.len() < 40 {
            return 0.0;
        }
        let Some(accent) = Accent::detect(&self.b, self.a.len()) else {
            return 0.0;
        };
        let original = profile(pcm, self.rate, self.channels);
        if original.len() != self.b.len() {
            return 0.0;
        }
        let initial = accent.contrast_at(&original);
        let room = (initial - (0.72 * accent.contrast).max(3.0)).clamp(0.0, 3.2);
        let current = accent.cost(&original);
        if room < 0.4 {
            return current;
        }
        let baseline = self.landing(&original);
        let mut best = current;
        let mut chosen = None;
        for fraction in [0.55, 1.0] {
            let depth = room * fraction;
            let mut wet = pcm.to_vec();
            accent.apply(&mut wet, self.rate, self.channels, depth);
            let rendered = profile(&wet, self.rate, self.channels);
            let movement = self.landing(&rendered) - baseline;
            let penalty = accent.cost(&rendered) + movement + 0.003 * depth.powi(2);
            if penalty + 0.001 < best {
                best = penalty;
                chosen = Some(wet);
            }
        }
        if let Some(result) = chosen {
            #[cfg(test)]
            println!(
                "arrival {:.2} contrast {initial:.2} cost {current:.3} -> {best:.3}",
                accent.at as f32 / 20.0
            );
            pcm.copy_from_slice(&result);
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn passage(at: f32, stop: f32, low: f32, high: f32) -> Vec<f32> {
        (0..80000)
            .flat_map(|i| {
                let t = i as f32 / 8000.0;
                let gain = if t >= at && t < stop { high } else { low };
                let v = gain * ((i as f32 * 0.37).sin() + 0.13 * (i as f32 * 1.83).sin());
                [v, -v]
            })
            .collect()
    }

    fn settle(native: &[f32]) -> Vec<f32> {
        let start = &native[..96000];
        let reference = Reference::new(start, start, 8000, 2).with_tail(start, &native[96000..]);
        let mut x = native.to_vec();
        reference.settle(&mut x);
        x
    }

    #[test]
    fn sustained_piano_after_a_decay_keeps_its_attack_and_does_not_hit_a_flat_score() {
        let y = passage(7.75, 10.0, 0.012, 0.24);
        let x = settle(&y);
        let after = 124000;
        let ratio = x[after] / y[after];
        assert!((0.68..0.98).contains(&ratio));
        for j in after - 32..after + 128 {
            assert!((x[j] - y[j] * ratio).abs() < 0.00001);
        }
        assert_eq!(&x[..118000], &y[..118000]);
        assert_eq!(&x[156000..], &y[156000..]);
    }

    #[test]
    fn keeps_an_isolated_note_a_written_stop_and_flat_music_dry() {
        for y in [
            passage(6.7, 6.85, 0.06, 0.32),
            passage(6.7, 10.0, 0.0, 0.3),
            passage(6.7, 10.0, 0.14, 0.16),
        ] {
            assert!(settle(&y) == y);
        }
    }

    #[test]
    fn rides_the_whole_phrase_without_clamping_the_attack_or_lifting_noise() {
        for (low, high) in [(0.035, 0.22), (0.22, 0.035)] {
            let y = passage(6.7, 10.0, low, high);
            let x = settle(&y);
            let focus = if high > low { 6.8 } else { 6.5 };
            let pos = (focus * 8000.0) as usize * 2;
            let ratio = x[pos] / y[pos];
            assert!((0.68..0.98).contains(&ratio), "{ratio}");
            let hit = 107200;
            for k in (hit - 48..hit + 48).step_by(2) {
                assert!((x[k] - y[k] * ratio).abs() < 0.00001);
                assert_eq!(x[k], -x[k + 1]);
            }
            assert!(x.iter().zip(&y).all(|(v, s)| v.abs() <= s.abs()));
            assert_eq!(&x[..64000], &y[..64000]);
            assert_eq!(&x[154000..], &y[154000..]);
        }
    }
}
