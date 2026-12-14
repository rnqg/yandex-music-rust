use super::models;
use symphonia::core::dsp::{complex::Complex, fft::Fft};

#[derive(Default)]
pub(super) struct Beats {
    pub marks: Vec<(f32, bool)>,
}

pub(super) struct Local {
    pub phase: f32,
    pub period: f32,
    pub bar: Option<(usize, f32)>,
    pub confidence: f32,
    pub drift: f32,
}

fn consensus(hits: &[(f32, bool)], seed: f32) -> (f32, f32) {
    let first = hits[0].0;
    let last = hits[hits.len() - 1].0;
    let mut periods = vec![seed];
    for span in [2, 4, 8, 16] {
        let mut estimates = Vec::new();
        for pair in hits.windows(span + 1) {
            let dt = pair[span].0 - pair[0].0;
            let n = (dt / seed).round();
            if n > 0.0 && (dt / n - seed).abs() < 0.085 * seed {
                estimates.push(dt / n);
            }
        }
        let mid = estimates.len() / 2;
        if mid > 0 {
            periods.push(*estimates.select_nth_unstable_by(mid, f32::total_cmp).1);
        }
    }
    let mut best = (0.0, seed, first);
    for p in periods {
        let mut histogram = [0.0_f32; 32];
        for &(t, _) in hits {
            let i = (((t - first) / p).fract() * 32.0).round() as usize % 32;
            for (shift, w) in [(0, 1.0), (1, 0.8), (2, 0.5), (3, 0.2)] {
                histogram[(i + shift) % 32] += w;
                if shift > 0 {
                    histogram[(i + 32 - shift) % 32] += w;
                }
            }
        }
        let mode = (0..32)
            .max_by(|&a, &b| histogram[a].total_cmp(&histogram[b]))
            .unwrap_or(0);
        let offset = if mode > 15 {
            mode as f32 - 32.0
        } else {
            mode as f32
        };
        let anchor = first + p * offset / 32.0;
        let score = hits
            .iter()
            .map(|&(t, _)| {
                let x = (t - anchor) / p;
                let distance = (x - x.round()) * p;
                1.0 / (1.0 + (distance / 0.04).powi(2))
            })
            .sum::<f32>()
            / (1.0 + (last - first) / p);
        if score > best.0 {
            best = (score, p, anchor);
        }
    }
    (best.1, best.2)
}

impl Beats {
    pub fn analyse(audio: &[f32]) -> Result<Self, String> {
        let bank = models::mel()?;
        let n = (audio.len() / 441 + 1).min(1500);
        if n < 12 {
            return Ok(Self::default());
        }
        let mut spect = vec![0.0; 1500 * 128];
        let fft = Fft::new(1024);
        let win: Vec<_> = (0..1024)
            .map(|k| (0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / 1024.0).cos()) / 32.0)
            .collect();
        let mut frame = vec![Complex::default(); 1024];
        for i in 0..n {
            for (k, x) in frame.iter_mut().enumerate() {
                let j = (i * 441 + k).abs_diff(512);
                let idx = if j >= audio.len() {
                    2 * (audio.len() - 1) - j
                } else {
                    j
                };
                *x = Complex::new(audio[idx] * win[k], 0.0);
            }
            fft.fft_inplace(&mut frame);
            let dst = &mut spect[i * 128..(i + 1) * 128];
            for (z, filters) in frame.iter().zip(bank) {
                let mag = z.re.hypot(z.im);
                for &(m, w) in filters {
                    dst[m] += mag * w;
                }
            }
            for v in dst {
                *v = (*v * 1000.0).ln_1p();
            }
        }
        let (beat, bar) = models::beats(spect)?;
        Ok(Self::decode(&beat[..n], &bar[..n]))
    }

    fn decode(beat: &[f32], bar: &[f32]) -> Self {
        let peaks = |x: &[f32]| {
            let mut out = Vec::new();
            for (i, &v) in x.iter().enumerate() {
                if v <= 0.0
                    || x[i.saturating_sub(3)..(i + 4).min(x.len())]
                        .iter()
                        .any(|&p| p > v)
                {
                    continue;
                }
                let mut at = i as f32;
                if i > 0 && i + 1 < x.len() {
                    let a = x[i - 1];
                    let b = x[i + 1];
                    at += (0.5 * (b - a) / (2.0 * v - a - b).max(0.001)).clamp(-0.5, 0.5);
                }
                if out.last().is_none_or(|&prev| at - prev > 1.0) {
                    out.push(at);
                }
            }
            out
        };
        let mut marks: Vec<_> = peaks(beat).into_iter().map(|t| (t / 50.0, false)).collect();
        for p in peaks(bar) {
            let t = p / 50.0;
            if let Some((at, strong)) = marks
                .iter_mut()
                .min_by(|a, b| (t - a.0).abs().total_cmp(&(t - b.0).abs()))
            {
                if (*at - t).abs() < 0.12 {
                    *strong = true;
                }
            }
        }
        Self { marks }
    }

    pub fn local(&self, from: f32, until: f32, origin: f32) -> Option<Local> {
        let start = self.marks.partition_point(|&(t, _)| t + origin < from);
        let end = self.marks.partition_point(|&(t, _)| t + origin <= until);
        let hits = self.marks.get(start..end)?;
        if hits.len() < 6 {
            return None;
        }
        let mut intervals: Vec<_> = hits.windows(2).map(|p| p[1].0 - p[0].0).collect();
        let count = intervals.len();
        let seed = *intervals
            .select_nth_unstable_by(count / 2, f32::total_cmp)
            .1;
        if !(0.25..0.98).contains(&seed) {
            return None;
        }
        let (period, anchor) = consensus(hits, seed);
        let mut marks: Vec<(f32, f32, bool)> = Vec::new();
        for &(t, bar) in hits {
            let x = ((t - anchor) / period).round();
            let error = (t - anchor - x * period).abs();
            if let Some(prev) = marks.last_mut().filter(|p| p.0 == x) {
                if error < (prev.1 - origin - anchor - x * period).abs() {
                    *prev = (x, t + origin, bar);
                }
            } else {
                marks.push((x, t + origin, bar));
            }
        }
        let mut slope = period;
        let mut intercept = anchor + origin;
        for _ in 0..3 {
            let mut sx = 0.0;
            let mut sy = 0.0;
            let mut xx = 0.0;
            let mut xy = 0.0;
            let mut sw = 0.0;
            for &(x, y, _) in &marks {
                let residual = (y - intercept - slope * x).abs();
                let w = 1.0 / (1.0 + (residual / 0.05).powi(2));
                sx += w * x;
                sy += w * y;
                xx += w * x * x;
                xy += w * x * y;
                sw += w;
            }
            let variance = xx * sw - sx * sx;
            if variance < 0.001 {
                return None;
            }
            slope = (xy * sw - sx * sy) / variance;
            intercept = (sy - slope * sx) / sw;
        }
        if !(0.25..0.98).contains(&slope) {
            return None;
        }
        let errors: Vec<_> = marks
            .iter()
            .map(|&(x, y, _)| (y - intercept - x * slope).abs())
            .collect();
        let good = errors.iter().filter(|&&e| e < 0.065).count();
        let confidence = (good as f32 * slope / (until - from)).min(1.0);
        if confidence < 0.46 {
            return None;
        }
        let bars: Vec<_> = marks
            .iter()
            .zip(&errors)
            .filter(|(p, e)| p.2 && **e < 0.095)
            .map(|(p, _)| p.0 as usize)
            .collect();
        let bar = [4, 3, 5, 6, 7]
            .into_iter()
            .filter_map(|m| {
                let direct = bars.windows(2).filter(|p| p[1] - p[0] == m).count();
                let missing = bars.windows(2).filter(|p| p[1] - p[0] == 2 * m).count();
                let offset =
                    (0..m).max_by_key(|s| bars.iter().filter(|&&b| b % m == *s).count())?;
                let aligned = bars.iter().filter(|&&b| b % m == offset).count();
                if direct == 0
                    || aligned * 2 <= bars.len()
                    || (direct + missing) * 2 < bars.len() - 1
                {
                    return None;
                }
                Some((
                    direct * 3 + missing + aligned,
                    m,
                    intercept + offset as f32 * slope,
                ))
            })
            .max_by_key(|v| v.0)
            .map(|(_, m, t)| (m, t));
        let drift = errors.iter().map(|e| e.min(0.12).powi(2)).sum::<f32>() / errors.len() as f32;
        Some(Local {
            phase: intercept,
            period: slope,
            bar,
            confidence,
            drift: drift.sqrt(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_a_false_pickup_and_tracks_the_bar_across_missing_downbeats() {
        let mut marks = vec![(0.0, false)];
        for i in 0..55 {
            let t = 0.15 + 0.313 * i as f32;
            marks.push((
                (t * 50.0).round() / 50.0,
                i % 4 == 0 && ![8, 20, 36, 48].contains(&i),
            ));
        }
        let local = Beats { marks }.local(0.0, 17.2, 0.0).unwrap();
        assert!((local.period - 0.313).abs() < 0.001);
        let (meter, down) = local.bar.unwrap();
        assert_eq!(meter, 4);
        let phase = (down - 0.15) / (4.0 * 0.313);
        assert!((phase - phase.round()).abs() < 0.01);
    }

    #[test]
    fn aligns_triplets_while_tolerating_a_missing_pulse() {
        let beats = Beats {
            marks: (0..40)
                .filter(|&i| i != 13)
                .map(|i| (i as f32 * 0.36 + 0.12, i % 3 == 0))
                .collect(),
        };
        let grid = beats.local(7.0, 20.0, 6.0).unwrap();
        assert_eq!(grid.bar.unwrap().0, 3);
        assert!((grid.period - 0.36).abs() < 0.001);
        assert!((grid.phase - 7.20).abs() < 0.001);
        assert!(beats.local(19.0, 21.0, 6.0).is_none());
    }
}
