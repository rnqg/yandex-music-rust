use super::super::{analysis::Edge, Plan};
use super::Tempo;

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Drift([f32; 3]);

impl Drift {
    pub fn at(self, phase: f32) -> f32 {
        let p = phase.clamp(0.0, 1.0) * 4.0;
        let i = (p as usize).min(3);
        let x = p - i as f32;
        let w = x * x * (3.0 - 2.0 * x);
        let y = [0.0, self.0[0], self.0[1], self.0[2], 0.0];
        y[i] + (y[i + 1] - y[i]) * w
    }
    pub fn bound(self) -> f32 {
        self.0.iter().map(|x| x.abs()).fold(0.0, f32::max)
    }
}

fn fit(points: &[(f32, f32)], duration: f32) -> Option<Drift> {
    if points.len() < 7 || points.last()?.0 - points.first()?.0 < 0.55 {
        return None;
    }
    let mut correction = Drift::default();
    let limit = (duration * 0.0038).min(0.055);
    for _ in 0..4 {
        for j in 0..3 {
            let mut basis = Drift::default();
            basis.0[j] = 1.0;
            let mut sum = 0.0;
            let mut w = 0.45;
            let mut n = 0;
            for &(t, delta) in points {
                let b = basis.at(t);
                if b <= 0.0 {
                    continue;
                }
                let residual = delta - correction.at(t);
                let weight = 1.0 / (1.0 + (residual / 0.038).powi(2));
                sum += weight * b * (residual + b * correction.0[j]);
                w += weight * b * b;
                n += 1;
            }
            if n >= 3 {
                correction.0[j] = (sum / w).clamp(-limit, limit);
            }
        }
    }
    let step = correction
        .0
        .windows(2)
        .map(|p| (p[1] - p[0]).abs())
        .fold(limit, f32::max);
    for v in &mut correction.0 {
        *v *= limit / step;
    }
    let mut gain = 0.0;
    let mut useful = 0;
    for &(t, d) in points {
        let delta = d.abs() - (d - correction.at(t)).abs();
        gain += delta.min(0.028);
        useful += usize::from(delta > 0.003);
    }
    (useful * 2 >= points.len() && gain > points.len() as f32 * 0.004).then_some(correction)
}

fn align(plan: &mut Plan, a: impl Iterator<Item = f32>, b: &[f32]) {
    let duration = plan.end - plan.start;
    if duration < 5.0 || plan.tempo_mismatch {
        return;
    }
    let Some((pa, pb)) = plan.beat.zip(plan.incoming_beat) else {
        return;
    };
    let native = Tempo {
        ratio: 1.0,
        end_ratio: 1.0,
        release: duration,
        ramp_offset: Some(0.0),
        hold: 0.0,
        drift: Drift::default(),
    };
    let mut left = plan.outgoing_tempo.unwrap_or(native);
    let mut right = plan.tempo.unwrap_or(native);
    let ratio = right.ratio;
    if (pb / pa - ratio).abs() > 0.025 {
        return;
    }
    let mut points = Vec::new();
    let mut from = 0;
    for time in a {
        let x = time - plan.start;
        if x < 0.0 {
            continue;
        }
        let t = left.output_time(x);
        if t >= duration {
            break;
        }
        let target = plan.cue + right.media_time(t);
        let span = (0.2 * pb).min(0.095);
        while from < b.len() && b[from] < target - span {
            from += 1;
        }
        if from == b.len() {
            break;
        }
        let mut i = from;
        if i + 1 < b.len() && (b[i + 1] - target).abs() < (b[i] - target).abs() {
            i += 1;
        }
        if (b[i] - target).abs() > span {
            continue;
        }
        points.push((t / duration, b[i] - target));
        from = i + 1;
    }
    let Some(d) = fit(&points, duration) else {
        return;
    };
    left.drift = Drift(d.0.map(|x| -0.5 * x / ratio));
    right.drift = Drift(d.0.map(|x| 0.5 * x));
    plan.tempo = Some(right);
    plan.outgoing_tempo = Some(left);
}

pub(crate) fn refine(plan: &mut Plan, out: &Edge, entering: &Edge) {
    if let (Some((a, xa)), Some((b, xb))) = (&out.beats, &entering.beats) {
        let hits: Vec<_> = b.marks.iter().map(|&(t, _)| t + xb).collect();
        align(plan, a.marks.iter().map(|&(t, _)| t + xa), &hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Plan {
        let mut p = Plan::basic(12, 48.0, 48.0);
        p.start = 30.0;
        p.end = 42.0;
        p.beat = Some(0.5);
        p.incoming_beat = Some(0.5);
        p
    }
    #[test]
    fn corrects_sustained_drift_and_keeps_absolute_timing() {
        let mut p = plan();
        let hits: Vec<_> = (0..24).map(|i| i as f32 * 0.5).collect();
        let moving: Vec<_> = hits
            .iter()
            .map(|&t| t + 0.039 * (t * std::f32::consts::PI / 12.0).sin())
            .collect();
        align(&mut p, hits.iter().map(|t| t + 30.0), &moving);
        let a = p.outgoing_tempo.unwrap();
        let b = p.tempo.unwrap();
        for curve in [a, b] {
            assert!((curve.media_time(12.0) - 12.0).abs() < 0.00001);
            for k in 0..1200 {
                let t = k as f32 * 0.01;
                assert!(
                    ((curve.media_time(t + 0.01) - curve.media_time(t)) * 100.0 - 1.0).abs()
                        < 0.014
                );
                assert!((curve.media_time(curve.output_time(t)) - t).abs() < 0.00001);
                let seek = curve.after(t).unwrap();
                assert!(
                    (seek.media_time(0.5) + curve.media_time(t) - curve.media_time(t + 0.5)).abs()
                        < 0.00001
                );
            }
        }
        let max = hits
            .iter()
            .zip(moving)
            .map(|(&x, y)| (a.output_time(x) - b.output_time(y)).abs())
            .fold(0.0, f32::max);
        assert!(max < 0.012, "{max}");
    }
    #[test]
    fn ignores_jitter_isolated_missed_hits_and_half_tempo() {
        let hits: Vec<_> = (0..24).map(|i| i as f32 * 0.5).collect();
        for mode in 0..3 {
            let mut p = plan();
            let mut b = hits.clone();
            if mode == 0 {
                b.remove(9);
                b[3] += 0.070;
            }
            if mode == 1 {
                for (i, t) in b.iter_mut().enumerate() {
                    *t += if i % 2 == 0 { 0.02 } else { -0.02 };
                }
            }
            if mode == 2 {
                p.incoming_beat = Some(0.25);
                for t in &mut b {
                    *t += 0.038;
                }
            }
            align(&mut p, hits.iter().map(|t| t + 30.0), &b);
            assert!(p.tempo.is_none() && p.outgoing_tempo.is_none());
        }
    }
}
