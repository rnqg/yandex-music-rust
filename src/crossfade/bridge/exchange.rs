use super::{smooth, Bridge, Deck};
use crate::crossfade::advanced::Style;
use crate::crossfade::arrangement::Arrangement;

#[derive(Clone, Copy, Debug)]
pub(in crate::crossfade) enum Exchange {
    Underlay { down: f32, release: f32 },
    Response { down: f32, release: f32 },
    Sweep { down: f32 },
    Pickup { down: f32 },
}

#[derive(Default, Clone, Copy)]
struct Energy {
    voice: f32,
    beat: f32,
    body: f32,
}

impl Energy {
    fn read(d: Deck<'_>, step: usize) -> Vec<Self> {
        let Some(bass) = d.bass else {
            return Vec::new();
        };
        d.pcm
            .chunks_exact(step)
            .enumerate()
            .map(|(i, pcm)| {
                let mut s = Self::default();
                for j in (0..step).step_by(5) {
                    let k = i * step + j;
                    let drum = pcm[j] - d.harmonic[k] - d.vocals[k] - bass[k];
                    s.beat += drum * drum + 0.38 * bass[k] * bass[k];
                    s.body += pcm[j] * pcm[j];
                    s.voice += d.vocals[k] * d.vocals[k];
                }
                let n = step.div_ceil(5) as f32;
                Self {
                    voice: (s.voice / n).sqrt(),
                    beat: (s.beat / n).sqrt(),
                    body: (s.body / n).sqrt(),
                }
            })
            .collect()
    }
    fn singing(self) -> f32 {
        smooth(0.10, 0.48, self.voice / (0.024 + self.body))
    }
    fn pulse(self) -> f32 {
        smooth(0.018, 0.095, self.beat) * smooth(0.12, 0.55, self.beat / (0.012 + self.body))
    }
}

impl Exchange {
    fn response(left: &[Energy], right: &[Energy], i: usize, beat: usize) -> Option<usize> {
        if beat < 8 || i + 6 * beat > right.len().min(left.len()) {
            return None;
        }
        let region = &right[i..i + 6 * beat];
        let reference = region.iter().map(|x| x.voice).fold(0.0, f32::max);
        if reference < 0.035
            || right[..i]
                .iter()
                .filter(|x| x.voice > reference * 0.4)
                .count()
                > beat / 2
        {
            return None;
        }
        let v: Vec<_> = region.iter().map(|x| x.voice / reference).collect();
        let activity = (0..6)
            .map(|k| {
                v[k * beat..(k + 1) * beat]
                    .iter()
                    .filter(|&&a| a > 0.25)
                    .count()
            })
            .collect::<Vec<_>>();
        if activity
            .iter()
            .filter(|&&count| count >= beat / 10 && count < beat * 3 / 4)
            .count()
            < 5
        {
            return None;
        }
        let coherence = (0..5)
            .map(|k| {
                let x = &v[k * beat..(k + 1) * beat];
                let y = &v[(k + 1) * beat..(k + 2) * beat];
                (-2isize..=2)
                    .map(|shift| {
                        let mut xy = 0.0;
                        let mut xx = 0.0;
                        let mut yy = 0.0;
                        for (j, &a) in x.iter().enumerate() {
                            let b = y[(j as isize + shift).rem_euclid(beat as isize) as usize];
                            xy += a * b;
                            xx += a * a;
                            yy += b * b;
                        }
                        xy / (xx * yy + 0.001).sqrt()
                    })
                    .fold(0.0, f32::max)
            })
            .sum::<f32>()
            / 5.0;
        if coherence < 0.76 {
            return None;
        }
        let before = &left[i..i + 3 * beat];
        if before.iter().map(|x| x.singing()).sum::<f32>() < beat as f32 {
            return None;
        }
        let section = i + 4 * beat;
        let cost = |j: usize| {
            let radius = beat / 7;
            let peak = |s: &[Energy]| {
                s[j - radius..j + radius]
                    .iter()
                    .map(|x| x.voice)
                    .sum::<f32>()
                    / (2 * radius) as f32
            };
            (peak(left) + peak(right)) / reference + 0.45 * j.abs_diff(section) as f32 / beat as f32
        };
        (section - beat..section + beat / 2)
            .min_by(|&a, &b| cost(a).total_cmp(&cost(b)))
            .filter(|&j| cost(j) < 0.58)
    }

    pub(super) fn choices(
        a: Deck<'_>,
        b: Deck<'_>,
        bridge: Bridge,
        rate: u32,
        channels: usize,
    ) -> Vec<Self> {
        let mut options = Vec::new();
        let p = bridge.period;
        let length = bridge.length;
        if !(0.25..=0.95).contains(&p) || length < 12.0 * p || a.bass.is_none() || b.bass.is_none()
        {
            return options;
        }
        let step = (rate as usize / 50).max(1) * channels;
        let dt = step as f32 / (rate as usize * channels) as f32;
        let left = Energy::read(a, step);
        let right = Energy::read(b, step);
        let n = left.len().min(right.len());
        let beat = (p / dt).round() as usize;
        let mut pickup = None;
        let mut crossing = None;
        let mut sweep = None;
        for i in 2 * beat..n.saturating_sub(3 * beat) {
            let at = i as f32 * dt;
            if at < length * 0.16 || at > length * 0.76 {
                continue;
            }
            let hit = right[i].pulse();
            if hit < 0.24 || right[i].beat < right[i - 1].beat || right[i].beat < right[i + 1].beat
            {
                continue;
            }
            let avg = |s: &[Energy]| s.iter().map(|x| x.pulse()).sum::<f32>() / s.len() as f32;
            let lead = avg(&right[i - 2 * beat..i]);
            let entry = avg(&right[i..i + 2 * beat]);
            let recurring = right[i..i + 3 * beat]
                .chunks_exact(beat)
                .filter(|s| s.iter().any(|e| e.pulse() > 0.45))
                .count();
            if recurring < 2 || entry < 0.09 {
                continue;
            }
            let onset = right[i - 3..i].iter().map(|x| x.beat).sum::<f32>() / 3.0;
            let attack = ((right[i].beat - onset) / (0.02 + right[i].beat)).clamp(0.0, 1.0);
            let aligned = (-24..=24)
                .map(|k| (bridge.beat_at(k) - at).abs())
                .fold(p, f32::min);
            let timing = if bridge.locked {
                1.0 - smooth(0.045, 0.21, aligned / p)
            } else {
                0.0
            };
            if pickup.is_none()
                && bridge.locked
                && at < length * 0.52
                && lead < 0.08
                && entry > 0.16
                && attack > 0.42
                && right[i].beat > 0.085
                && timing > 0.15
                && right[..i].iter().filter(|x| x.pulse() > 0.6).count() < beat / 3
                && left[i..i + 2 * beat]
                    .iter()
                    .map(|x| x.singing())
                    .sum::<f32>()
                    > 0.50 * beat as f32
            {
                pickup = Some(Self::Pickup { down: at });
                if !bridge.clash {
                    if let Some(j) = Self::response(&left, &right, i, beat) {
                        options.push(Self::Response {
                            down: at,
                            release: j as f32 * dt,
                        });
                    }
                }
            }
            let accent = attack * hit + 0.52 * timing + 0.75 * (entry - lead);
            if at > length * 0.28
                && (bridge.clash || entry > lead * 1.6 + 0.06)
                && avg(&left[i - 2 * beat..i]) > 0.08
                && attack > 0.30
            {
                let score = accent - 0.18 * ((at - bridge.cut) / p).abs().min(3.0);
                if sweep.is_none_or(|(s, _)| score > s) {
                    sweep = Some((score, at))
                }
            }
            if !bridge.locked || bridge.clash || at > length * 0.62 || timing < 0.35 {
                continue;
            }
            let mut sung = 0.0;
            let mut interference = 0.0;
            let mut run = 0;
            let mut active = 0;
            let mut last = i;
            let end = (n - beat).min(i + 10 * beat);
            for j in i..end {
                let x = left[j].singing();
                let y = right[j].singing();
                interference += y;
                run = if y > 0.40 { run + 1 } else { 0 };
                if run > beat / 2 || interference > 0.40 * beat as f32 + 0.21 * (j - i) as f32 {
                    break;
                }
                sung += x;
                if x > 0.36 {
                    last = j
                }
                if right[j].pulse() > 0.32 {
                    active += 1
                }
                if j < i + 3 * beat || sung < 1.6 * beat as f32 || active < beat / 2 {
                    continue;
                }
                let boundary = j - last > beat / 5
                    && j - last < beat
                    && left[j..j + beat / 5].iter().all(|v| v.singing() < 0.20)
                    && right[j - beat / 5..j + beat / 5]
                        .iter()
                        .all(|v| v.singing() < 0.25);
                if !boundary {
                    continue;
                }
                let score = accent + 0.25 * sung / beat as f32
                    - 0.17 * (j - last) as f32 / beat as f32
                    - 0.7 * interference / (j - i) as f32;
                if crossing.is_none_or(|(s, _, _)| score > s) {
                    crossing = Some((score, at, j as f32 * dt))
                }
            }
        }
        options.extend(pickup);
        if let Some((_, down, release)) = crossing {
            options.push(Self::Underlay { down, release })
        }
        if let Some((_, down)) = sweep {
            options.push(Self::Sweep { down })
        }
        options
    }

    pub(super) fn pickup_loss(
        self,
        right: Deck<'_>,
        mix: &[f32],
        rate: u32,
        channels: usize,
    ) -> f32 {
        let Self::Pickup { down } = self else {
            return 0.0;
        };
        let off = (((down - 0.045) * rate as f32) as usize * channels).min(mix.len());
        let end = (off + rate as usize / 5 * channels).min(mix.len());
        let mut power = 0.0;
        let mut heard = 0.0;
        for (i, &sample) in mix.iter().enumerate().take(end).skip(off) {
            let beat = right.pcm[i] - right.vocals[i] - right.harmonic[i];
            power += beat * beat;
            heard += sample * beat;
        }
        let retained = heard / (power + 0.00001);
        0.32 * (0.78 - retained).clamp(0.0, 1.0).powi(2)
    }

    pub(super) fn apply(self, mix: &mut Arrangement, p: f32) {
        let down = match self {
            Self::Underlay { down, release } | Self::Response { down, release } => {
                mix.voice_out = release;
                mix.voice_in = release;
                mix.voice_fade = (0.50 * p).clamp(0.16, 0.36);
                mix.style = Style::VocalA;
                mix.filter = false;
                mix.echo = 0.055;
                down
            }
            Self::Pickup { down } => {
                mix.style = if mix.voice_out > down + p {
                    Style::VocalA
                } else {
                    Style::BassSwap
                };
                mix.filter = false;
                mix.echo = 0.035;
                down
            }
            Self::Sweep { down } => {
                mix.style = Style::FilterReverb;
                mix.filter = true;
                mix.echo = 0.095;
                down
            }
        };
        mix.drum_center = down - 0.36 * p;
        mix.drum_width = 1.6 * p;
        mix.bass_center = down - 0.22 * p;
        mix.bass_width = 1.12 * p;
    }
}

#[derive(Default)]
pub(super) struct Sweep {
    low: [[f32; 2]; 2],
    alpha: [f32; 2],
    wet: [f32; 2],
}
impl Sweep {
    pub(super) fn set(&mut self, time: f32, down: f32, p: f32, length: f32, rate: u32) {
        let sweep = smooth((down - p * 5.0).max(0.0), down + 0.4 * p, time);
        let open = smooth((down - 2.0 * p).max(0.0), down + 1.5 * p, time);
        let dry = 1.0 - smooth(length - p, length, time);
        self.wet = [sweep * dry, (1.0 - open) * smooth(0.0, p, time) * dry];
        self.alpha = [35.0 * 18.0_f32.powf(sweep), 620.0 * 24.0_f32.powf(open)].map(|hz| {
            let g = (std::f32::consts::PI * (hz / rate as f32).min(0.43)).tan();
            g / (1.0 + g)
        });
    }
    pub(super) fn process(&mut self, a: f32, b: f32, ch: usize) -> f32 {
        let [lo, hi] = [0, 1].map(|i| {
            let prev = &mut self.low[i][ch];
            let v = ([a, b][i] - *prev) * self.alpha[i];
            let result = *prev + v;
            *prev = result + v;
            result
        });
        (a - self.wet[0] * lo) + (b - self.wet[1] * (b - hi))
    }
}

pub(super) fn attack_loss(
    a: &[f32],
    b: &[f32],
    mix: &[f32],
    at: f32,
    rate: u32,
    channels: usize,
) -> f32 {
    let start = (at * rate as f32).round() as usize * channels;
    let width = (rate as usize / 25) * channels;
    let mut total = 0.0;
    for block in 0..3 {
        let i = start + block * width;
        let mut aa = 0.0;
        let mut bb = 0.0;
        let mut ab = 0.0;
        let mut ax = 0.0;
        let mut bx = 0.0;
        for k in i..(i + width).min(a.len()).min(b.len()).min(mix.len()) {
            aa += a[k] * a[k];
            bb += b[k] * b[k];
            ab += a[k] * b[k];
            ax += a[k] * mix[k];
            bx += b[k] * mix[k];
        }
        let floor = width as f32 * 0.00004;
        let det = (aa + floor) * (bb + floor) - ab * ab;
        if bb < floor || det < 0.25 * aa * bb {
            continue;
        }
        let gain = ((bx * (aa + floor) - ax * ab) / det).max(0.0);
        let old = ((ax * (bb + floor) - bx * ab) / det).abs();
        let mask = old * aa.sqrt() / ((gain * bb.sqrt()).max(floor.sqrt()));
        let suppressed = 1.0 - smooth(0.24, 0.78, gain);
        let clash = smooth(0.20, 1.10, mask);
        total += (0.46 * suppressed + 0.34 * clash) * [0.50, 0.32, 0.18][block];
    }
    total
}

pub(super) fn break_cut(
    a: Deck<'_>,
    b: Deck<'_>,
    plan: super::Bridge,
    rate: u32,
    channels: usize,
) -> Option<(Vec<f32>, f32)> {
    if rate < 8000 || !(1..=2).contains(&channels) || plan.length < 3.0 {
        return None;
    }
    let step = (rate as usize / 100) * channels;
    let left = Energy::read(a, step);
    let right = Energy::read(b, step);
    let dt = step as f32 / (rate as f32 * channels as f32);
    let n = left.len().min(right.len());
    let rms =
        |v: &[Energy]| (v.iter().map(|x| x.body * x.body).sum::<f32>() / v.len() as f32).sqrt();
    let mut best = None;
    let mut score = 0.0;
    for i in 80..n.saturating_sub(65) {
        let t = i as f32 * dt;
        if !(0.24..0.82).contains(&(t / plan.length))
            || right[i].pulse() < 0.45
            || right[i].body < 0.05
            || right[i - 3..i].iter().any(|x| x.body > 0.025)
        {
            continue;
        }
        let after = rms(&right[i..i + 35]);
        let before = rms(&left[i - 45..i - 4]);
        let rest = rms(&right[i - 16..i]);
        if after < 0.052
            || after < 2.5 * rest
            || before < 0.022
            || !(0.42..=2.5).contains(&(after / before))
            || rms(&right[..i]) > 0.52 * after
            || rms(&right[i + 30..i + 60]) < 0.33 * after
            || left[i - 10..i + 28].iter().any(|x| x.singing() > 0.33)
            || right[..i].iter().any(|x| x.singing() > 0.45)
            || left[i - 6..i].iter().any(|x| x.pulse() > 0.4)
        {
            continue;
        }
        let phase = (-16..=16)
            .map(|k| (plan.beat_at(k) - t).abs())
            .fold(f32::INFINITY, f32::min);
        let release = rms(&left[i - 5..i]) / before;
        if release > 0.62 || (phase > 0.062 && release > 0.18) {
            continue;
        }
        let quality = right[i].pulse() * (1.0 - release) * (1.0 - rest / after)
            / (1.0 + phase + 0.3 * (after / before).ln().abs());
        if quality > score {
            score = quality;
            best = Some((i, before, after));
        }
    }
    let (i, before, after) = best?;
    let hop = step / channels;
    let stop = i * hop;
    let width = (rate as usize / 200).max(1);
    let at = (stop - 3 * hop..=stop - width).min_by(|&u, &v| {
        let cost = |f: usize| {
            a.pcm[f * channels..(f + width) * channels]
                .iter()
                .zip(&b.pcm[f * channels..])
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
        };
        cost(u).total_cmp(&cost(v))
    })?;
    let gain = (before / after).clamp(0.74, 1.26);
    let mut result = Vec::with_capacity(a.pcm.len());
    let mut low = [0.0; 2];
    let alpha = 1.0 - (-std::f32::consts::TAU * 180.0 / rate as f32).exp();
    for frame in 0..a.pcm.len() / channels {
        let time = frame as f32 / rate as f32;
        let pickup = 0.65 * smooth(0.0, plan.period.min(at as f32 / rate as f32), time);
        let switch = smooth(at as f32, (at + width - 1) as f32, frame as f32);
        let level = gain + (1.0 - gain) * smooth(stop as f32 / rate as f32, plan.length, time);
        for (ch, state) in low.iter_mut().enumerate().take(channels) {
            let k = frame * channels + ch;
            let y = b.pcm[k];
            *state += alpha * (y - *state);
            let old = a.pcm[k] + pickup * (y - *state);
            result.push(old * (1.0 - switch) + level * y * switch);
        }
    }
    Some((result, stop as f32 / rate as f32))
}

#[cfg(test)]
mod cut_tests {
    use super::*;
    #[test]
    fn switch_is_inside_the_break_and_preserves_the_attack_and_quiet_intro() {
        let n = 48000;
        let silent = vec![0.0; n];
        let mut a = silent.clone();
        let mut b = silent.clone();
        for i in 0..n {
            let t = i as f32 / 8000.0;
            if !(2.89..3.0).contains(&t) {
                a[i] = 0.18 * (t * 500.0).cos();
            }
            if t < 2.74 {
                b[i] = 0.018 * (t * 5300.0).sin();
            }
            if t >= 3.0 {
                b[i] = 0.18 * (t * 750.0).cos();
            }
        }
        let x = Deck {
            pcm: &a,
            harmonic: &silent,
            vocals: &silent,
            bass: Some(&silent),
        };
        let y = Deck { pcm: &b, ..x };
        let bridge = super::super::Bridge {
            length: 6.0,
            cut: 3.0,
            width: 2.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: true,
            locked: false,
            tempo: None,
        };
        let (mix, at) = break_cut(x, y, bridge, 8000, 1).unwrap();
        assert_eq!(at, 3.0);
        assert!(attack_loss(&a, &b, &a, at, 8000, 1) > 0.4);
        assert!(attack_loss(&a, &b, &b, at, 8000, 1) < 0.01);
        assert!(attack_loss(&b, &b, &b, at, 8000, 1) < 0.01);
        let (chosen, style, _) = bridge.select(x, y, 8000, 1, Default::default(), &|| true).unwrap();
        assert_eq!(style, super::super::Style::BreakCut);
        assert!(chosen[24000].abs() > 0.10);
        assert!(mix[24000].abs() > 0.10);
        assert_eq!(mix.len(), n);
        assert_eq!(mix[0], a[0]);
        assert!(mix[23400..23900].iter().all(|v| v.abs() < 1e-5));
        assert!(mix[8000..16000]
            .iter()
            .zip(&a[8000..])
            .any(|(s, x)| (s - x).abs() > 0.007));
        assert!((mix[n - 1] - b[n - 1]).abs() < 1e-5);
        assert!(break_cut(x, Deck { vocals: &b, ..y }, bridge, 8000, 1).is_none());
        assert!(break_cut(Deck { vocals: &a, ..x }, y, bridge, 8000, 1).is_none());
        assert!(break_cut(y, y, bridge, 8000, 1).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_groove_needs_a_clear_phrase_and_stable_rhythm() {
        let n = 80000;
        let empty = vec![0.0; n];
        let voice: Vec<_> = (0..n)
            .map(|i| {
                if (14000..47000).contains(&i) {
                    0.22
                } else {
                    0.0
                }
            })
            .collect();
        let hits: Vec<_> = (0..n)
            .map(|i| {
                if i >= 20000 && i % 4000 < 1100 {
                    0.25
                } else {
                    0.0
                }
            })
            .collect();
        let left = Deck {
            pcm: &voice,
            vocals: &voice,
            bass: Some(&empty),
            harmonic: &empty,
        };
        let right = Deck {
            pcm: &hits,
            vocals: &empty,
            bass: Some(&empty),
            harmonic: &empty,
        };
        let bridge = Bridge {
            length: 10.0,
            cut: 5.0,
            width: 2.0,
            period: 0.5,
            locked: true,
            clash: false,
            style: Style::BeatFade,
            tempo: None,
        };
        let underlay = |p, d| {
            Exchange::choices(left,d,p,8000,1).into_iter().any(|e|matches!(e,Exchange::Underlay{down,release} if release>5.85 && release-down>=1.5))
        };
        assert!(underlay(bridge, right));
        let pickup = Exchange::choices(left, right, bridge, 8000, 1)
            .into_iter()
            .find(|x| matches!(x, Exchange::Pickup { .. }))
            .unwrap();
        assert!(pickup.pickup_loss(right, &empty, 8000, 1) > 0.1);
        assert!(pickup.pickup_loss(right, &hits, 8000, 1) < 0.001);
        assert!(!underlay(
            Bridge {
                locked: false,
                ..bridge
            },
            right
        ));
        assert!(!underlay(
            Bridge {
                clash: true,
                ..bridge
            },
            right
        ));
        assert!(!underlay(
            bridge,
            Deck {
                vocals: &voice,
                ..right
            }
        ));
    }
    #[test]
    fn only_a_repeated_short_answer_can_yield_to_an_overlapping_phrase() {
        let mut a = vec![Energy::default(); 300];
        let mut b = a.clone();
        for j in 60..240 {
            if j < 165 {
                a[j].body = 0.2;
                a[j].voice = 0.16;
            }
            if j % 30 >= 6 && j % 30 < 17 {
                b[j].voice = 0.14;
                b[j].body = 0.22;
            }
        }
        let release = Exchange::response(&a, &b, 60, 30).unwrap();
        assert!((166..190).contains(&release));
        b[70..180].fill(Energy {
            voice: 0.14,
            body: 0.22,
            beat: 0.0,
        });
        assert!(Exchange::response(&a, &b, 60, 30).is_none());
        assert!(Exchange::response(&a, &b, 160, 30).is_none());
    }

    #[test]
    fn double_filter_opens_in_time_and_does_not_bleed_across_channels() {
        let mut fx = Sweep::default();
        let mut high = 0.0;
        let mut low = 0.0;
        for i in 0..80000 {
            let t = i as f32 / 8000.0;
            fx.set(t, 5.0, 0.5, 10.0, 8000);
            let b = (t * std::f32::consts::TAU * 3000.0).sin();
            let y = fx.process(0.0, b, 0);
            if t == 0.0 || t > 6.0 {
                assert_eq!(y, b);
            }
            if t > 1.0 && t < 2.0 {
                high += y * y;
            }
            let a = (t * std::f32::consts::TAU * 60.0).sin();
            if t > 5.0 && t < 6.0 {
                low += fx.process(a, 0.0, 1).powi(2);
            }
            if t < 5.0 {
                assert_eq!(fx.process(0.0, 0.0, 1), 0.0);
            }
        }
        assert!(high < 300.0 && low < 200.0);
    }
}
