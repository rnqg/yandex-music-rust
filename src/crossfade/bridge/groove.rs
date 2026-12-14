use super::{smooth, Bridge, Deck};

#[derive(Default)]
pub(in crate::crossfade) struct Groove {
    events: Vec<(usize, usize, f32)>,
    pub(super) end: f32,
    pub(super) width: f32,
}

impl Groove {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        bridge: Bridge,
        rate: u32,
        channels: usize,
    ) -> Self {
        let length = bridge.length;
        let period = bridge.period;
        if length < 8.0 * period || length < 4.0 || !(0.25..=0.95).contains(&period) {
            return Self::default();
        }
        let block = (rate as usize / 50).max(1) * channels;
        let envelope = |d: Deck<'_>| {
            let bass = d.bass.unwrap();
            d.pcm
                .chunks_exact(block)
                .enumerate()
                .map(|(i, x)| {
                    let mut drum = 0.0;
                    let mut power = 0.0;
                    for (j, &v) in x.iter().enumerate() {
                        let k = i * block + j;
                        drum += (v - d.vocals[k] - d.harmonic[k] - bass[k]).powi(2);
                        power += v * v;
                    }
                    ((drum / block as f32).sqrt(), (power / block as f32).sqrt())
                })
                .collect::<Vec<_>>()
        };
        let left = envelope(a);
        let right = envelope(b);
        let mut hits = Vec::new();
        let dt = block as f32 / (rate as usize * channels) as f32;
        let mut end = length * 0.93;
        for i in 3..left.len().saturating_sub(2) {
            let t = i as f32 * dt;
            if t < length * 0.22 || t > end {
                continue;
            }
            let (drum, full) = left[i];
            let (incoming, level) = right[i];
            let before = |x: &[(f32, f32)]| x[i - 3..i].iter().map(|p| p.0).sum::<f32>() / 3.0;
            if incoming > 0.036 && incoming > 0.38 * level && incoming > 1.65 * before(&right) {
                if t < length * 0.49 {
                    return Self::default();
                }
                end = t - 0.045;
                break;
            }
            if drum < 0.04
                || drum < 0.48 * full
                || drum < 1.8 * before(&left)
                || drum < left[i + 1].0
                || drum <= left[i - 1].0
                || incoming > 0.30 * drum
            {
                continue;
            }
            let beat = bridge.tempo.map_or(t, |curve| curve.media_time(t)) / period;
            hits.push((beat, i, drum));
        }
        let width = (3.0 * period).min(length * 0.27);
        let mut events = Vec::new();
        for &(beat, i, drum) in &hits {
            let t = i as f32 * dt;
            let reliable = hits
                .iter()
                .filter(|&&(b, _, _)| {
                    let dist = (b - beat).abs();
                    dist <= 5.1 && (dist - dist.round()).abs() < 0.105
                })
                .count()
                >= 3;
            if reliable && t > length * 0.38 && t < end - width * 0.25 {
                events.push((i * block, block, drum * (1.0 - smooth(end - width, end, t))));
            }
        }
        if events.len() < 3 || end < length * 0.70 {
            return Self::default();
        }
        Self { events, end, width }
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        if self.events.is_empty() {
            return 0.0;
        }
        let mut loss = 0.0;
        for &(i, n, drum) in &self.events {
            let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            let peak = rms(&pcm[i..i + n]).max(rms(&pcm[i + n..i + 2 * n]));
            let floor = rms(&pcm[i - 3 * n..i - n]);
            let attack = (peak - floor).max(0.0);
            let weight = drum / (drum + 0.6 * floor + 0.008);
            loss += weight * (1.0 - attack / (0.34 * drum + 0.003)).clamp(0.0, 1.0);
        }
        0.30 * loss / self.events.len() as f32
    }
}

#[derive(Clone, Copy)]
struct Strike {
    at: usize,
    strength: f32,
    color: f32,
}

struct Projection {
    start: usize,
    weights: Vec<f32>,
    power: f32,
}

impl Projection {
    fn new(a: Deck<'_>, b: Deck<'_>, at: usize, hop: usize, side: usize) -> Self {
        let start = at.saturating_sub(1) * hop;
        let end = (at + 4) * hop;
        let mut gram = [[0.0; 4]; 4];
        let parts = |i| {
            let drum = |d: Deck<'_>| d.pcm[i] - d.vocals[i] - d.harmonic[i] - d.bass.unwrap()[i];
            let x = drum(a);
            let y = drum(b);
            [x, y, a.pcm[i] - x, b.pcm[i] - y]
        };
        for i in start..end {
            let p = parts(i);
            for j in 0..4 {
                for k in 0..4 {
                    gram[j][k] += p[j] * p[k];
                }
            }
        }
        let row = super::diction::fit(gram, (end - start) as f32)[side];
        let weights = (start..end)
            .map(|i| parts(i).iter().zip(row).map(|(x, y)| x * y).sum())
            .collect();
        Self {
            start,
            weights,
            power: gram[side][side],
        }
    }

    fn presence(&self, pcm: &[f32]) -> f32 {
        let mut gain = 0.0;
        let mut energy = 0.0;
        for (x, y) in self.weights.iter().zip(&pcm[self.start..]) {
            gain += x * y;
            energy += y * y + 0.00004;
        }
        let share = gain * (self.power / energy).sqrt();
        smooth(0.08, 0.48, gain) * smooth(0.13, 0.62, share)
    }
}

struct Pair {
    at: f32,
    gap: f32,
    weight: f32,
    first: Projection,
    second: Projection,
}

#[derive(Default)]
pub(super) struct Doubles(Vec<Pair>);

impl Doubles {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        bridge: Bridge,
        rate: u32,
        channels: usize,
    ) -> Self {
        if a.bass.is_none()
            || b.bass.is_none()
            || rate < 8000
            || !(1..=2).contains(&channels)
            || bridge.length < 2.0
            || a.pcm.len() != b.pcm.len()
        {
            return Self::default();
        }
        let hop = rate as usize / 125 * channels;
        let dt = hop as f32 / (rate as f32 * channels as f32);
        let strikes = |d: Deck<'_>| {
            let bass = d.bass.unwrap();
            let mut last = [0.0; 2];
            let mut env = Vec::new();
            for (j, part) in d.pcm.chunks_exact(hop).enumerate() {
                let mut power = 0.0;
                let mut high = 0.0;
                let mut total = 0.0;
                for (n, &sample) in part.iter().enumerate() {
                    let i = j * hop + n;
                    let drum = sample - d.vocals[i] - d.harmonic[i] - bass[i];
                    power += drum * drum;
                    high += (drum - last[n % channels]).powi(2);
                    last[n % channels] = drum;
                    total += sample * sample;
                }
                env.push((
                    (power / hop as f32).sqrt(),
                    power / (total + 0.0001),
                    high / (power + 0.0001),
                ));
            }
            let mut hits = Vec::new();
            for i in 6..env.len().saturating_sub(5) {
                let (peak, fraction, bright) = env[i];
                let t = i as f32 * dt;
                if !(0.14..0.86).contains(&(t / bridge.length))
                    || peak < 0.035
                    || fraction < 0.10
                    || peak <= env[i - 1].0
                    || env[i + 1..i + 4].iter().any(|e| e.0 > peak)
                {
                    continue;
                }
                let base = env[i - 6..i - 1].iter().map(|x| x.0).sum::<f32>() * 0.2;
                let attack = smooth(1.6, 4.0, peak / (base + 0.006));
                let strength = attack * smooth(0.025, 0.095, peak) * smooth(0.08, 0.45, fraction);
                if strength > 0.15 {
                    hits.push(Strike {
                        at: i,
                        strength,
                        color: (1.0 + bright * rate as f32 / 800.0).ln(),
                    });
                }
            }
            hits
        };
        let left = strikes(a);
        let right = strikes(b);
        let mut pairs = Vec::new();
        let limit = (bridge.period * 0.26).clamp(0.074, 0.135);
        for x in &left {
            let Some(y) = right.iter().min_by_key(|h| h.at.abs_diff(x.at)) else {
                continue;
            };
            let distance = x.at.abs_diff(y.at);
            let gap = distance as f32 * dt;
            if gap < 0.028
                || gap >= limit
                || left
                    .iter()
                    .any(|h| h.at != x.at && h.at.abs_diff(y.at) <= distance)
                || right
                    .iter()
                    .any(|h| h.at != y.at && h.at.abs_diff(x.at) <= distance)
            {
                continue;
            }
            let weight = (x.strength * y.strength).sqrt()
                * (1.0 - smooth(0.6, 2.0, (x.color - y.color).abs()))
                * smooth(0.025, 0.047, gap)
                * (1.0 - smooth(limit * 0.78, limit, gap));
            if weight < 0.18 {
                continue;
            }
            pairs.push(Pair {
                at: (x.at + y.at) as f32 * 0.5 * dt,
                gap,
                weight,
                first: Projection::new(a, b, x.at, hop, 0),
                second: Projection::new(a, b, y.at, hop, 1),
            });
        }
        Self(pairs)
    }

    pub(super) fn loss(&self, mix: &[f32]) -> f32 {
        let mut worst = 0.0_f32;
        let mut total = 0.0;
        for p in &self.0 {
            let x = p.first.presence(mix);
            let y = p.second.presence(mix);
            let overlap = x.min(y) + 0.75 * (1.0 - x.max(y));
            worst = worst.max(p.weight * overlap);
            total += p.weight * overlap;
        }
        0.18 * worst + 0.12 * total.ln_1p()
    }

    pub(super) fn transfer(&self, center: f32, period: f32, length: f32) -> Option<(f32, f32)> {
        let region = period.clamp(0.32, 0.72);
        if !self.0.iter().any(|p| (p.at - center).abs() < 2.0 * region) {
            return None;
        }
        let mut best = None;
        let mut score = 0.0;
        for n in -24..=24 {
            let t = center + n as f32 * region / 24.0;
            if !(0.22..0.78).contains(&(t / length)) {
                continue;
            }
            let free = self
                .0
                .iter()
                .map(|p| (p.at - t).abs() - 0.5 * p.gap - 0.042)
                .fold(region * 0.72, f32::min);
            if free < 0.09 {
                continue;
            }
            let value = free - 0.20 * (t - center).abs();
            if value > score {
                score = value;
                best = Some((t, 2.0 * free));
            }
        }
        best
    }
}

struct Kick {
    time: f32,
    coincident: Option<usize>,
    weight: f32,
    projection: Projection,
}

struct Crossing {
    at: f32,
    width: f32,
    timing: f32,
}

#[derive(Default)]
pub(super) struct Cadence {
    tracks: [Vec<Kick>; 2],
    crossings: Vec<Crossing>,
}

impl Cadence {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Self {
        if plan.locked
            || plan.tempo.is_some()
            || plan.length < 4.0
            || rate < 8000
            || !(1..=2).contains(&channels)
            || a.pcm.len() != b.pcm.len()
            || [a, b].iter().any(|d| {
                d.bass.is_none_or(|s| s.len() != d.pcm.len())
                    || d.harmonic.len() != d.pcm.len()
                    || d.vocals.len() != d.pcm.len()
            })
        {
            return Self::default();
        }
        let hop = rate as usize / 125 * channels;
        let points = |deck: Deck<'_>, side| {
            let peaks = super::relay::kicks(deck, rate, channels);
            let mut levels: Vec<_> = peaks.iter().map(|p| p.1).collect();
            if levels.len() < 4 {
                return Vec::new();
            }
            levels.sort_by(f32::total_cmp);
            let reference = levels[levels.len() * 3 / 4].max(0.08);
            peaks
                .into_iter()
                .filter_map(|(time, peak)| {
                    let at = (time * rate as f32 * channels as f32 / hop as f32).round() as usize;
                    if at < 1 || (at + 4) * hop > a.pcm.len() || peak < 0.38 * reference {
                        return None;
                    }
                    let projection = Projection::new(a, b, at, hop, side);
                    let weight =
                        smooth(0.28, 0.85, peak / reference) * projection.presence(deck.pcm);
                    (weight > 0.12).then_some(Kick {
                        coincident: None,
                        time,
                        weight,
                        projection,
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut tracks = [points(a, 0), points(b, 1)];
        let [left, right] = &mut tracks;
        for (i, x) in left.iter_mut().enumerate() {
            if let Some((j, y)) = right
                .iter_mut()
                .enumerate()
                .find(|(_, y)| (y.time - x.time).abs() < 0.028)
            {
                x.coincident = Some(j);
                y.coincident = Some(i);
            }
        }
        let period = |hits: &[Kick]| {
            let x = hits[1].time - hits[0].time;
            let y = hits[2].time - hits[1].time;
            let p = (x + y) * 0.5;
            ((0.23..=0.82).contains(&p) && (x - y).abs() < 0.10 * p + 0.016).then_some(p)
        };
        let mut crossings = Vec::new();
        for x in left.windows(4) {
            let Some(pa) = period(&x[..3]) else { continue };
            for (j, y) in right.windows(3).enumerate() {
                let gap = y[0].time - x[2].time;
                if !(0.18..=0.92).contains(&gap) {
                    continue;
                }
                let Some(pb) = period(y) else { continue };
                if (pa - pb).abs() < 0.04 * pa.min(pb) {
                    continue;
                }
                let previous = j.checked_sub(1).map(|i| right[i].time);
                let before = x[2].time.max(previous.unwrap_or(0.0)) + 0.063;
                let after = x[3].time.min(y[0].time) - 0.017;
                let at = (before + after) * 0.5;
                if after - before < 0.145 || !(0.23..0.77).contains(&(at / plan.length)) {
                    continue;
                }
                let outside = (gap - gap.clamp(pa.min(pb), pa.max(pb))).abs() / pa.min(pb);
                if outside > 0.19 {
                    continue;
                }
                let pivot = (y[0].time - x[3].time)
                    .abs()
                    .min(previous.map_or(f32::INFINITY, |t| (x[2].time - t).abs()));
                let timing =
                    0.17 * smooth(0.02, 0.18, outside) + 0.045 * smooth(0.015, 0.12, pivot);
                crossings.push(Crossing {
                    at,
                    width: (after - before).min(0.58),
                    timing,
                });
            }
        }
        if crossings.is_empty() {
            return Self::default();
        }
        Self { tracks, crossings }
    }

    fn rank(&self, pcm: &[f32]) -> Vec<(f32, &Crossing)> {
        if self.crossings.is_empty() {
            return Vec::new();
        }
        let heard = |side: usize| {
            self.tracks[side]
                .iter()
                .map(|hit| hit.projection.presence(pcm))
                .collect::<Vec<_>>()
        };
        let presence = [heard(0), heard(1)];
        let mut ranked = Vec::new();
        for crossing in &self.crossings {
            let mut missing = 0.0;
            let mut extra = 0.0;
            for (side, track) in self.tracks.iter().enumerate() {
                for (kick, &weight) in track.iter().zip(&presence[side]) {
                    let distance = (kick.time - crossing.at).abs();
                    let emphasis = kick.weight * (1.0 - smooth(0.40, 1.65, distance));
                    if (kick.time < crossing.at) == (side == 0) {
                        let audible = kick
                            .coincident
                            .map_or(weight, |j| weight.max(presence[1 - side][j]));
                        missing += emphasis * (1.0 - audible).powi(2);
                    } else if kick.coincident.is_none() {
                        extra += emphasis * weight.powi(2);
                    }
                }
            }
            ranked.push((
                crossing.timing + 0.27 * missing.ln_1p() + 0.32 * extra.ln_1p(),
                crossing,
            ));
        }
        ranked.sort_by(|x, y| x.0.total_cmp(&y.0));
        ranked
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        self.rank(pcm).first().map_or(0.0, |p| p.0)
    }

    pub(super) fn alternatives(&self, pcm: &[f32], center: f32) -> Vec<(f32, f32)> {
        let mut ranked = self.rank(pcm);
        if ranked.first().is_none_or(|p| p.0 < 0.075) {
            return Vec::new();
        }
        let score = |(loss, pivot): &(f32, &Crossing)| {
            0.3 * loss + pivot.timing + 0.06 * (pivot.at - center).abs()
        };
        ranked.sort_by(|x, y| score(x).total_cmp(&score(y)));
        let mut choices = Vec::new();
        for (_, crossing) in ranked {
            if choices
                .iter()
                .all(|(at, _): &(f32, f32)| (at - crossing.at).abs() > 0.25)
            {
                choices.push((crossing.at, crossing.width));
                if choices.len() == 2 {
                    break;
                }
            }
        }
        choices
    }
}

pub(in crate::crossfade) struct Cymbals {
    offset: usize,
    bands: [Vec<f32>; 2],
    step: usize,
    channels: usize,
}

impl Cymbals {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        transfer: (f32, f32),
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        let (at, width) = transfer;
        if plan.locked || !(1..=2).contains(&channels) || rate < 8000 || width > 0.62 {
            return None;
        }
        let span = (3.0 * plan.period)
            .clamp(0.9, 2.0)
            .min(1.8 * at.min(plan.length - at));
        if width <= 0.0 || span < 1.6 * width {
            return None;
        }
        let first = ((at - span * 0.5) * rate as f32) as usize;
        let last = ((at + span * 0.5) * rate as f32) as usize;
        let band = |deck: Deck<'_>| {
            let bass = deck.bass?;
            if first >= last
                || [deck.pcm, deck.vocals, bass, deck.harmonic]
                    .iter()
                    .any(|stem| stem.len() / channels < last)
            {
                return None;
            }
            let drums = (first * channels..last * channels)
                .map(|i| deck.pcm[i] - deck.vocals[i] - bass[i] - deck.harmonic[i])
                .collect::<Vec<_>>();
            let mut low = drums.clone();
            let alpha = 1.0 - (-std::f32::consts::TAU * 3400.0 / rate as f32).exp();
            for ch in 0..channels {
                let mut state = low[ch];
                for frame in low.chunks_exact_mut(channels) {
                    state += alpha * (frame[ch] - state);
                    frame[ch] = state;
                }
                for frame in low.chunks_exact_mut(channels).rev() {
                    state += alpha * (frame[ch] - state);
                    frame[ch] = state;
                }
            }
            let mut energy = 0.0;
            for (v, drum) in low.iter_mut().zip(drums) {
                *v = drum - *v;
                energy += *v * *v;
            }
            (energy > low.len() as f32 * 0.000012).then_some(low)
        };
        Some(Self {
            offset: first * channels,
            bands: [band(a)?, band(b)?],
            step: rate as usize / 40 * channels,
            channels,
        })
    }

    pub(super) fn blend(&self, i: usize, gains: (f32, f32), incoming: f32, amount: f32) -> f32 {
        let Some(k) = i
            .checked_sub(self.offset)
            .filter(|k| *k < self.bands[0].len())
        else {
            return 0.0;
        };
        let t = (k / self.channels) as f32 / (self.bands[0].len() / self.channels) as f32;
        let (enter, leave) = (smooth(0.0, 1.0, t) * std::f32::consts::FRAC_PI_2).sin_cos();
        amount
            * ((leave - gains.0) * self.bands[0][k]
                + (enter - gains.1) * incoming * self.bands[1][k])
    }

    pub(super) fn discontinuity(&self, pcm: &[f32]) -> f32 {
        let start = self.offset.saturating_sub(8 * self.step);
        let end = (self.offset + self.bands[0].len() + 8 * self.step).min(pcm.len());
        let mut sums = vec![0.0_f64];
        for chunk in pcm[start..end].chunks_exact(self.step) {
            let power = chunk
                .iter()
                .zip(&chunk[self.channels..])
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
                / self.step as f32;
            sums.push(sums.last().unwrap() + 10.0 * f64::from(power + 0.00001).log10());
        }
        let mut worst = 0.0_f32;
        let mut mean = 0.0;
        let mut total = 0.0_f32;
        let center = self.offset + self.bands[0].len() / 2;
        for span in [7, 14] {
            for (i, w) in sums.windows(2 * span + 1).enumerate() {
                let x = (w[span] - w[0]) as f32 / span as f32;
                let y = (w[2 * span] - w[span]) as f32 / span as f32;
                let distance =
                    (start + (i + span) * self.step).abs_diff(center) as f32 / self.step as f32;
                let weight = 1.0 - smooth(2.0, span as f32 + 3.0, distance);
                let change = ((x - y).abs() - 3.0).max(0.0);
                let loss = smooth(-43.0, -32.0, x.max(y)) * change.powi(2);
                worst = worst.max(weight * loss);
                mean += weight * loss;
                total += weight;
            }
        }
        0.001 * worst + 0.003 * mean / total.max(1.0)
    }
}

pub(super) fn excess_attack(a: &[f32], b: &[f32], mix: &[f32], rate: u32, channels: usize) -> f32 {
    let step = (rate as usize / 20).max(1) * channels;
    let blocks = |pcm: &[f32]| {
        pcm.chunks_exact(step)
            .map(|w| w.iter().map(|x| x * x).sum::<f32>() / step as f32)
            .collect::<Vec<_>>()
    };
    let (a, b, z) = (blocks(a), blocks(b), blocks(mix));
    let prominence = |w: &[f32]| {
        let local = (w[7] + w[8]) * 0.5;
        let reference = w.iter().sum::<f32>() / w.len() as f32;
        10.0 * ((local + 0.00001) / (reference + 0.00001)).log10()
    };
    let mut peak = 0.0_f32;
    let mut cumulative = 0.0;
    for ((x, y), signal) in a.windows(16).zip(b.windows(16)).zip(z.windows(16)) {
        let natural = prominence(x).max(prominence(y)).max(0.0);
        let excess = (prominence(signal) - natural - 1.0).clamp(0.0, 3.0);
        let salience = smooth(0.0002, 0.002, (signal[7] + signal[8]) * 0.5);
        let risk = salience * excess.powi(2);
        peak = peak.max(risk);
        cumulative += risk;
    }
    (0.03 * peak + 0.012 * cumulative).min(0.18)
}

#[cfg(test)]
mod double_tests {
    use super::*;
    #[test]
    fn longer_treble_exchange_keeps_kicks_and_stereo_separate() {
        let rate = 16000;
        let n = rate * 4;
        let plan = Bridge {
            length: 4.0,
            period: 0.5,
            cut: 2.0,
            width: 0.2,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: false,
            tempo: None,
        };
        for channels in [1, 2] {
            let zero = vec![0.0; n * channels];
            let source = |high: f32| {
                (0..n * channels)
                    .map(|i| {
                        let t = (i / channels) as f32 * std::f32::consts::TAU / rate as f32;
                        (60.0 * t).sin() * 0.22
                            + if i % channels == 0 {
                                high * (5300.0 * t).sin()
                            } else {
                                0.0
                            }
                    })
                    .collect::<Vec<_>>()
            };
            let x = source(0.012);
            let y = source(0.15);
            let a = Deck {
                pcm: &x,
                harmonic: &zero,
                vocals: &zero,
                bass: Some(&zero),
            };
            let b = Deck { pcm: &y, ..a };
            let analyze = |left, right, plan| {
                Cymbals::analyze(left, right, plan, (2.0, 0.2), rate as u32, channels)
            };
            let split = analyze(a, b, plan).unwrap();
            let mut original = zero.clone();
            let mut revised = zero.clone();
            for i in 0..n * channels {
                let t = (i / channels) as f32 / rate as f32;
                let (enter, leave) = (smooth(1.9, 2.1, t) * std::f32::consts::FRAC_PI_2).sin_cos();
                original[i] = x[i] * leave + y[i] * enter;
                revised[i] = original[i] + split.blend(i, (leave, enter), 1.0, 0.9);
                if i % channels != 0 {
                    assert!((original[i] - revised[i]).abs() < 0.0002);
                }
                if !(1.25..2.75).contains(&t) {
                    assert_eq!(original[i], revised[i]);
                }
            }
            assert!(split.discontinuity(&revised) + 0.01 < split.discontinuity(&original));
            assert!(analyze(
                a,
                b,
                Bridge {
                    locked: true,
                    ..plan
                }
            )
            .is_none());
            assert!(analyze(Deck { pcm: &zero, ..a }, b, plan).is_none());
            assert!(analyze(a, Deck { bass: None, ..b }, plan).is_none());
        }
    }

    #[test]
    fn changing_tempo_keeps_real_attack_spacing_across_the_join() {
        let n = 80000;
        let zero = vec![0.0; n];
        let kicks = |period, phase, pitch: f32| {
            let mut s = zero.clone();
            for i in (phase..n).step_by(period) {
                for (j, v) in s[i..].iter_mut().take(640).enumerate() {
                    let t = j as f32 / 8000.0;
                    *v = 0.6 * (t * pitch).sin() * (-32.0 * t).exp();
                }
            }
            s
        };
        let mut tested = 0;
        for (pa, pb) in [
            (4000, 3000),
            (3200, 4800),
            (5200, 3500),
            (2800, 3800),
            (3500, 4250),
            (2400, 3950),
        ] {
            let x = kicks(pa, 800, 420.0);
            let a = Deck {
                pcm: &x,
                harmonic: &zero,
                vocals: &zero,
                bass: Some(&zero),
            };
            for offset in (600..3000).step_by(150) {
                let y = kicks(pb, offset, 368.0);
                let b = Deck { pcm: &y, ..a };
                let plan = Bridge {
                    length: 10.0,
                    period: pa as f32 / 8000.0,
                    cut: 5.0,
                    width: 2.0,
                    style: super::super::Style::BeatFade,
                    clash: false,
                    locked: false,
                    tempo: None,
                };
                let analysis = Cadence::analyze(a, b, plan, 8000, 1);
                let Some(&(center, width)) = analysis.alternatives(&zero, 5.0).first() else {
                    continue;
                };
                let pivot = (center * 8000.0).round() as usize;
                let last = 800 + (pivot - 800) / pa * pa;
                let first = offset + ((pivot - offset) / pb + 1) * pb;
                assert!((first - last) as f32 >= pa.min(pb) as f32 * 0.80);
                assert!((first - last) as f32 <= pa.max(pb) as f32 * 1.20);
                let mixed = (0..n)
                    .map(|i| {
                        let p = smooth(
                            center - width * 0.5,
                            center + width * 0.5,
                            i as f32 / 8000.0,
                        );
                        let (enter, leave) = (p * std::f32::consts::FRAC_PI_2).sin_cos();
                        x[i] * leave + y[i] * enter
                    })
                    .collect::<Vec<_>>();
                let expected = (800..pivot)
                    .step_by(pa)
                    .chain((first..n).step_by(pb))
                    .filter(|&i| i + 32 < n)
                    .collect::<Vec<_>>();
                let mut observed = Vec::new();
                for (i, s) in mixed.iter().enumerate() {
                    if s.abs() > 0.25 && observed.last().is_none_or(|&prev| i - prev > 640) {
                        observed.push(i);
                    }
                }
                assert_eq!(
                    expected.len(),
                    observed.len(),
                    "{pa} {pb} {offset} {center} {expected:?} {observed:?}"
                );
                assert!(expected
                    .iter()
                    .zip(observed)
                    .all(|(a, b)| a.abs_diff(b) <= 16));
                tested += 1;
            }
        }
        assert!(tested >= 72, "{tested}");
    }

    #[test]
    fn conflicting_kick_patterns_need_one_continuous_handoff() {
        let n = 8 * 8000;
        let zero = vec![0.0; n];
        let kicks = |period, phase| {
            let mut s = zero.clone();
            for i in (phase..n).step_by(period) {
                for (j, v) in s[i..].iter_mut().take(720).enumerate() {
                    let t = j as f32 / 8000.0;
                    *v = 0.62 * (t * 420.0).sin() * (-32.0 * t).exp();
                }
            }
            s
        };
        let x = kicks(4000, 800);
        let y = kicks(3200, 1260);
        let a = Deck {
            pcm: &x,
            harmonic: &zero,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck { pcm: &y, ..a };
        let plan = Bridge {
            length: 8.0,
            period: 0.5,
            cut: 4.0,
            width: 2.0,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: false,
            tempo: None,
        };
        let joined = |center, width| {
            x.iter()
                .zip(&y)
                .enumerate()
                .map(|(i, (l, r))| {
                    let t = smooth(
                        center - width * 0.5,
                        center + width * 0.5,
                        i as f32 / 8000.0,
                    );
                    l * (1.0 - t).sqrt() + r * t.sqrt()
                })
                .collect::<Vec<_>>()
        };
        let incomplete = Cadence::analyze(a, Deck { bass: None, ..b }, plan, 8000, 1);
        assert!(incomplete.crossings.is_empty());
        let test = Cadence::analyze(a, b, plan, 8000, 1);
        let loose = joined(4.0, 2.5);
        let risk = test.loss(&loose);
        assert!(risk > 0.1, "{risk}");
        let trials = test.alternatives(&loose, 4.0);
        assert!(trials.iter().any(|&(center, width)| {
            let revised = test.loss(&joined(center, width));
            revised + 0.08 < risk && revised < test.loss(&zero) && width >= 0.145
        }));
        let late = kicks(3200, 32800);
        let entry = Cadence::analyze(a, Deck { pcm: &late, ..b }, plan, 8000, 1);
        let mut aligned = x.clone();
        aligned[32000..].copy_from_slice(&late[32000..]);
        assert!(entry.loss(&aligned) < 0.01, "{}", entry.loss(&aligned));
        assert!(entry.alternatives(&aligned, 4.0).is_empty());
        let steady = kicks(4000, 1600);
        for other in [&steady, &zero] {
            let same = Cadence::analyze(a, Deck { pcm: other, ..b }, plan, 8000, 1);
            assert!(same.alternatives(&loose, 4.0).is_empty());
            assert_eq!(same.loss(&loose), 0.0);
        }
        let locked = Cadence::analyze(
            a,
            b,
            Bridge {
                locked: true,
                ..plan
            },
            8000,
            1,
        );
        assert_eq!(locked.loss(&loose), 0.0);
    }

    #[test]
    fn distinguishes_a_double_accent_from_a_native_hit_or_constant_gain() {
        let tone: Vec<_> = (0..32000)
            .map(|i| (i as f32 * 0.15708).sin() * 0.2)
            .collect();
        let mut hit = tone.clone();
        for v in &mut hit[16000..16800] {
            *v *= 2.0;
        }
        let scaled: Vec<_> = hit.iter().map(|x| x * 0.76).collect();
        assert_eq!(excess_attack(&tone, &hit, &scaled, 8000, 1), 0.0);
        assert!(excess_attack(&tone, &tone, &hit, 8000, 1) > 0.1);
        assert_eq!(excess_attack(&tone, &tone, &tone, 8000, 1), 0.0);
    }

    #[test]
    fn rewards_one_clear_hit_over_two_close_hits_or_muting_both() {
        let n = 64000;
        let zero = vec![0.0; n];
        let kicks = |lag: usize| {
            let mut s = zero.clone();
            for i in (4000 + lag..n).step_by(4000) {
                for (j, v) in s[i..i + 480].iter_mut().enumerate() {
                    let t = j as f32 / 8000.0;
                    *v = 0.6 * (t * 440.0).sin() * (-42.0 * t).exp();
                }
            }
            s
        };
        let x = kicks(0);
        let y = kicks(520);
        let add = |y: &[f32]| {
            x.iter()
                .zip(y)
                .map(|(x, y)| (x + y) * 0.7)
                .collect::<Vec<_>>()
        };
        let mixed = add(&y);
        let a = Deck {
            pcm: &x,
            harmonic: &zero,
            vocals: &zero,
            bass: Some(&zero),
        };
        let b = Deck { pcm: &y, ..a };
        let plan = Bridge {
            length: 8.0,
            period: 0.5,
            cut: 4.0,
            width: 2.0,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: false,
            tempo: None,
        };
        let analysis = Doubles::analyze(a, b, plan, 8000, 1);
        assert!(analysis.loss(&mixed) > 0.25);
        assert!(analysis.loss(&x) < 0.015 && analysis.loss(&y) < 0.015);
        assert!(analysis.loss(&zero) > analysis.loss(&x));
        let (at, width) = analysis.transfer(4.0, 0.5, 8.0).unwrap();
        assert!(width >= 0.18 && (at - 4.0).abs() <= 0.5);
        let changed = x
            .iter()
            .zip(&y)
            .enumerate()
            .map(|(i, (x, y))| {
                let fade = smooth(at - width / 2.0, at + width / 2.0, i as f32 / 8000.0);
                x * (1.0 - fade) + y * fade
            })
            .collect::<Vec<_>>();
        assert!(analysis.loss(&changed) < 0.02);
        for lag in [0, 80, 2000] {
            let s = kicks(lag);
            assert!(Doubles::analyze(a, Deck { pcm: &s, ..a }, plan, 8000, 1)
                .0
                .is_empty());
        }
        let native = Deck { pcm: &mixed, ..a };
        assert!(Doubles::analyze(native, b, plan, 8000, 1).0.is_empty());
        assert!(Doubles::analyze(a, Deck { vocals: &y, ..b }, plan, 8000, 1)
            .0
            .is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_repeating_attacks_only_until_a_new_rhythm_arrives() {
        let silent = vec![0.0; 96000];
        let mut kick = silent.clone();
        for i in (0..kick.len()).step_by(4000) {
            kick[i..i + 160].fill(0.2);
        }
        let mut early = kick.clone();
        early[..72000].fill(0.0);
        let source = Deck {
            pcm: &kick,
            vocals: &silent,
            harmonic: &silent,
            bass: Some(&silent),
        };
        let plan = Bridge {
            length: 12.0,
            period: 0.5,
            cut: 6.0,
            width: 2.0,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: false,
            tempo: None,
        };
        let groove = Groove::analyze(
            source,
            Deck {
                pcm: &early,
                ..source
            },
            plan,
            8000,
            1,
        );
        assert!(groove.end > 8.85 && groove.end < 9.0);
        assert!(groove.loss(&silent) > groove.loss(&kick) + 0.15);
        assert_eq!(Groove::analyze(source, source, plan, 8000, 1).end, 0.0);
    }
}

pub(in crate::crossfade) fn competing_pulses(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    periods: [f32; 2],
    rate: u32,
    channels: usize,
) -> f32 {
    if !(1..=2).contains(&channels)
        || rate < 8000
        || periods.iter().any(|p| !(0.24..=0.95).contains(p))
    {
        return 0.0;
    }
    let [first, next] = periods;
    let next = [next * 0.5, next, next * 2.0]
        .into_iter()
        .min_by(|x, y| (x - first).abs().total_cmp(&(y - first).abs()))
        .unwrap();
    let drift = (first.recip() - next.recip()).abs();
    if drift < 0.025 {
        return 0.0;
    }
    let hop = rate as usize / 50 * channels;
    let count = a.pcm.len().min(b.pcm.len()).min(mix.len()) / hop;
    let dt = hop as f32 / (rate as usize * channels) as f32;
    let (Some(bass), Some(low)) = (a.bass, b.bass) else {
        return 0.0;
    };
    if count as f32 * dt < first * 8.0
        || [a.vocals, a.harmonic, bass, b.vocals, b.harmonic, low]
            .iter()
            .any(|s| s.len() < count * hop)
    {
        return 0.0;
    }
    let score = |melodic: bool| {
        let mut tracks = [Vec::with_capacity(count), Vec::with_capacity(count)];
        let stride = (rate as usize / 12000).max(1) * channels;
        for frame in 0..count {
            let start = frame * hop;
            let mut gram = [[0.0; 4]; 4];
            let mut projection = [0.0; 4];
            let mut power = 0.0;
            let mut n = 0.0;
            for i in (start..start + hop).step_by(stride) {
                for j in i..i + channels {
                    let mut x = a.pcm[j] - a.vocals[j] - a.harmonic[j];
                    if melodic {
                        x -= bass[j];
                    }
                    let y = if melodic {
                        b.harmonic[j]
                    } else {
                        b.pcm[j] - b.vocals[j] - low[j]
                    };
                    let sources = [x, y, a.pcm[j] - x, b.pcm[j] - y];
                    for k in 0..4 {
                        projection[k] += sources[k] * mix[j];
                        for l in 0..4 {
                            gram[k][l] += sources[k] * sources[l];
                        }
                    }
                    power += mix[j] * mix[j];
                    n += 1.0;
                }
            }
            let inverse = super::diction::fit(gram, n);
            for k in 0..2 {
                let gain = inverse[k]
                    .iter()
                    .zip(projection)
                    .map(|(x, y)| x * y)
                    .sum::<f32>();
                let share = gain * (gram[k][k] / (power + 0.00002 * n)).sqrt();
                tracks[k].push((
                    (gram[k][k] / n).sqrt(),
                    smooth(0.06, 0.28, gain) * smooth(0.12, 0.48, share),
                ));
            }
        }
        let extent = |track: &[(f32, f32)], period: f32| {
            let mut hits = Vec::new();
            let mut x = 0.0;
            let mut y = 0.0;
            let mut total = 0.0;
            for i in 3..track.len() - 3 {
                let (level, _) = track[i];
                if level < 0.035 || level <= track[i - 1].0 || level < track[i + 1].0 {
                    continue;
                }
                let prior = track[i - 3..i].iter().map(|p| p.0).sum::<f32>() / 3.0;
                let attack = smooth(1.35, 3.0, level / (prior + 0.004)) * smooth(0.03, 0.09, level);
                if attack < 0.12 {
                    continue;
                }
                let t = i as f32 * dt;
                let angle = std::f32::consts::TAU * 2.0 * t / period;
                x += angle.cos() * attack;
                y += angle.sin() * attack;
                total += attack;
                let audible = track[i - 1..i + 3].iter().map(|p| p.1).sum::<f32>() / 4.0;
                if audible * attack > 0.15 {
                    hits.push(t);
                }
            }
            if hits.len() < 3 || total < 2.0 {
                return None;
            }
            let strength = smooth(0.38, 0.76, x.hypot(y) / total);
            Some((hits, strength))
        };
        let (Some((left, ca)), Some((right, cb))) =
            (extent(&tracks[0], first), extent(&tracks[1], next))
        else {
            return 0.0;
        };
        let start = left[0].max(right[0]);
        let end = left[left.len() - 1].min(right[right.len() - 1]);
        let overlap = end - start;
        if [&left, &right].iter().any(|hits| {
            hits.iter()
                .filter(|&&t| t >= start - first * 0.25 && t <= end + first * 0.25)
                .count()
                < 2
        }) {
            return 0.0;
        }
        0.60 * ca * cb * smooth(1.8, 5.0, overlap / first) * smooth(0.12, 0.42, overlap * drift)
    };
    score(false).max(score(true))
}

pub(in crate::crossfade) fn continuity(
    pcm: &[f32],
    plan: Bridge,
    rate: u32,
    channels: usize,
    meter: usize,
) -> f32 {
    let bar = meter.max(2) as f32 * plan.period;
    if !plan.locked
        || plan.clash
        || !(0.25..=0.90).contains(&plan.period)
        || plan.length < 3.0 * bar
        || channels == 0
        || channels > 2
    {
        return 0.0;
    }
    let block = (rate as usize / 100).max(1);
    let alpha = 1.0 - (-std::f32::consts::TAU * 160.0 / rate as f32).exp();
    let mut low = [0.0; 2];
    let mut envelope = Vec::new();
    for frame in pcm
        .chunks_exact(block * channels)
        .take((plan.length * rate as f32 / block as f32) as usize)
    {
        let mut energy = 0.0;
        for (i, &v) in frame.iter().enumerate() {
            let state = &mut low[i % channels];
            *state += alpha * (v - *state);
            energy += *state * *state;
        }
        envelope.push((energy / frame.len() as f32).sqrt());
    }
    let mut vectors = [[0.0; 3]; 2];
    let mut hits = [0; 2];
    let mut last = -1.0;
    let mut strength = 0.0;
    for i in 5..envelope.len().saturating_sub(2) {
        let t = i as f32 * block as f32 / rate as f32;
        let level = envelope[i];
        let before = envelope[i - 5..i - 2].iter().sum::<f32>() / 3.0;
        let attack = (level - before).max(0.0);
        if t - last < 0.24 * plan.period
            || attack < 0.012
            || level < before * 1.35
            || envelope[i - 1] > level
            || envelope[i + 1] >= level
        {
            continue;
        }
        last = t;
        let phase = plan.tempo.map_or(t, |c| c.media_time(t)) / plan.period;
        let (sin, cos) = (phase * std::f32::consts::TAU).sin_cos();
        let k = usize::from(t >= plan.length * 0.5);
        let weight = attack.min(0.18).powi(2);
        vectors[k][0] += cos * weight;
        vectors[k][1] += sin * weight;
        vectors[k][2] += weight;
        strength += weight;
        hits[k] += 1;
    }
    let [a, b] = vectors;
    if hits[0].min(hits[1]) < meter.max(3) {
        return 0.0;
    }
    let coherent = (a[0] * b[0] + a[1] * b[1]) / (a[2] * b[2] + 1.0e-12);
    smooth(0.06, 0.54, coherent)
        * smooth(0.001, 0.009, strength * plan.period / plan.length)
        * smooth(2.0, 5.0, plan.length / bar)
}

#[cfg(test)]
mod pulse_tests {
    use super::*;
    #[test]
    fn drifting_riffs_need_two_audible_patterns_over_several_beats() {
        let n = 8000 * 9;
        let z = vec![0.0; n];
        let train = |period: usize, f: f32| {
            (0..n)
                .map(|i| {
                    let at = i % period;
                    if at < 1120 {
                        0.25 * (i as f32 * f).sin()
                    } else {
                        0.0
                    }
                })
                .collect::<Vec<_>>()
        };
        let left = train(4000, 0.071);
        let right = train(4400, 0.45);
        let a = Deck {
            pcm: &left,
            harmonic: &z,
            vocals: &z,
            bass: Some(&left),
        };
        let b = Deck {
            pcm: &right,
            harmonic: &right,
            vocals: &z,
            bass: Some(&z),
        };
        let sum: Vec<_> = left.iter().zip(&right).map(|(x, y)| x + y).collect();
        let cut: Vec<_> = (0..n)
            .map(|i| if i < 32000 { left[i] } else { right[i] })
            .collect();
        let cost = |mix: &[f32], p| competing_pulses(a, b, mix, [0.5, p], 8000, 1);
        assert!(cost(&sum, 0.55) > 0.42);
        assert_eq!(cost(&sum, 0.25), 0.0);
        assert_eq!(cost(&sum, 0.5), 0.0);
        assert_eq!(cost(&cut, 0.55), 0.0);
        assert_eq!(cost(&right, 0.55), 0.0);
    }

    #[test]
    fn rhythm_needs_the_same_pulse_on_both_sides_of_the_handoff() {
        let bridge = Bridge {
            length: 12.0,
            cut: 6.0,
            width: 4.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: true,
            tempo: None,
        };
        let score = |shift: usize, drop: bool| {
            let audio = (0..12 * 8000)
                .map(|i| {
                    let t = if i < 48000 { i } else { i + shift };
                    let n = t % 4000;
                    if n < 560 && (!drop || i < 48000) {
                        0.4 * (std::f32::consts::TAU * n as f32 * 80.0 / 8000.0).sin()
                    } else {
                        0.0
                    }
                })
                .collect::<Vec<_>>();
            continuity(&audio, bridge, 8000, 1, 4)
        };
        assert!(score(0, false) > 0.9);
        assert!(score(2000, false) < 0.01);
        assert!(score(0, true) < 0.01);
    }
}

pub(in crate::crossfade) fn vocal_over_beat(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    plan: Bridge,
    rate: u32,
    channels: usize,
) -> f32 {
    let Some(bass) = a.bass else {
        return 0.0;
    };
    if !plan.locked
        || plan.clash
        || plan.length < 12.0 * plan.period
        || plan.period < 0.24
        || plan
            .tempo
            .is_some_and(|t| (t.end_ratio - 1.0).abs() > 0.075)
    {
        return 0.0;
    }
    let frames = rate as f32 * channels as f32;
    let step = ((rate as f32 * plan.period * 0.25).round() as usize).max(1) * channels;
    let mut scores = Vec::new();
    for start in (0..a.pcm.len()).step_by(step) {
        let end = (start + step).min(a.pcm.len());
        let mut gram = [[0.0; 4]; 4];
        let mut dot = [0.0; 4];
        let mut n = 0.0;
        for i in (start..end).step_by((rate as usize / 10000).max(1) * channels + 1) {
            let drum = a.pcm[i] - a.vocals[i] - a.harmonic[i] - bass[i];
            let signals = [drum, b.vocals[i], a.pcm[i] - drum, b.pcm[i] - b.vocals[i]];
            for j in 0..4 {
                dot[j] += signals[j] * mix[i];
                for k in 0..4 {
                    gram[j][k] += signals[j] * signals[k];
                }
            }
            n += 1.0;
        }
        let [drums, voice] = super::diction::fit(gram, n).map(|p| {
            p.iter()
                .zip(dot)
                .map(|(x, y)| x * y)
                .sum::<f32>()
                .clamp(0.0, 1.0)
        });
        let support =
            smooth(0.025, 0.065, drums * (gram[0][0] / n).sqrt()) * smooth(0.20, 0.60, drums);
        let singing =
            smooth(0.017, 0.055, voice * (gram[1][1] / n).sqrt()) * smooth(0.24, 0.62, voice);
        let exposed = smooth(
            0.15,
            0.70,
            gram[1][1] / (gram[1][1] + gram[3][3] + n * 1.0e-5),
        );
        scores.push((support, singing * exposed));
    }
    let mut span = 0.0;
    let mut best = 0.0_f32;
    let mut rest = 0;
    for s in scores.as_chunks::<4>().0 {
        let drum = s.iter().map(|x| x.0).fold(0.0, f32::max);
        let voice = s.iter().map(|x| x.1).sum::<f32>() * 0.25;
        let strength = drum * smooth(0.08, 0.45, voice);
        if strength > 0.14 {
            span += strength * 4.0 * step as f32 / frames / plan.period;
            rest = 0;
            best = best.max(span);
        } else {
            rest += 1;
            if rest > 2 {
                span = 0.0;
            }
        }
    }
    smooth(3.0, 10.0, best)
}

pub(in crate::crossfade) fn handoff_cost(deficit: f32, competing: f32, remaining: f32) -> f32 {
    let resolved = (competing - remaining).max(0.0);
    (0.45 * deficit - resolved).max(0.0)
}

pub(in crate::crossfade) fn blend_deficit(
    a: &[f32],
    b: &[f32],
    mix: &[f32],
    plan: Bridge,
    rate: u32,
    channels: usize,
) -> f32 {
    if plan.clash || plan.length < plan.period * 8.0 || !(0.24..=0.95).contains(&plan.period) {
        return 0.0;
    }
    let step = (rate as f32 * plan.period * 0.25).round() as usize * channels;
    let stride = (rate as usize / 12000).max(1) * channels;
    let mut available = 0.0;
    let mut held = 0.0;
    let mut best = 0.0_f32;
    let mut space = 0.0_f32;
    let mut interruption = 0;
    for start in (0..a.len()).step_by(step) {
        let end = (start + step).min(a.len());
        let mut xx = 0.0;
        let mut yy = 0.0;
        let mut zz = 0.0;
        let mut xy = 0.0;
        let mut xz = 0.0;
        let mut yz = 0.0;
        let mut n = 0.0;
        for frame in (start..end).step_by(stride) {
            for i in frame..frame + channels {
                let (x, y, z) = (a[i], b[i], mix[i]);
                xx += x * x;
                yy += y * y;
                zz += z * z;
                xy += x * y;
                xz += x * z;
                yz += y * z;
                n += 1.0;
            }
        }
        let floor = n * 0.000025;
        let det = (xx * yy - xy * xy).max(0.0);
        let clear = smooth(0.5, 0.95, det / ((xx + floor) * (yy + floor)));
        let scale = ((zz + floor) * det).sqrt().max(1.0e-8);
        let left = (xz * yy - yz * xy) / (scale * yy.sqrt()).max(1.0e-8);
        let right = (yz * xx - xz * xy) / (scale * xx.sqrt()).max(1.0e-8);
        let overlap = clear * smooth(0.12, 0.40, left.min(right));
        available = if clear > 0.25 {
            available + 0.25 * clear
        } else {
            0.0
        };
        space = space.max(available);
        if overlap > 0.1 {
            held += 0.25 * overlap;
            best = best.max(held);
            interruption = 0;
        } else {
            interruption += 1;
            if interruption > 2 {
                held = 0.0;
            }
        }
    }
    smooth(4.0, 8.0, space) * (1.0 - smooth(1.0, 4.0, best))
}

pub(in crate::crossfade) fn outgoing_phrase(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    plan: Bridge,
    rate: u32,
    channels: usize,
) -> f32 {
    if !plan.locked
        || plan.clash
        || plan.length < plan.period * 16.0
        || !(0.24..=0.95).contains(&plan.period)
        || a.bass.is_none()
        || b.bass.is_none()
    {
        return 0.0;
    }
    let step = (rate as f32 * plan.period * 0.5).round() as usize * channels;
    let stride = (rate as usize / 12000).max(1) * channels;
    let mut halves = Vec::new();
    for start in (0..a.pcm.len()).step_by(step) {
        let end = (start + step).min(a.pcm.len());
        let mut gram = [[0.0; 4]; 4];
        let mut dot = [0.0; 4];
        let mut n = 0.0;
        let mut power = 0.0;
        for frame in (start..end).step_by(stride) {
            for i in frame..frame + channels {
                let v = [
                    a.vocals[i],
                    b.pcm[i] - b.vocals[i],
                    a.pcm[i] - a.vocals[i],
                    b.vocals[i],
                ];
                for j in 0..4 {
                    dot[j] += v[j] * mix[i];
                    for k in 0..4 {
                        gram[j][k] += v[j] * v[k];
                    }
                }
                power += mix[i] * mix[i];
                n += 1.0;
            }
        }
        let [voice, music] = super::diction::fit(gram, n).map(|p| {
            p.iter()
                .zip(dot)
                .map(|(x, y)| x * y)
                .sum::<f32>()
                .clamp(0.0, 1.0)
        });
        let independence = 1.0 - gram[0][1].powi(2) / (gram[0][0] * gram[1][1] + 1.0e-9);
        let backing = gram[1][1] / (gram[1][1] + gram[3][3] + n * 0.00002);
        let heard = |gain: f32, energy: f32| {
            smooth(0.15, 0.54, gain)
                * smooth(0.075, 0.25, gain * (energy / (power + n * 0.00075)).sqrt())
        };
        let t = start as f32 / (rate as f32 * channels as f32);
        let shift = plan.tempo.map_or(0.0, |c| {
            ((c.media_time(t + 0.1) - c.media_time(t)) * 10.0 - 1.0).abs()
        });
        let lead = heard(voice, gram[0][0]) * (1.0 - smooth(0.055, 0.105, shift));
        let support = heard(music, gram[1][1]) * smooth(0.70, 0.98, backing);
        halves.push((lead, support, smooth(0.6, 0.95, independence)));
    }
    let mut best = 0.0_f32;
    for phrase in halves.windows(16) {
        let mut beats = 0.0;
        let mut simultaneous = 0.0;
        for [a, b] in phrase.as_chunks::<2>().0 {
            let voice = a.0.max(b.0);
            let backing = a.1.max(b.1);
            beats += voice.min(backing);
            simultaneous += (a.0.min(a.1) * a.2).max(b.0.min(b.1) * b.2);
        }
        best = best.max(smooth(2.0, 6.0, beats) * smooth(1.0, 4.0, simultaneous));
    }
    best
}

#[cfg(test)]
mod duet_tests {
    use super::*;
    #[test]
    fn short_handoffs_only_get_credit_for_resolving_a_collision() {
        let short = handoff_cost(1.0, 0.0, 0.0);
        assert!(short > 0.0);
        assert_eq!(handoff_cost(1.0, 0.75, 0.75), short);
        assert_eq!(handoff_cost(1.0, 0.75, 0.08), 0.0);
        assert!(handoff_cost(1.0, 0.75, 0.60) < short);
        assert_eq!(handoff_cost(0.0, 0.0, 0.7), 0.0);
    }

    #[test]
    fn distinguishes_a_short_cut_from_a_real_overlap_and_a_sparse_intro() {
        let plan = Bridge {
            length: 8.0,
            cut: 4.0,
            width: 4.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: true,
            tempo: None,
        };
        let a: Vec<_> = (0..64000).map(|i| (i as f32 * 0.31).sin() * 0.1).collect();
        let b: Vec<_> = (0..64000).map(|i| (i as f32 * 0.79).sin() * 0.12).collect();
        let mix = |width: f32| {
            a.iter()
                .zip(&b)
                .enumerate()
                .map(|(i, (&x, &y))| {
                    let gain = ((i as f32 / 8000.0 - 4.0) / width + 0.5).clamp(0.0, 1.0);
                    x * (1.0 - gain) + y * gain
                })
                .collect::<Vec<_>>()
        };
        let loss = |x: &[f32], y: &[f32], pcm: &[f32]| blend_deficit(x, y, pcm, plan, 8000, 1);
        assert!(loss(&a, &b, &mix(0.5)) > 0.95);
        assert!(loss(&a, &b, &mix(5.0)) < 0.05);
        assert_eq!(loss(&a, &a, &a), 0.0);
        assert_eq!(loss(&a, &vec![0.0; a.len()], &a), 0.0);
    }

    #[test]
    fn checks_the_render_for_an_incoming_singer_over_the_previous_drum_pattern() {
        let rate = 8000;
        let kick: Vec<_> = (0..rate * 8)
            .map(|i| {
                if i % 4000 < 1200 {
                    0.25 * (i as f32 * 0.08).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let voice: Vec<_> = (0..rate * 8)
            .map(|i| 0.19 * (i as f32 * 0.21).cos())
            .collect();
        let zeros = vec![0.0; rate * 8];
        let a = Deck {
            pcm: &kick,
            vocals: &zeros,
            bass: Some(&zeros),
            harmonic: &zeros,
        };
        let b = Deck {
            pcm: &voice,
            vocals: &voice,
            ..a
        };
        let mix: Vec<_> = kick.iter().zip(&voice).map(|(x, y)| x + y).collect();
        let bridge = Bridge {
            length: 8.0,
            cut: 4.0,
            width: 2.0,
            period: 0.5,
            style: super::super::Style::BeatFade,
            clash: false,
            locked: true,
            tempo: None,
        };
        let overlay = |pcm: &[f32], plan| outgoing_phrase(b, a, pcm, plan, rate as u32, 1);
        assert!(overlay(&mix, bridge) > 0.9);
        assert_eq!(overlay(&voice, bridge), 0.0);
        assert_eq!(overlay(&kick, bridge), 0.0);
        assert_eq!(
            overlay(
                &mix,
                Bridge {
                    locked: false,
                    ..bridge
                }
            ),
            0.0
        );
        assert_eq!(
            overlay(
                &mix,
                Bridge {
                    clash: true,
                    ..bridge
                }
            ),
            0.0
        );
        assert_eq!(outgoing_phrase(b, b, &mix, bridge, rate as u32, 1), 0.0);
        let score = |pcm: &[f32], plan| vocal_over_beat(a, b, pcm, plan, rate as u32, 1);
        assert!(score(&mix, bridge) > 0.9);
        assert_eq!(score(&kick, bridge), 0.0);
        assert_eq!(score(&voice, bridge), 0.0);
        assert_eq!(
            score(
                &mix,
                Bridge {
                    clash: true,
                    ..bridge
                }
            ),
            0.0
        );
    }
}
