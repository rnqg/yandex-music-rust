mod arrival;
pub(super) mod space;

use super::meter::Loudness;

pub(super) fn affinity(ratio: f32) -> f32 {
    let x = ratio.ln().abs();
    let knots = [0.004, 0.014, 0.030, 0.050, 0.080, 0.130, 0.200, 0.280];
    let weights = [
        1.2930892,
        0.938373,
        0.2784217,
        -0.46339685,
        -1.0949855,
        -1.5338569,
        -1.6250107,
        -1.9370887,
    ];
    if x <= knots[0] {
        return weights[0];
    }
    for i in 1..knots.len() {
        if x < knots[i] {
            let t = (x - knots[i - 1]) / (knots[i] - knots[i - 1]);
            return weights[i - 1] + t * (weights[i] - weights[i - 1]);
        }
    }
    weights[7]
}

#[derive(Clone, Copy, Default)]
struct Frame {
    power: [f32; 5],
    width: f32,
}

fn profile(pcm: &[f32], rate: u32, channels: usize) -> Vec<Frame> {
    let alpha = [95.0, 320.0, 1400.0, 4700.0]
        .map(|hz| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp());
    let mut low = [[0.0; 4]; 2];
    let step = (rate as usize / 20).max(1) * channels;
    pcm.chunks(step)
        .map(|p| {
            let mut frame = Frame::default();
            let mut total = 0.0;
            for pair in p.chunks_exact(channels) {
                for (ch, &x) in pair.iter().enumerate() {
                    let mut last = 0.0;
                    for (j, state) in low[ch].iter_mut().enumerate() {
                        *state += alpha[j] * (x - *state);
                        frame.power[j] += (*state - last).powi(2);
                        last = *state;
                    }
                    frame.power[4] += (x - last).powi(2);
                    total += x * x;
                }
                if channels == 2 {
                    frame.width += (pair[0] - pair[1]).powi(2) * 0.5;
                }
            }
            frame.width /= total + 0.00001 * p.len() as f32;
            frame.power = frame.power.map(|x| x / p.len() as f32);
            frame
        })
        .collect()
}

fn mean(values: &[Frame]) -> Frame {
    let mut result = Frame::default();
    for x in values {
        for (sum, p) in result.power.iter_mut().zip(x.power) {
            *sum += p;
        }
        result.width += x.width;
    }
    let n = values.len().max(1) as f32;
    result.width /= n;
    result.power = result.power.map(|x| x / n);
    result
}

fn db(x: f32) -> f32 {
    10.0 * (x + 1e-7).log10()
}

impl Frame {
    fn level(self) -> f32 {
        db(self
            .power
            .iter()
            .zip([0.24, 0.72, 1.0, 1.35, 1.1])
            .map(|(x, w)| x * w)
            .sum())
    }
    fn texture(self, other: Self) -> f32 {
        let contour = |f: Self| {
            let bands = f.power.map(|x| x.powf(0.32));
            let sum = bands.iter().sum::<f32>().max(1e-6);
            bands.map(|x| x / sum)
        };
        contour(self)
            .iter()
            .zip(contour(other))
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            + 0.45 * (self.width - other.width).abs()
    }
}

#[derive(Clone, Copy, Default)]
struct Projection {
    xx: f32,
    yy: f32,
    zz: f32,
    xy: f32,
    xz: f32,
    yz: f32,
}

impl Projection {
    fn push(&mut self, [x, y, z]: [f32; 3]) {
        self.xx += x * x;
        self.yy += y * y;
        self.zz += z * z;
        self.xy += x * y;
        self.xz += x * z;
        self.yz += y * z;
    }

    fn direction(self, floor: f32) -> f32 {
        let x = self.xx + floor;
        let y = self.yy + floor;
        let z = self.zz + floor;
        let common = self.xy.powi(2) / (x * y);
        let separation = ((0.95 - common) / 0.55).clamp(0.0, 1.0);
        let left = self.xz.max(0.0).powi(2) / (x * z);
        let right = self.yz.max(0.0).powi(2) / (y * z);
        separation * ((right - left) / (1.0 - common).max(0.08)).clamp(-1.0, 1.0)
    }
}

#[derive(Clone, Copy, Default)]
struct Level {
    source: i8,
    gain: f32,
}

impl Level {
    fn from_frame(frame: Projection, count: f32, direction: f32) -> Self {
        let (source, energy, projected) = if direction > 0.0 {
            (1, frame.yy, frame.yz)
        } else {
            (-1, frame.xx, frame.xz)
        };
        if direction.abs() < 0.80
            || energy.min(frame.zz) < count * 0.000018
            || projected <= 0.0
            || projected * projected < 0.87 * energy * frame.zz
        {
            return Self::default();
        }
        Self {
            source,
            gain: 20.0 * (projected / energy).log10(),
        }
    }
}

fn modulation(levels: &[Level]) -> f32 {
    let mut worst = 0.0_f32;
    let mut total = 0.0;
    for radius in [5, 10] {
        for run in levels.windows(2 * radius + 3) {
            let source = run[radius + 1].source;
            if source == 0 || run.iter().any(|f| f.source != source) {
                continue;
            }
            let at = |i: usize| (run[i].gain + run[i + 1].gain + run[i + 2].gain) / 3.0;
            let (left, mid, right) = (at(0), at(radius), at(2 * radius));
            let reversal = (mid - left.max(right)).max(left.min(right) - mid);
            let extra = (reversal - 1.15).clamp(0.0, 5.0).powi(2);
            worst = worst.max(extra);
            total += extra;
        }
    }
    0.018 * worst + 0.12 * total / levels.len().max(1) as f32
}

pub(super) struct Balance {
    modulation: f32,
    direction: Vec<f32>,
}

impl Balance {
    pub(super) fn measure(left: &[f32], right: &[f32], mixed: &[f32], rate: u32, channels: usize) -> Self {
        let step = (rate as usize / 20).max(1) * channels;
        let skip = (rate as usize / 12000).max(1) * channels;
        let mut silent = Vec::new();
        let mut levels = Vec::new();
        let mut direction: Vec<f32> = left.chunks(step).zip(right.chunks(step)).zip(mixed.chunks(step))
            .map(|((a, b), z)| {
                let mut full = Projection::default();
                let mut attacks = Projection::default();
                let n = a.len().min(b.len()).min(z.len());
                for i in (channels..n.saturating_sub(channels - 1)).step_by(skip) {
                    for j in i..i + channels {
                        full.push([a[j], b[j], z[j]]);
                        attacks.push([a, b, z].map(|p| p[j] - p[j - channels]));
                    }
                }
                let count = n.div_ceil(skip) as f32 * channels as f32;
                let signal = full.direction(1e-7 * count);
                let high = attacks.direction(1e-8 * count);
                let detail = attacks.zz / (attacks.zz + 0.002 * full.zz + count * 1e-6);
                let rest = if full.zz > count * 0.000025 {
                    0
                } else if full.yy < count * 0.000003 && full.xx > count * 0.000025 {
                    1
                } else if full.xx < count * 0.000003 && full.yy > count * 0.000025 {
                    -1
                } else {
                    0
                };
                levels.push(Level::from_frame(full, count, signal));
                silent.push(rest);
                signal + 0.45 * detail * (high - signal)
            }).collect();
        let mut i = 0;
        while i < silent.len() {
            let from = i;
            let source = silent[i];
            i += 1;
            if source == 0 { continue; }
            while i < silent.len() && silent[i] == source { i += 1; }
            if !(2..=18).contains(&(i - from)) || from < 6 || i + 6 > direction.len() {
                continue;
            }
            let support = |frames: &[f32]| {
                frames.iter().filter(|&&d| d * source as f32 > 0.64).count() >= 3
            };
            if support(&direction[from - 6..from]) && support(&direction[i..i + 6]) {
                direction[from..i].fill(source as f32);
            }
        }
        Self { direction, modulation: modulation(&levels) }
    }

    fn share(&self, at: usize, radius: usize, prior: f32) -> f32 {
        let end = (at + radius).min(self.direction.len());
        let start = at.saturating_sub(radius);
        if start >= end { return prior; }
        let d = self.direction[start..end].iter().sum::<f32>() / (end - start) as f32;
        let trust = ((d.abs() - 0.30) / 0.65).clamp(0.0, 1.0);
        let trust = trust * trust * (3.0 - 2.0 * trust);
        prior + trust * (if d > 0.0 { 1.0 - prior } else { -prior })
    }
}

pub(super) struct Reference<'a> {
    originals: [&'a [f32]; 2],
    a: Vec<Frame>,
    b: Vec<Frame>,
    rate: u32,
    channels: usize,
}

impl<'a> Reference<'a> {
    pub fn new(a: &'a [f32], b: &'a [f32], rate: u32, channels: usize) -> Self {
        Self {
            originals: [a, b],
            a: profile(a, rate, channels),
            b: profile(b, rate, channels),
            rate,
            channels,
        }
    }

    pub fn with_tail(mut self, incoming: &[f32], tail: &[f32]) -> Self {
        if !tail.is_empty() {
            self.b = profile(&[incoming, tail].concat(), self.rate, self.channels);
        }
        self
    }

    fn landing(&self, mix: &[Frame]) -> f32 {
        let n = mix.len().min(self.b.len());
        let end = self.a.len().min(n);
        let mut worst = 0.0_f32;
        let mut total = 0.0;
        let mut count = 0;
        for width in [4, 8, 14, 24] {
            let first = end.saturating_sub(40).max(width);
            let stop = n.saturating_sub(width).min(end + 40);
            for i in first..stop {
                let compare = |v: &[Frame]| {
                    let before = mean(&v[i - width..i]);
                    let after = mean(&v[i..i + width]);
                    (
                        after.level() - before.level(),
                        before.texture(after),
                        before.level().max(after.level()),
                    )
                };
                let (step, colour, db) = compare(mix);
                let (native, movement, _) = compare(&self.b);
                let weight = ((db + 53.0) / 18.0).clamp(0.0, 1.0);
                let phase = ((i as f32 - end as f32 + 40.0) / 40.0).clamp(0.0, 1.0);
                let excess = (step.abs() - (native * step.signum()).max(0.0) - 1.3).max(0.0);
                let suppressed = ((native * step.signum()).max(0.0) - step.abs() - 3.5).max(0.0);
                let changed = (colour - movement - 0.12).max(0.0);
                let loss = weight
                    * phase
                    * (0.021 * excess.min(12.0).powi(2)
                        + 0.003 * suppressed.min(10.0).powi(2)
                        + 1.15 * changed.powi(2));
                worst = worst.max(loss);
                total += loss;
                count += 1;
            }
        }
        0.52 * worst + 2.0 * total / count.max(1) as f32
    }

    pub fn balance(&self, pcm: &[f32]) -> Balance {
        Balance::measure(self.originals[0], self.originals[1], pcm, self.rate, self.channels)
    }

    pub fn loss(&self, pcm: &[f32]) -> f32 {
        self.cost(pcm, &self.balance(pcm))
    }

    pub fn cost(&self, pcm: &[f32], balance: &Balance) -> f32 {
        let mix = profile(pcm, self.rate, self.channels);
        let n = mix.len().min(self.a.len()).min(self.b.len());
        let mut peak = 0.0_f32;
        let mut total = 0.0;
        let mut windows = 0;
        for width in [4, 9, 16] {
            if n <= 2 * width {
                continue;
            }
            for i in (width..n - width).step_by(2) {
                let t = i as f32 / n as f32;
                let salience = 4.0 * t * (1.0 - t);
                let pair = |s: &[Frame]| (mean(&s[i - width..i]), mean(&s[i..i + width]));
                let (l, r) = pair(&mix);
                let (a, b) = pair(&self.a);
                let (c, d) = pair(&self.b);
                let left = l.level();
                let right = r.level();
                let delta = right - left;
                let share = balance.share(i, width, t);
                let source = (b.level() - a.level()) * (1.0 - share) + (d.level() - c.level()) * share;
                let added = (delta.abs() - (delta.signum() * source).max(0.0) - 1.4).max(0.0);
                let timbre =
                    (l.texture(r) - (1.0 - share) * a.texture(b) - share * c.texture(d) - 0.055).max(0.0);
                let hole = (b.level().min(d.level()) - right - 2.0).max(0.0);
                let weight = ((left.max(right) + 55.0) / 18.0).clamp(0.0, 1.0);
                let loss = weight
                    * salience
                    * (0.038 * added.powi(2) + 2.4 * timbre.powi(2) + 0.055 * hole.powi(2));
                peak = peak.max(loss);
                total += loss;
                windows += 1;
            }
        }
        1.8 * total / windows.max(1) as f32 + 0.19 * peak + self.landing(&mix) + balance.modulation
    }
}

pub(super) fn envelope_loss(left: &Loudness, right: &Loudness, mix: &Loudness, balance: &Balance) -> f32 {
    let n = mix
        .blocks
        .len()
        .min(left.blocks.len())
        .min(right.blocks.len());
    let mut cost = 0.0;
    let mut peak = 0.0_f32;
    let last = left.blocks.iter().rposition(|v| *v >= left.integrated - 5.0).unwrap_or(n);
    for i in 0..n {
        let t = (i as f32 + 0.5) / n as f32;
        let slope = |track: &Loudness| track.blocks[i] - track.blocks[i.saturating_sub(1)];
        let share = balance.share(i * 2 + 3, 5, t);
        let native = (1.0 - share) * slope(left) + share * slope(right);
        let step = slope(mix);
        let jump = (step.abs() - (step.signum() * native).max(0.0) - 1.4).max(0.0);
        let release = (i.saturating_sub(last) as f32 / 6.0).min(1.0);
        let focus = t + release * (share - t).max(0.0);
        let local = left.blocks[i] * (1.0 - focus) + right.blocks[i] * focus;
        let coarse = left.integrated * (1.0 - focus) + right.integrated * focus;
        let target = coarse + 0.65 * (local - coarse).clamp(-10.0, 8.0);
        let diff = mix.blocks[i] - target;
        let gate = ((local + 55.0) / 20.0).clamp(0.0, 1.0);
        let loss = gate
            * 4.0
            * t
            * (1.0 - t)
            * (0.09 * diff.abs()
                + 0.16 * (-diff - 2.5).max(0.0).powi(2)
                + 0.13 * (diff - 2.5).max(0.0).powi(2)
                + 0.46 * jump.powi(2));
        cost += loss;
        peak = peak.max(loss);
    }
    cost / n.max(1) as f32 + 0.04 * peak
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_a_gain_reversal_from_note_decay_and_a_smooth_fader() {
        for rate in [8000, 44100, 48000] {
            let render = |gain: &dyn Fn(f32) -> f32| {
                (0..rate * 3).flat_map(|i| {
                    let t = i as f32 / rate as f32;
                    let note = (t * 2770.0).sin() * (-2.0 * t.fract()).exp();
                    let sample = 0.18 * note * gain(t);
                    [sample, -sample]
                }).collect::<Vec<_>>()
            };
            let b = render(&|_| 1.0);
            let a = vec![0.0; b.len()];
            let score = |z: &[f32]| Balance::measure(&a, &b, z, rate, 2).modulation;
            assert_eq!(score(&b), 0.0);
            assert_eq!(score(&render(&|t| 0.2 + t * 0.25)), 0.0);
            let wobble = render(&|t| 0.75 + 0.24 * (t * std::f32::consts::TAU).cos());
            assert!(score(&wobble) > 0.08);
            assert_eq!(Balance::measure(&b, &b, &wobble, rate, 2).modulation, 0.0);
        }
    }

    #[test]
    fn a_finished_deck_cannot_force_the_next_melody_to_follow_its_decay() {
        let recording = |blocks: Vec<f32>| Loudness { blocks, integrated: -14.0, spread: 0.0 };
        let level = recording(vec![-14.0; 80]);
        let mut fade = vec![-14.0; 80];
        for (i, db) in fade.iter_mut().enumerate().skip(10) {
            *db -= ((i - 10) as f32 * 0.8).min(45.0);
        }
        let tail = recording(fade);
        let incoming = Balance { direction: vec![1.0; 170], modulation: 0.0 };
        let natural = envelope_loss(&tail, &level, &level, &incoming);
        let dip = envelope_loss(&tail, &level, &tail, &incoming);
        assert!(natural < 0.15 && dip > 1.0, "{natural} {dip}");
        let mut pause = tail;
        pause.blocks[65..].fill(-14.0);
        assert!(envelope_loss(&pause, &level, &level, &incoming) > natural);
    }

    #[test]
    fn ambiguous_and_split_decks_keep_the_planned_balance() {
        let signal = |rate: u32, hz: f32| {
            (0..rate).flat_map(|i| {
                let v = 0.16 * (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin();
                [v, -v]
            }).collect::<Vec<_>>()
        };
        for rate in [8000, 44100, 48000] {
            let a = signal(rate, 200.0);
            let b = signal(rate, 520.0);
            let split: Vec<_> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
            let silence = vec![0.0; a.len()];
            let balance = |x: &[f32], y: &[f32], z: &[f32]| {
                Balance::measure(x, y, z, rate, 2).share(10, 4, 0.26)
            };
            assert!(balance(&a, &b, &a) < 0.01);
            assert!(balance(&a, &b, &b) > 0.99);
            assert_eq!(balance(&a, &a, &a), 0.26);
            assert_eq!(balance(&a, &b, &silence), 0.26);
            assert!((balance(&a, &b, &split) - 0.26).abs() < 0.05);
        }
    }

    #[test]
    fn distinguishes_a_native_break_from_a_gain_cut_on_the_other_deck() {
        for channels in [1, 2] {
            let tone = |hz: f32, gap: bool| (0..64000).flat_map(|i| {
                let t = i as f32 / 8000.0;
                let gain = if gap && (2.0..3.0).contains(&t) { 0.045 } else { 0.2 };
                let x = gain * (t * hz * std::f32::consts::TAU).sin();
                [x, -x].into_iter().take(channels)
            }).collect::<Vec<_>>();
            let a = tone(240.0, false);
            let b = tone(440.0, true);
            let cut = tone(240.0, true);
            let ear = Reference::new(&a, &b, 8000, channels);
            let original = ear.loss(&b);
            let artificial = ear.loss(&cut);
            assert!(original < 0.05 && artificial > 0.5, "{original} {artificial}");
            let ear = Reference::new(&b, &a, 8000, channels);
            assert!(ear.loss(&b) < 0.05 && ear.loss(&cut) > 0.5);
        }
    }

    #[test]
    fn a_rest_belongs_to_the_deck_heard_before_and_after_it() {
        let a: Vec<_> = (0..64000).map(|i| (i as f32 * 0.13).sin() * 0.16).collect();
        let mut b: Vec<_> = (0..64000).map(|i| (i as f32 * 0.34).sin() * 0.15).collect();
        b[28000..32000].fill(0.0);
        let mut bridge = b.clone();
        let mut artificial = a.clone();
        for i in 28000..32000 {
            bridge[i] = a[i] * 0.01;
            artificial[i] = a[i] * 0.01;
        }
        for (x, y, expected) in [(&a, &b, 1.0), (&b, &a, 0.0)] {
            let ear = Reference::new(x, y, 8000, 1);
            let attribution = ear.balance(&bridge).share(75, 4, 0.50);
            assert!((attribution - expected).abs() < 0.02);
            assert!(ear.loss(&bridge) < 0.06);
            assert!(ear.loss(&artificial) > 0.8);
            assert!(ear.loss(&b) < 0.001);
        }
    }

    #[test]
    fn distinguishes_a_written_break_from_an_artificial_hole() {
        let track: Vec<_> = (0..48000)
            .map(|i| (i as f32 * 0.069).sin() * 0.16)
            .collect();
        let mut gap = track.clone();
        gap[22000..27400].fill(0.0);
        let native = Reference::new(&gap, &gap, 8000, 1).loss(&gap);
        let faulty = Reference::new(&track, &track, 8000, 1).loss(&gap);
        assert!(native < 0.001 && faulty > 0.8);
    }

    #[test]
    fn scores_the_actual_return_to_the_recording_without_penalizing_its_drop() {
        let original: Vec<_> = (0..64000)
            .map(|i| (i as f32 * 0.23).sin() * if i >= 49600 { 0.32 } else { 0.046 })
            .collect();
        let start = &original[..48000];
        let reference = Reference::new(start, start, 8000, 1).with_tail(start, &original[48000..]);
        assert!(reference.loss(&original) < 0.001);
        let mut hole = original.clone();
        hole[49200..52800].fill(0.004);
        assert!(reference.loss(&hole) > 0.7);
        let mut early = original.clone();
        for x in &mut early[46400..49600] {
            *x *= 7.0;
        }
        assert!(reference.loss(&early) > 0.3);
    }

    #[test]
    fn catches_an_unmotivated_timbre_jump_at_constant_power() {
        let a: Vec<_> = (0..48000)
            .map(|i| (i as f32 * 0.047).sin() * 0.20)
            .collect();
        let mut b = a.clone();
        for (i, x) in b[17000..30000].iter_mut().enumerate() {
            *x = (i as f32 * 1.9).sin() * 0.20;
        }
        let ear = Reference::new(&a, &a, 8000, 1);
        assert!(ear.loss(&b) > ear.loss(&a) + 0.1);
        assert!(affinity(1.02) > affinity(1.1));
        assert!((affinity(0.96) - affinity(1.0 / 0.96)).abs() < 0.00001);
    }
}
