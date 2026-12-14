use super::{activity, smooth, Deck};

#[derive(Clone, Copy, Debug)]
pub(in crate::crossfade) struct Cut {
    pub at: f32,
    pub width: f32,
}

struct Speech {
    strength: Vec<f32>,
    attacks: Vec<f32>,
}

impl Speech {
    fn new(deck: Deck<'_>, rate: u32, channels: usize, hop: usize) -> Self {
        let probability = activity::detect(deck, rate, channels);
        let mut strength = Vec::new();
        let mut attacks = Vec::new();
        let mut slow = 0.0_f32;
        for (i, (voice, mix)) in deck
            .vocals
            .chunks(hop)
            .zip(deck.pcm.chunks(hop))
            .enumerate()
        {
            let at = i * hop / ((rate as usize / 25) * channels);
            let p = probability[at.min(probability.len() - 1)];
            let mut voice_power = 0.0;
            let mut bed_power = 0.0;
            let mut high = 0.0;
            for (j, (&v, &s)) in voice.iter().zip(mix).enumerate() {
                voice_power += v * v;
                bed_power += (s - v).powi(2);
                if j >= channels {
                    high += (v - voice[j - channels]).powi(2);
                }
            }
            let floor = voice.len() as f32 * 0.000016;
            let heard = (voice_power / (voice_power + 0.045 * bed_power + floor)).sqrt();
            let detail = ((voice_power + 3.0 * high) / voice.len() as f32).sqrt();
            let attack = smooth(1.25, 3.5, detail / (slow + 0.002));
            let confidence = (heard * p).sqrt();
            strength.push(confidence);
            attacks.push(confidence * attack);
            slow += (detail - slow) * 0.16;
        }
        Self { strength, attacks }
    }

    fn break_cost(&self, i: usize, width: usize, incoming: bool) -> f32 {
        let direction = if incoming { -1 } else { 1 };
        let average = |from: isize, end: isize| {
            let mut sum = 0.0;
            for k in from..end {
                let j = i
                    .saturating_add_signed(k * direction)
                    .min(self.strength.len() - 1);
                sum += self.strength[j];
            }
            sum / (end - from) as f32
        };
        let half = (width / 2) as isize;
        let edge = average(-half, half);
        let visible = average(-24, -4);
        let hidden = average(4, 24);
        let attack = self.attacks[i - width / 2..=i + width / 2]
            .iter()
            .copied()
            .fold(0.0, f32::max);
        0.7 * edge + 0.65 * hidden.min(visible) + 0.42 * attack - 0.28 * (visible - hidden).max(0.0)
    }
}

pub(in crate::crossfade) fn exposed_intro(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    rate: u32,
    channels: usize,
) -> Option<(f32, Option<f32>)> {
    let hop = rate as usize / 20 * channels;
    let n = a.pcm.len().min(b.pcm.len()).min(mix.len()) / hop;
    if n < 72 {
        return None;
    }
    let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
    let span = |i: usize, k: usize| i * hop..(i + k) * hop;
    let levels: Vec<_> = b.pcm.chunks_exact(hop).take(48).map(power).collect();
    let peak = levels.iter().copied().fold(0.0, f32::max);
    if peak < 0.0007
        || power(&b.pcm[span(0, 7)]) > 0.002 * peak
        || power(&b.vocals[span(0, 48)]) > peak * 0.002
    {
        return None;
    }
    let first = levels
        .windows(3)
        .position(|w| w.iter().sum::<f32>() > 0.08 * peak)?;
    if !(7..=37).contains(&first) {
        return None;
    }
    let bass = b.bass?;
    let dot =
        |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32;
    let mut total = 0.0;
    let mut lost = 0.0;
    let mut residual = 0.0;
    let mut signal = 0.0;
    for (i, &yy) in levels.iter().enumerate().skip(first) {
        if yy < 0.018 * peak {
            continue;
        }
        let r = span(i, 1);
        let y = &b.pcm[r.clone()];
        let body = y
            .iter()
            .zip(&bass[r.clone()])
            .zip(&b.harmonic[r.clone()])
            .map(|((v, low), music)| (v - low - music).powi(2))
            .sum::<f32>()
            / hop as f32;
        residual += body;
        signal += yy;
        if body > 0.12 * yy {
            continue;
        }
        let x = &a.pcm[r.clone()];
        let z = &mix[r];
        let leak = dot(x, y) / (power(x) + 1e-8);
        let unique = yy - leak * dot(x, y);
        if unique < 0.65 * yy {
            continue;
        }
        let gain = (dot(y, z) - leak * dot(x, z)) / (unique + 1e-8);
        let share = gain * (unique / (power(z) + 1e-8)).sqrt();
        let weight = (yy / peak).sqrt();
        let heard = smooth(0.04, 0.45, share) * smooth(0.08, 0.52, gain);
        total += weight;
        lost += weight * (1.0 - heard);
    }
    if total < 2.0 || residual > 0.12 * signal {
        return None;
    }
    let loss = lost / total;
    let max_shift = n.saturating_sub(82).min(n * 2 / 5);
    let shift = (12..=max_shift).find(|&delay| {
        let start = delay + first;
        let size = (n - start).min(16);
        let lead = power(&b.pcm[span(first, size)]);
        power(&a.pcm[span(start, size)]) < lead * 0.50
            && power(&a.vocals[span(start, size)]) < lead * 0.15
            && power(&a.pcm[(start + size) * hop..n * hop]) < lead * 0.32
    });
    Some((
        loss,
        shift.map(|i| i as f32 * hop as f32 / (rate as usize * channels) as f32),
    ))
}

pub(in crate::crossfade) fn bass_answer(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    rate: u32,
    channels: usize,
) -> Option<Vec<f32>> {
    let hop = rate as usize / 20 * channels;
    let (bass, old) = (b.bass?, a.bass?);
    let signal = 48 * hop;
    let end = 60 * hop;
    if end > bass.len().min(old.len()).min(mix.len()) {
        return None;
    }
    let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
    let level = power(&bass[..signal]);
    if level < 0.00015
        || level < 0.80 * power(&b.pcm[..signal])
        || power(&old[hop * 18..signal]) > 0.065 * level
        || power(&a.harmonic[hop * 18..signal]) > 0.12 * level
        || power(&b.vocals[..end]) > 0.008 * level
    {
        return None;
    }
    let mut gain = [0.0; 61];
    for (i, g) in gain[..60].iter_mut().enumerate() {
        let span = i.saturating_sub(2) * hop..(i + 3).min(60) * hop;
        let x = &bass[span.clone()];
        let z = &mix[span.clone()];
        let prior = &old[span];
        let energy = power(x);
        let room = 1.0 - smooth(0.06, 0.28, power(prior) / (energy + 0.00001));
        let present = x.iter().zip(z).map(|(x, z)| x * z).sum::<f32>()
            / (x.len() as f32 * (energy + 0.000001));
        let target = (0.72 * (power(z) / (energy + 0.00001)).sqrt()).clamp(0.26, 0.59);
        *g = room * (target - present.max(0.0)).max(0.0);
    }
    for _ in 0..4 {
        let original = gain;
        for i in 1..60 {
            gain[i] = 0.25 * (original[i - 1] + 2.0 * original[i] + original[i + 1]);
        }
    }
    let mut trial = mix.to_vec();
    for (i, frame) in trial[..end].chunks_exact_mut(channels).enumerate() {
        let index = i * channels / hop;
        let pos = (i * channels % hop) as f32 / hop as f32;
        let blend = gain[index] + (gain[index + 1] - gain[index]) * pos;
        let t = i as f32 / rate as f32;
        let depth = blend * smooth(0.0, 0.56, t) * (1.0 - smooth(2.40, 2.98, t));
        for (c, sample) in frame.iter_mut().enumerate() {
            *sample += depth * bass[i * channels + c];
            if sample.abs() > crate::crossfade::advanced::PEAK_CEILING {
                return None;
            }
        }
    }
    Some(trial)
}

pub(in crate::crossfade) fn acoustic_pickup(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    rate: u32,
    channels: usize,
    strength: f32,
) -> Option<Vec<f32>> {
    if rate < 8000 || !(1..=2).contains(&channels) {
        return None;
    }
    let hop = rate as usize / 20 * channels;
    let end = 84 * hop;
    let bass = b.bass?;
    if [a.pcm, b.pcm, a.vocals, b.vocals, a.bass?, bass, mix]
        .iter()
        .any(|s| s.len() < end)
    {
        return None;
    }
    let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
    let window = 48 * hop;
    let level = power(&bass[..window]);
    let outgoing = power(&a.pcm[..window]);
    if level < 0.00015
        || level < 0.80 * power(&b.pcm[..window])
        || outgoing > level * 0.15
        || power(&a.pcm[window..end]) > level * 0.05
        || power(&a.bass?[..window]) > level * 0.005
        || power(&a.vocals[..end]) + power(&b.vocals[..end]) > level * 0.003
        || power(&b.pcm[..6 * hop]) > level * 0.001
    {
        return None;
    }
    let peak = bass[..window]
        .chunks_exact(hop)
        .map(power)
        .fold(0.0_f32, f32::max);
    let at = bass[..window]
        .chunks_exact(hop)
        .position(|w| power(w) > peak * 0.34)?;
    if !(12..=42).contains(&at) {
        return None;
    }
    let accent = at as f32 * hop as f32 / (rate as usize * channels) as f32;
    let gain = strength * (outgoing / level).sqrt().clamp(0.19, 0.42);
    let mut trial = mix.to_vec();
    for (i, frame) in trial[..end].chunks_exact_mut(channels).enumerate() {
        let t = i as f32 / rate as f32;
        let old = 1.0 - smooth(accent * 0.42, accent + 1.4, t);
        let new = smooth(0.03, 0.38, t) * (gain + (1.0 - gain) * smooth(accent, accent + 2.35, t));
        let splice = smooth(2.6, 4.15, t);
        for (c, z) in frame.iter_mut().enumerate() {
            let k = i * channels + c;
            *z = (*z) * splice + (1.0 - splice) * (old * a.pcm[k] + new * b.pcm[k]);
            if z.abs() > crate::crossfade::advanced::PEAK_CEILING {
                return None;
            }
        }
    }
    Some(trial)
}

pub(in crate::crossfade) fn soft_attack(
    a: Deck<'_>,
    b: Deck<'_>,
    mix: &[f32],
    rate: u32,
    channels: usize,
) -> Option<(f32, Option<f32>)> {
    if !(1..=2).contains(&channels) || rate < 8000 {
        return None;
    }
    let hop = rate as usize / 20 * channels;
    let n = a.pcm.len().min(b.pcm.len()).min(mix.len()) / hop;
    let count = 90 * hop;
    if n < 90
        || a.vocals.len() < n * hop
        || [b.vocals, b.bass?, b.harmonic]
            .iter()
            .any(|s| s.len() < count)
    {
        return None;
    }
    let dot =
        |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32;
    let power = |x: &[f32]| dot(x, x);
    let music = power(&b.pcm[..count]);
    if !(0.00006..0.0036).contains(&music)
        || power(&b.vocals[..count]) > music * 0.017
        || power(&b.bass?[..count]) > music * 0.03
        || power(&b.harmonic[..count]) < music * 0.80
        || power(&b.pcm[..hop * 8]) < music * 0.045
    {
        return None;
    }
    let percussion = b.pcm[..count]
        .iter()
        .zip(b.harmonic)
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f32>()
        / count as f32;
    if percussion > music * 0.07 {
        return None;
    }
    let levels: Vec<_> = b.pcm[..count].chunks_exact(hop).map(power).collect();
    let peak = levels
        .windows(4)
        .map(|w| w.iter().sum::<f32>() * 0.25)
        .fold(0.0, f32::max);
    let accent = levels
        .windows(4)
        .position(|w| w.iter().sum::<f32>() > peak * 1.6)?;
    if !(24..=73).contains(&accent)
        || peak < 2.2 * music
        || levels[accent - 10..accent].iter().sum::<f32>() > 1.2 * peak
    {
        return None;
    }
    let mut heard = 0.0;
    let mut weight = 0.0;
    for (i, &yy) in levels.iter().enumerate() {
        if yy < 0.03 * music {
            continue;
        }
        let r = i * hop..(i + 1) * hop;
        let x = &a.pcm[r.clone()];
        let y = &b.pcm[r.clone()];
        let z = &mix[r];
        let xy = dot(x, y);
        let spill = xy / (power(x) + 1e-10);
        let independent = yy - spill * xy;
        if independent < 0.7 * yy {
            continue;
        }
        let gain = (dot(y, z) - spill * dot(x, z)) / independent;
        let fraction = gain * (independent / (power(z) + 1e-10)).sqrt();
        let importance = yy.sqrt();
        heard += importance * smooth(0.045, 0.42, fraction) * smooth(0.12, 0.65, gain);
        weight += importance;
    }
    if weight < 0.05 {
        return None;
    }
    let loss = 1.0 - heard / weight;
    let end = a
        .pcm
        .chunks_exact(hop)
        .take(n)
        .rposition(|w| power(w) > music * 1.6)?
        + 1;
    let shift = end.saturating_sub(accent + 3);
    let delay = if loss > 0.38
        && shift >= 24
        && n >= shift + 44
        && n >= end + 5
        && power(&a.pcm[(end - 8) * hop..end * hop]) > music * 3.0
        && power(&a.pcm[end * hop..n * hop]) < 0.35 * music
        && power(&a.vocals[shift * hop..n * hop]) < music * 0.20
    {
        Some(shift as f32 * hop as f32 / (rate as usize * channels) as f32)
    } else {
        None
    };
    Some((loss, delay))
}

pub(in crate::crossfade) fn decay_entry(
    left: Deck<'_>,
    right: Deck<'_>,
    rate: u32,
    channels: usize,
) -> Option<f32> {
    if left.bass.is_none() || right.bass.is_none() || !(1..=2).contains(&channels) || rate < 8000 {
        return None;
    }
    let hop = rate as usize / 20 * channels;
    let n = left.pcm.len().min(right.pcm.len()) / hop;
    if n < 65 {
        return None;
    }
    let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
    let head = |s: &[f32]| rms(&s[..hop * 32]);
    let first = head(right.pcm);
    if first < 0.045
        || rms(&right.pcm[..hop * 4]) < 0.47 * first
        || head(right.harmonic) < 0.72 * first
        || head(right.vocals) > 0.09 * first
        || head(right.bass?) > 0.44 * first
    {
        return None;
    }
    let levels: Vec<_> = left
        .pcm
        .chunks_exact(hop)
        .zip(left.vocals.chunks_exact(hop))
        .take(n)
        .map(|(pcm, voice)| {
            let other = pcm
                .iter()
                .zip(voice)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>();
            (rms(voice), (other / hop as f32).sqrt())
        })
        .collect();
    let end = levels
        .iter()
        .rposition(|&(v, bed)| bed > (v * 0.38).max(0.012))
        .map_or(0, |i| i + 1);
    if end + 60 > n {
        return None;
    }
    let tail = &levels[end..];
    let level = |from: usize, len: usize| {
        (tail[from..from + len]
            .iter()
            .map(|p| p.0 * p.0)
            .sum::<f32>()
            / len as f32)
            .sqrt()
    };
    let peak = level(0, 5);
    if peak < 0.045
        || peak < 0.23 * first
        || peak > 2.7 * first
        || level(5, 6) < 0.28 * peak
        || level(16, 5) > 0.77 * peak
        || level(36, 10) > 0.38 * peak
        || tail[48..].iter().any(|&(v, bed)| v.max(bed) > 0.24 * peak)
    {
        return None;
    }
    let mut previous = peak;
    for i in (4..40).step_by(4) {
        let next = level(i, 4);
        if next > previous * 1.28 + 0.055 * peak {
            return None;
        }
        previous = next;
    }
    Some(end as f32 * hop as f32 / (rate as usize * channels) as f32)
}

pub(super) fn over_decay(
    left: Deck<'_>,
    right: Deck<'_>,
    rate: u32,
    channels: usize,
    attack: f32,
) -> Vec<f32> {
    let mut out = left.pcm.to_vec();
    let end = (out.len() / channels) as f32 / rate as f32;
    let onset = (rate as usize / 4 * channels).min(out.len());
    let power = |data: &[f32]| data[..onset].iter().map(|x| x * x).sum::<f32>();
    let ratio = (power(left.vocals) / (power(right.pcm) + 1e-6)).sqrt();
    let duck = 0.32 * smooth(0.25, 1.2, ratio);
    for (i, block) in out.chunks_exact_mut(channels).enumerate() {
        let t = i as f32 / rate as f32;
        let entering = smooth(0.0, attack, t);
        let release = 1.0 - smooth(end - 1.65, end - 0.20, t);
        let focus = 1.0 - duck * (1.0 - smooth(0.20, 1.4, t));
        for (c, sample) in block.iter_mut().enumerate() {
            let j = i * channels + c;
            let voice = left.vocals[j];
            let bed = *sample - voice;
            *sample = voice * release + bed * (1.0 - entering) + right.pcm[j] * entering * focus;
        }
    }
    out
}

pub(super) fn final_solo(
    left: Deck<'_>,
    right: Deck<'_>,
    rate: u32,
    channels: usize,
    length: f32,
) -> Option<(f32, Cut)> {
    if length < 3.0
        || left.bass.is_none()
        || right.bass.is_none()
        || rate < 8000
        || !(1..=2).contains(&channels)
    {
        return None;
    }
    let hop = rate as usize / 25 * channels;
    let dt = hop as f32 / (rate as usize * channels) as f32;
    let count = (length / dt).floor() as usize;
    let levels: Vec<_> = left
        .vocals
        .chunks_exact(hop)
        .zip(left.pcm.chunks_exact(hop))
        .take(count)
        .map(|(voice, pcm)| {
            let voice_power = voice.iter().map(|x| x * x).sum::<f32>();
            let bed = pcm
                .iter()
                .zip(voice)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>();
            (
                (voice_power / hop as f32).sqrt(),
                voice_power / (voice_power + bed + 0.0001),
            )
        })
        .collect();
    let n = levels.len();
    let peak = levels[n / 2..].iter().map(|p| p.0).fold(0.0, f32::max);
    if peak < 0.025 {
        return None;
    }
    let threshold = (0.17 * peak).max(0.009);
    let last = levels
        .iter()
        .rposition(|&(v, share)| v > threshold && share > 0.58)?;
    if last < n * 3 / 5 || last + 5 >= n {
        return None;
    }
    let first = last.saturating_sub(42);
    let exposed = &levels[first..=last];
    if exposed
        .iter()
        .filter(|&&(v, share)| v > threshold && share > 0.72)
        .count()
        < 15
    {
        return None;
    }
    let a = activity::detect(left, rate, channels);
    let b = activity::detect(right, rate, channels);
    let audible: Vec<_> = a
        .iter()
        .zip(&levels)
        .map(|(&probability, &(level, _))| {
            probability * smooth(0.06 * threshold, 0.32 * threshold, level)
        })
        .collect();
    let (begin, end) = activity::last_line(&audible)?;
    let sounded = (last + 1) as f32 * dt;
    if begin > sounded - 0.45 || end < sounded - 0.28 || end > sounded + 0.65 {
        return None;
    }
    if b.iter()
        .take((last + 8).min(b.len()))
        .filter(|&&v| v > 0.46)
        .count()
        >= 4
    {
        return None;
    }
    if levels[last + 1..]
        .iter()
        .any(|&(v, _)| v > threshold * 1.35)
    {
        return None;
    }
    let width = ((length - sounded) * 0.85).clamp(0.15, 0.46);
    let at = (sounded + 0.32 * width).min(length - 0.58 * width);
    Some((begin.max(sounded - 1.65), Cut { at, width }))
}

pub(super) fn choices(
    left: Deck<'_>,
    right: Deck<'_>,
    rate: u32,
    channels: usize,
    center: f32,
    period: f32,
) -> Vec<Cut> {
    let hop = (rate as usize / 100).max(1) * channels;
    if left.bass.is_none() || right.bass.is_none() || left.pcm.len() < hop * 150 || rate < 8000 {
        return Vec::new();
    }
    let a = Speech::new(left, rate, channels, hop);
    let b = Speech::new(right, rate, channels, hop);
    let dt = hop as f32 / (rate as f32 * channels as f32);
    let n = a.strength.len();
    let radius = (period * 1.6).clamp(0.5, 1.1);
    let range = (30..n - 30).filter(|&i| (i as f32 * dt - center).abs() < radius);
    let mut both = 0;
    let mut focus = [0.0_f32; 2];
    for i in range.clone() {
        let x = a.strength[i];
        let y = b.strength[i];
        both += usize::from(x.min(y) > 0.42);
        focus[0] = focus[0].max(x);
        focus[1] = focus[1].max(y);
    }
    if both < 6 || focus[0].min(focus[1]) < 0.6 {
        return Vec::new();
    }
    let mut penalty = vec![0.0; n];
    for i in 1..n {
        let x = a.strength[i];
        let y = b.strength[i];
        penalty[i] = penalty[i - 1] + (y - x) * dt;
    }
    let mut choices = Vec::new();
    for width in [14, 26, 44] {
        let mut best = None;
        let mut minimum = f32::INFINITY;
        for i in range.clone() {
            let time = i as f32 * dt;
            let movement = (time - center).abs() / radius;
            let cost = a.break_cost(i, width, false)
                + b.break_cost(i, width, true)
                + 0.75 * penalty[i]
                + 0.66 * movement
                + 0.30 * movement * movement;
            if cost < minimum {
                minimum = cost;
                best = Some(Cut {
                    at: time,
                    width: width as f32 * dt,
                });
            }
        }
        if let Some(cut) = best {
            choices.push(cut);
        }
    }
    choices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fading_chord_leaves_the_first_bass_pickup_audible_and_rejoins_cleanly() {
        let n = 8000 * 6;
        let z = vec![0.0; n];
        let chord: Vec<_> = (0..n)
            .map(|i| 0.017 * (i as f32 * 0.214).sin() * (-0.00012 * i as f32).exp())
            .collect();
        let bass: Vec<_> = (0..n)
            .map(|i| {
                let gain = match i {
                    0..4000 => 0.0,
                    4000..12000 => 0.018,
                    _ => 0.12,
                };
                gain * (i as f32 * 0.078).sin()
            })
            .collect();
        let a = Deck {
            pcm: &chord,
            harmonic: &chord,
            bass: Some(&z),
            vocals: &z,
        };
        let b = Deck {
            pcm: &bass,
            harmonic: &z,
            bass: Some(&bass),
            vocals: &z,
        };
        let mut mix = chord.clone();
        mix[18400..].copy_from_slice(&bass[18400..]);
        let try_mix = |a, b| acoustic_pickup(a, b, &mix, 8000, 1, 1.85);
        let trial = try_mix(a, b).unwrap();
        assert_eq!(trial[0], mix[0]);
        assert_eq!(trial[33600..], mix[33600..]);
        let heard = |signal: &[f32]| exposed_intro(a, b, signal, 8000, 1).unwrap().0;
        assert!(heard(&trial) + 0.4 < heard(&mix));
        assert!(try_mix(
            Deck {
                bass: Some(&bass),
                ..a
            },
            b
        )
        .is_none());
        assert!(try_mix(a, Deck { vocals: &bass, ..b }).is_none());
        assert!(try_mix(
            a,
            Deck {
                pcm: &bass[..3200],
                ..b
            }
        )
        .is_none());
    }

    #[test]
    fn quiet_pickup_needs_space_before_the_main_accent() {
        let n = 8000 * 10;
        let silent = vec![0.0; n];
        let piano: Vec<_> = (0..n)
            .map(|i| {
                let level = match i {
                    0..4000 => 0.026,
                    24000..28500 => 0.091,
                    _ => 0.008,
                };
                level * (i as f32 * 0.326).sin()
            })
            .collect();
        let band: Vec<_> = (0..n)
            .map(|i| {
                if i < 64000 {
                    0.40 * (i as f32 * 0.214).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let a = Deck {
            pcm: &band,
            harmonic: &band,
            bass: Some(&silent),
            vocals: &silent,
        };
        let b = Deck {
            pcm: &piano,
            harmonic: &piano,
            bass: Some(&silent),
            vocals: &silent,
        };
        let test = |a, b, m| soft_attack(a, b, m, 8000, 1);
        let (loss, delay) = test(a, b, &band).unwrap();
        assert!(loss > 0.95 && (4.8..5.2).contains(&delay.unwrap()));
        assert!(test(a, b, &piano).is_some_and(|(loss, shift)| loss < 0.01 && shift.is_none()));
        assert!(test(Deck { vocals: &band, ..a }, b, &band)
            .unwrap()
            .1
            .is_none());
        assert!(test(
            a,
            Deck {
                vocals: &piano,
                ..b
            },
            &band
        )
        .is_none());
        assert!(test(
            a,
            Deck {
                bass: Some(&piano),
                ..b
            },
            &band
        )
        .is_none());
        assert!(test(
            a,
            Deck {
                harmonic: &silent,
                ..b
            },
            &band
        )
        .is_none());
        assert!(test(a, b, &band[..4000]).is_none());
    }

    #[test]
    fn hears_the_first_instrumental_notes_and_waits_for_a_fading_singer() {
        let n = 64000;
        let quiet = vec![0.0; n];
        let voice: Vec<_> = (0..n)
            .map(|i| {
                let time = i as f32 / 8000.0;
                0.14 * (i as f32 * 0.24).sin() * (1.0 - smooth(2.5, 3.5, time))
            })
            .collect();
        let bass: Vec<_> = (0..n)
            .map(|i| {
                if i < 8000 {
                    0.0
                } else {
                    0.11 * (i as f32 * 0.055).sin()
                }
            })
            .collect();
        let a = Deck {
            pcm: &voice,
            vocals: &voice,
            bass: Some(&quiet),
            harmonic: &quiet,
        };
        let b = Deck {
            pcm: &bass,
            vocals: &quiet,
            bass: Some(&bass),
            harmonic: &quiet,
        };
        let (loss, shift) = exposed_intro(a, b, &voice, 8000, 1).unwrap();
        assert!(loss > 0.95 && (1.6..2.6).contains(&shift.unwrap()));
        assert!(exposed_intro(a, b, &bass, 8000, 1).unwrap().0 < 0.01);
        let recovered = bass_answer(a, b, &voice, 8000, 1).unwrap();
        assert_eq!(&recovered[..8000], &voice[..8000]);
        assert_eq!(&recovered[24000..], &voice[24000..]);
        assert!(exposed_intro(a, b, &recovered, 8000, 1).unwrap().0 + 0.25 < loss);
        assert!(bass_answer(
            Deck {
                bass: Some(&bass),
                ..a
            },
            b,
            &voice,
            8000,
            1
        )
        .is_none());
        assert!(bass_answer(a, Deck { vocals: &bass, ..b }, &voice, 8000, 1).is_none());
        assert!(exposed_intro(a, Deck { vocals: &bass, ..b }, &voice, 8000, 1).is_none());
        assert!(exposed_intro(
            a,
            Deck {
                bass: Some(&quiet),
                ..b
            },
            &voice,
            8000,
            1
        )
        .is_none());
        let mut leakage = bass.clone();
        leakage[16800..17200].fill(0.0);
        let partial = Deck {
            bass: Some(&leakage),
            ..b
        };
        assert!(exposed_intro(a, partial, &voice, 8000, 1).unwrap().0 > 0.95);
        let loud = vec![0.19; n];
        let sustained = Deck {
            pcm: &loud,
            vocals: &loud,
            ..a
        };
        assert!(exposed_intro(sustained, b, &loud, 8000, 1)
            .unwrap()
            .1
            .is_none());
    }

    #[test]
    fn aligns_an_instrumental_attack_with_an_isolated_vocal_decay() {
        let rate = 8000;
        let n = 6 * rate;
        let silence = vec![0.0; n];
        let voice: Vec<_> = (0..n)
            .map(|i| {
                let elapsed = (i as f32 / rate as f32 - 1.5).max(0.0);
                0.27 * (-1.25 * elapsed).exp() * (i as f32 * 0.23).sin()
            })
            .collect();
        let music: Vec<_> = (0..n).map(|i| 0.21 * (i as f32 * 0.42).sin()).collect();
        let a: Vec<_> = voice
            .iter()
            .zip(&music)
            .enumerate()
            .map(|(i, (v, m))| if i < 12000 { v + m } else { *v })
            .collect();
        let left = Deck {
            pcm: &a,
            vocals: &voice,
            bass: Some(&silence),
            harmonic: &silence,
        };
        let right = Deck {
            pcm: &music,
            vocals: &silence,
            harmonic: &music,
            ..left
        };
        let offset = |a, b| decay_entry(a, b, rate as u32, 1);
        assert_eq!(offset(left, right), Some(1.5));
        assert!(offset(
            left,
            Deck {
                vocals: &music,
                ..right
            }
        )
        .is_none());
        let again: Vec<_> = a
            .iter()
            .enumerate()
            .map(|(i, x)| if i > 38000 { music[i] } else { *x })
            .collect();
        assert!(offset(
            Deck {
                pcm: &again,
                vocals: &again,
                ..left
            },
            right
        )
        .is_none());
        let solo = Deck {
            pcm: &voice[12000..],
            vocals: &voice[12000..],
            ..left
        };
        assert_eq!(offset(solo, right), Some(0.0));
        let out = over_decay(solo, right, rate as u32, 1, 0.07);
        assert_eq!(out[0], solo.pcm[0]);
        let gain = (out[1600] - voice[13600]) / music[1600];
        assert!((0.66..0.99).contains(&gain));
        assert!((out[16000] - voice[28000] - music[16000]).abs() < 1e-6);
        assert_eq!(&out[35000..], &music[35000..out.len()]);
    }

    #[test]
    fn keeps_an_exposed_final_word_over_an_instrumental_intro() {
        let rate = 8000;
        let n = 8 * rate;
        let empty = vec![0.0; n];
        let voice: Vec<_> = (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let phase = 2.0 * std::f32::consts::PI * (213.0 * t + 0.15 * (t * 27.0).sin());
                let gain = 0.24 * smooth(3.9, 4.1, t) * (1.0 - smooth(6.93, 7.24, t));
                gain * (phase.sin() + 0.35 * (phase * 2.0).sin() + 0.22 * (phase * 3.0).sin())
            })
            .collect();
        let music: Vec<_> = (0..n).map(|i| 0.15 * (i as f32 * 0.325).sin()).collect();
        let left = Deck {
            pcm: &voice,
            vocals: &voice,
            harmonic: &empty,
            bass: Some(&empty),
        };
        let right = Deck {
            pcm: &music,
            vocals: &empty,
            harmonic: &music,
            bass: Some(&empty),
        };
        let (_, cut) = final_solo(left, right, rate as u32, 1, 8.0).unwrap();
        assert!(cut.at > 7.05 && cut.at + 0.5 * cut.width < 8.0);
        assert!(final_solo(left, left, rate as u32, 1, 8.0).is_none());
        assert!(final_solo(left, right, rate as u32, 1, 6.7).is_none());
        let decay: Vec<_> = voice
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let time = i as f32 / rate as f32;
                v + 0.006 * smooth(7.05, 7.24, time) * (time * 1388.0).sin()
            })
            .collect();
        let ringing = Deck {
            pcm: &decay,
            vocals: &decay,
            ..left
        };
        assert!(final_solo(ringing, right, rate as u32, 1, 8.0).is_some());
        assert!(final_solo(right, right, rate as u32, 1, 8.0).is_none());
    }

    #[test]
    fn locates_a_shared_breath_instead_of_cutting_a_syllable() {
        let rate = 8000;
        let mut voice = vec![0.0; rate * 4];
        for (i, x) in voice.iter_mut().enumerate() {
            if !(rate * 22 / 10..rate * 25 / 10).contains(&i) {
                *x = 0.1 * (i as f32 * 0.4).sin();
            }
        }
        let empty = vec![0.0; voice.len()];
        let a = Deck {
            pcm: &voice,
            vocals: &voice,
            bass: Some(&empty),
            harmonic: &empty,
        };
        let cuts = choices(a, a, rate as u32, 1, 2.0, 0.5);
        assert!(cuts.len() >= 2);
        assert!((2.22..2.48).contains(&cuts[0].at), "{cuts:?}");
        let b = Deck {
            vocals: &empty,
            ..a
        };
        assert!(choices(a, b, rate as u32, 1, 2.0, 0.5).is_empty());
    }
}

pub(super) struct LeadIn {
    step: usize,
    channels: usize,
    reference: f32,
    duration: f32,
    available: f32,
}

impl LeadIn {
    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        prior: impl FnOnce() -> f32,
        period: f32,
    ) -> Option<Self> {
        if a.bass.is_none() || b.bass.is_none() || rate < 8000 || !(1..=2).contains(&channels) {
            return None;
        }
        let step = rate as usize / 10 * channels;
        let n = step * 6;
        if [a.pcm, a.vocals, b.pcm, b.vocals]
            .iter()
            .any(|s| s.len() < n)
        {
            return None;
        }
        let voice = Self::rms(&b.vocals[..n]);
        let rest = (b.pcm[..n]
            .iter()
            .zip(b.vocals)
            .map(|(x, y)| (x - y).powi(2))
            .sum::<f32>()
            / n as f32)
            .sqrt();
        let outgoing = Self::rms(&a.pcm[..n]);
        if voice < 1.5 * outgoing
            || voice < 0.042
            || rest > 0.42 * voice
            || Self::rms(&b.vocals[..step]) < voice * 0.32
            || b.vocals[..n]
                .chunks_exact(step)
                .filter(|s| Self::rms(s) > 0.42 * voice)
                .count()
                < 4
        {
            return None;
        }
        let prior = prior();
        let reference = prior.max(std::f32::consts::FRAC_1_SQRT_2 * outgoing);
        if !(0.004..=0.16).contains(&prior)
            || voice < 2.1 * reference
            || Self::rms(&a.vocals[..n]) > 0.30 * reference
        {
            return None;
        }
        let available = (a.pcm.len() / step) as f32 * 0.1 - 0.2;
        Some(Self {
            step,
            channels,
            reference,
            duration: (4.0 * period).clamp(1.45, 2.60).min(available),
            available,
        })
    }

    fn release(&self, trim_db: f32) -> f32 {
        self.duration.max(trim_db / 5.0).min(self.available)
    }

    fn contrast(&self, pcm: &[f32]) -> f32 {
        let sustained =
            Self::rms(&pcm[..5 * self.step]).min(1.4 * Self::rms(&pcm[..2 * self.step]));
        20.0 * (sustained.max(0.0001) / self.reference).log10()
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        let excess = (self.contrast(pcm) - 3.5).clamp(0.0, 12.0);
        0.016 * excess.powi(2)
    }

    pub(super) fn keeps_words(&self, a: Deck<'_>, b: Deck<'_>, old: &[f32], new: &[f32]) -> bool {
        let n = self.step * (self.release(12.0) * 10.0).ceil() as usize;
        let hop = (self.step / self.channels / 2).max(1) * self.channels;
        let mut voiced = 0;
        for start in (0..n.saturating_sub(hop)).step_by(hop) {
            let at = start..start + hop;
            let source = &b.vocals[at.clone()];
            if Self::rms(source) < 0.012 {
                continue;
            }
            let levels = |pcm: &[f32]| {
                let signal = &pcm[at.clone()];
                let [_, gain, _, lead] =
                    super::clarity::Foreground::levels(&a.pcm[at.clone()], source, signal);
                let rest = (signal
                    .iter()
                    .zip(source)
                    .map(|(x, y)| (x - gain * y).powi(2))
                    .sum::<f32>()
                    / hop as f32)
                    .sqrt();
                (gain, lead, lead / (0.006 + rest))
            };
            let (before, old_level, old_ratio) = levels(old);
            if before < 0.20 || old_level < 0.006 {
                continue;
            }
            voiced += 1;
            let (gain, level, ratio) = levels(new);
            if gain < 0.16
                || level < (old_level * 0.90).min(0.010)
                || ratio < (old_ratio * 0.92).min(0.85)
            {
                return false;
            }
        }
        voiced >= 5
    }
    pub(super) fn ease(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        source: &[f32],
        amount: f32,
        protect: bool,
    ) -> Option<Vec<f32>> {
        let excess = (self.contrast(source) - 3.5).clamp(0.0, 12.0);
        if excess < 1.0 {
            return None;
        }
        let duration = self.release(amount * excess);
        let count = ((duration * 10.0).ceil() as usize).min(source.len() / self.step);
        let mut envelope = Vec::new();
        for j in 0..count {
            let at = j * self.step..(j + 1) * self.step;
            let [_, gain, _, level] = super::clarity::Foreground::levels(
                &a.pcm[at.clone()],
                &b.vocals[at.clone()],
                &source[at.clone()],
            );
            let presence = level / (Self::rms(&source[at]) + 0.001);
            let shape = 1.0 - smooth(0.12, duration, j as f32 * 0.1);
            let trim = 1.0 - 10.0_f32.powf(-amount * shape * excess / 20.0);
            let depth = (gain * trim).min((gain - 0.18).max(0.0));
            envelope.push(depth * smooth(0.30, 0.65, presence));
        }
        if envelope.iter().take(4).copied().fold(0.0_f32, f32::max) < 0.04 {
            return None;
        }
        if protect {
            let half = self.step / self.channels / 2 * self.channels;
            for i in 0..count {
                let start = i * self.step;
                for at in [start..start + half, start + half..start + self.step] {
                    let vocal = &b.vocals[at.clone()];
                    let signal = &source[at.clone()];
                    let level = Self::rms(vocal);
                    if level < 0.012 {
                        continue;
                    }
                    let [_, gain, _, lead] =
                        super::clarity::Foreground::levels(&a.pcm[at], vocal, signal);
                    if gain < 0.20 || lead < 0.006 {
                        continue;
                    }
                    let residual = (signal
                        .iter()
                        .zip(vocal)
                        .map(|(x, y)| (x - gain * y).powi(2))
                        .sum::<f32>()
                        / signal.len() as f32)
                        .sqrt();
                    let minimum = 0.18_f32
                        .max((0.011 / level).min(gain))
                        .max(0.94 * (0.006 + residual) / level);
                    let allowed = (gain - minimum).max(0.0);
                    for (j, depth) in envelope.iter_mut().enumerate() {
                        let distance = i.saturating_sub(j).max(j.saturating_sub(i + 1));
                        *depth = depth.min(allowed + gain * 0.14 * distance as f32);
                    }
                }
            }
        }
        let mut result = source.to_vec();
        envelope.push(0.0);
        for (i, pair) in envelope.windows(2).enumerate() {
            let at = i * self.step..(i + 1) * self.step;
            for (k, (out, v)) in result[at.clone()].iter_mut().zip(&b.vocals[at]).enumerate() {
                let t = smooth(
                    0.0,
                    (self.step / self.channels) as f32,
                    (k / self.channels) as f32,
                );
                *out -= v * (pair[0] + t * (pair[1] - pair[0]));
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod lead_tests {
    use super::*;
    #[test]
    fn immediate_solo_meets_a_quiet_outro_without_chopping_the_first_word() {
        let n = 48000;
        let zero = vec![0.0; n];
        let sine = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / 8000.0).sin();
        let bed: Vec<_> = (0..n).map(|i| 0.05 * sine(i, 120.0)).collect();
        let solo: Vec<_> = (0..n).map(|i| 0.28 * sine(i, 392.0)).collect();
        let a = Deck {
            pcm: &bed,
            vocals: &zero,
            harmonic: &bed,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &solo,
            vocals: &solo,
            harmonic: &zero,
            ..a
        };
        let raw: Vec<_> = bed.iter().zip(&solo).map(|(x, y)| x + 0.72 * y).collect();
        let entry = LeadIn::analyze(a, b, 8000, 1, || 0.038, 0.5).unwrap();
        let smooth = entry.ease(a, b, &raw, 1.0, false).unwrap();
        assert!(entry.keeps_words(a, b, &raw, &smooth));
        let mut accent = bed.clone();
        for x in &mut accent[3200..3600] {
            *x *= 2.6;
        }
        let hit = Deck {
            pcm: &accent,
            harmonic: &accent,
            ..a
        };
        let chord: Vec<_> = accent
            .iter()
            .zip(&solo)
            .map(|(x, y)| x + 0.72 * y)
            .collect();
        let global = entry.ease(hit, b, &chord, 1.0, false).unwrap();
        let local = entry.ease(hit, b, &chord, 1.0, true).unwrap();
        assert!(!entry.keeps_words(hit, b, &chord, &global));
        assert!(entry.keeps_words(hit, b, &chord, &local));
        assert!(entry.contrast(&local) + 3.0 < entry.contrast(&chord));
        assert_eq!(local[16000..], chord[16000..]);
        let mut cut = smooth.clone();
        cut[400..1200].copy_from_slice(&bed[400..1200]);
        assert!(!entry.keeps_words(a, b, &raw, &cut));
        assert!(entry.contrast(&raw) > 10.0 && entry.contrast(&smooth) < 5.0);
        let gain = |at: usize, hz: f32| {
            (at..at + 2000)
                .map(|i| smooth[i] * sine(i, hz))
                .sum::<f32>()
                / 1000.0
        };
        assert!(gain(0, 392.0) > 0.060 && gain(0, 392.0) < gain(8000, 392.0));
        assert!((gain(0, 120.0) - 0.05).abs() < 0.001);
        assert!(raw[16000..] == smooth[16000..]);
        let loud: Vec<_> = bed.iter().zip(&solo).map(|(x, y)| x + y).collect();
        let quiet = LeadIn::analyze(a, b, 8000, 1, || 0.016, 0.4).unwrap();
        let ride = quiet.ease(a, b, &loud, 1.0, false).unwrap();
        assert!(quiet.release(12.0) >= 2.35);
        assert!(quiet.keeps_words(a, b, &loud, &ride));
        assert!(quiet.contrast(&loud) - quiet.contrast(&ride) > 9.0);
        assert!(loud[19200..] == ride[19200..]);
        assert!(LeadIn::analyze(a, b, 8000, 1, || 0.15, 0.5).is_none());
        assert!(LeadIn::analyze(Deck { vocals: &bed, ..a }, b, 8000, 1, || 0.038, 0.5).is_none());
        let mut attack = solo.clone();
        attack[1200..].fill(0.0);
        assert!(LeadIn::analyze(
            a,
            Deck {
                pcm: &attack,
                vocals: &attack,
                ..b
            },
            8000,
            1,
            || panic!("short transient requested a second decoder"),
            0.5
        )
        .is_none());
    }
}
