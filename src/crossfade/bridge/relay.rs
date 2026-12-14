use super::{smooth, Bridge, Deck};

struct Pulse {
    time: f32,
    peak: f32,
}

fn hits(drums: &[f32], rate: u32, channels: usize, period: f32) -> Vec<Pulse> {
    let block = rate as usize / 200;
    let dt = block as f32 / rate as f32;
    let mut low = [0.0; 2];
    let alpha = 1.0 - (-std::f32::consts::TAU * 135.0 / rate as f32).exp();
    let envelope: Vec<f32> = drums
        .chunks_exact(block * channels)
        .map(|samples| {
            let mut power = 0.0;
            for (i, &sample) in samples.iter().enumerate() {
                let v = &mut low[i % channels];
                *v += alpha * (sample - *v);
                power += *v * *v;
            }
            (power / samples.len() as f32).sqrt()
        })
        .collect();
    let mut result = Vec::new();
    let mut next = 0.0;
    for i in 12..envelope.len().saturating_sub(6) {
        let t = i as f32 * dt;
        if t < next {
            continue;
        }
        let peak = envelope[i..i + 6].iter().copied().fold(0.0, f32::max);
        let floor = envelope[i - 12..i - 3].iter().sum::<f32>() / 9.0;
        if peak < 0.045 || peak < 2.2 * floor || envelope[i] < peak * 0.35 {
            continue;
        }
        result.push(Pulse { time: t, peak });
        next = t + 0.48 * period;
    }
    result
}

fn drums(d: Deck<'_>) -> Option<Vec<f32>> {
    let bass = d.bass?;
    Some(
        (0..d.pcm.len())
            .map(|i| d.pcm[i] - bass[i] - d.harmonic[i] - d.vocals[i])
            .collect(),
    )
}

pub(super) fn kicks(deck: Deck<'_>, rate: u32, channels: usize) -> Vec<(f32, f32)> {
    let Some(signal) = drums(deck) else { return Vec::new() };
    hits(&signal, rate, channels, 0.32).into_iter().map(|p| (p.time, p.peak)).collect()
}

pub(super) struct PulseRamp {
    drums: Vec<f32>,
    accents: Vec<(usize, usize, f32)>,
    channels: usize,
}

impl PulseRamp {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        if plan.length < 5.0 || plan.tempo.is_some() || a.bass.is_none() {
            return None;
        }
        let length = (plan.length * 0.53).min(7.5);
        let count = ((length * rate as f32) as usize * channels).min(a.pcm.len()).min(b.pcm.len());
        let rms = |v: &[f32]| {
            (v[..count].iter().map(|x| x * x).sum::<f32>() / count as f32).sqrt()
        };
        let level = rms(a.pcm);
        let incoming = rms(b.pcm);
        if !(0.008..=0.11).contains(&level) || incoming < 2.5 * level
            || rms(a.harmonic) < 0.79 * level || rms(a.vocals) > 0.16 * level
            || rms(b.vocals) > 0.13 * incoming || rms(b.bass?) > 0.25 * incoming
            || rms(&drums(a)?) > 0.12 * level {
            return None;
        }
        let mut drums = drums(b)?;
        drums.truncate(count);
        let beat = rms(&drums);
        if beat < incoming * 0.75 { return None; }
        let mut pulses = hits(&drums, rate, channels, 0.36);
        let intervals = pulses.windows(2).map(|p| p[1].time - p[0].time)
            .filter(|t| (0.25..=0.85).contains(t)).collect::<Vec<_>>();
        let period = intervals.iter().copied().max_by_key(|t| {
            intervals.iter().filter(|v| (**v - t).abs() < 0.04).count()
        })?;
        let regular = intervals.iter().filter(|v| (**v - period).abs() < 0.04).count();
        if regular < 3 || 3 * regular < 2 * intervals.len() || pulses[0].time > 1.5 * period {
            return None;
        }
        if (pulses[0].time - period).abs() < 0.045 {
            let first = (0.07 * rate as f32) as usize * channels;
            let peak = drums[..first].iter().map(|x| x.abs()).fold(0.0, f32::max);
            if peak >= 0.5 * pulses[0].peak {
                pulses.insert(0, Pulse { time: 0.0, peak });
            }
        }
        let start = (0.30 * level / beat).clamp(0.018, 0.14);
        let mut accents: Vec<(usize, usize, f32)> = Vec::new();
        for hit in pulses {
            let from = ((hit.time.max(0.008) * rate as f32) as usize * channels).max(channels);
            let to = (((hit.time + 0.42 * period) * rate as f32) as usize * channels).min(count);
            if accents.last().is_some_and(|x| x.1 >= from) || to <= from + channels * rate as usize / 20 || hit.time > length - 0.55 * period {
                continue;
            }
            let progress = (hit.time / (0.75 * length)).min(1.0);
            let target = start * (0.50 / start).powf(progress);
            accents.push((from, to, target));
        }
        (accents.len() >= 4).then_some(Self { drums, accents, channels })
    }

    fn envelope(&self, pcm: &[f32]) -> Vec<(usize, f32, f32)> {
        self.accents.iter().map(|&(from, to, target)| {
            let drum = &self.drums[from..to];
            let power = drum.iter().map(|x| x * x).sum::<f32>();
            let cross = drum.iter().zip(&pcm[from..to]).map(|(x, y)| x * y).sum::<f32>();
            let gain = (cross / (power + 0.00001)).max(0.0);
            (from, gain, target)
        }).collect()
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        let levels = self.envelope(pcm);
        let db = |gain: f32| 20.0 * gain.max(0.008).log10();
        let mut peak = 0.0_f32;
        let mut deficit = 0.0;
        for &(_, gain, target) in &levels {
            deficit += ((db(target) - db(gain) - 1.5) / 8.0).clamp(0.0, 1.0).powi(2);
        }
        for pair in levels.windows(2) {
            let jump = db(pair[1].1) - db(pair[0].1);
            let desired = db(pair[1].2) - db(pair[0].2);
            peak = peak.max((jump.abs() - desired - 2.0).max(0.0));
        }
        0.52 * deficit / levels.len() as f32 + 0.21 * smooth(0.0, 8.0, peak)
    }

    pub(super) fn layer(&self, pcm: &mut [f32], amount: f32) {
        let mut points = vec![(0, 0.0)];
        for (index, (at, gain, target)) in self.envelope(pcm).into_iter().enumerate() {
            let value = amount * (target - gain).clamp(0.0, 0.24);
            let end = self.accents[index].1;
            points.push((at, value));
            points.push((end, value));
        }
        points.push((self.drums.len(), 0.0));
        for w in points.windows(2) {
            let (start, before) = w[0];
            let (stop, after) = w[1];
            if stop <= start { continue; }
            for (i, sample) in pcm[start..stop].iter_mut().enumerate() {
                let t = (i / self.channels) as f32 / ((stop - start) / self.channels) as f32;
                *sample += self.drums[start + i] * (before + smooth(0.0, 1.0, t) * (after - before));
            }
        }
    }
}


pub(super) struct Fill {
    start: usize,
    block: usize,
    signal: Vec<f32>,
    level: f32,
}

impl Fill {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
        meter: usize,
    ) -> Option<Self> {
        let p = plan.period;
        if !plan.locked
            || !(3..=4).contains(&meter)
            || !(0.3..=0.8).contains(&p)
            || plan.length < 4.0 * meter as f32 * p
            || rate < 8000
            || !(1..=2).contains(&channels)
        {
            return None;
        }
        let left = drums(a)?;
        let right = drums(b)?;
        let first = hits(&left, rate, channels, p);
        let second = hits(&right, rate, channels, p);
        let at = |t: f32| ((t.max(0.0) * rate as f32).round() as usize * channels).min(left.len());
        let media = |t: f32| plan.tempo.map_or(t, |c| c.media_time(t));
        let output = |t: f32| plan.tempo.map_or(t, |c| c.output_time(t));
        let limit = second
            .iter()
            .find(|h| h.time > plan.length * 0.48 && h.peak > 0.075)?
            .time;
        if limit < 0.68 * plan.length || limit > plan.length {
            return None;
        }
        let last = first
            .iter()
            .rev()
            .find(|h| h.time < limit && h.peak > 0.075)?;
        let distance = (media(limit) - media(last.time)) / p;
        let count = distance.round() as usize;
        if count < 3
            || count > 3 * meter + 1
            || (distance - count as f32).abs() > 0.16
            || last.time < plan.length * 0.44
        {
            return None;
        }
        let anchor = media(last.time);
        let mut grid = Vec::new();
        for n in 0..=4 * meter {
            let mark = anchor - n as f32 * p;
            let Some(hit) = first
                .iter()
                .find(|h| (media(h.time) - mark).abs() < 0.09 * p && h.peak > last.peak * 0.30)
            else {
                break;
            };
            grid.push(media(hit.time) + n as f32 * p);
        }
        if grid.len() < 2 * meter {
            return None;
        }
        grid.sort_by(f32::total_cmp);
        let origin = grid[grid.len() / 2];
        let lag = (count - 1).div_ceil(meter) * meter;
        if lag > grid.len() {
            return None;
        }
        let from = at(output(origin + p * 0.66));
        let to = at(limit - p * 0.15);
        if to <= from || from < channels {
            return None;
        }
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt();
        let bed = rms(&b.pcm[from..to]);
        let singing = rms(&b.vocals[from..to]);
        if bed < 0.035
            || singing < 0.35 * bed
            || rms(&right[from..to]) > 0.16 * bed
            || rms(&left[from..to]) > 0.25 * bed
        {
            return None;
        }
        let drift = media(limit) - origin - count as f32 * p;
        if drift.abs() > 0.12 * p {
            return None;
        }
        let step = (rate as usize / 100) * channels;
        let mut signal = Vec::with_capacity(to - from);
        let mut coherence = 0.0;
        let mut voice = 0.0;
        let mut energy = 0.0;
        for i in (from..to).step_by(channels) {
            let t = (i / channels) as f32 / rate as f32;
            let beat = (media(t) - origin) / (count as f32 * p);
            let u = output(media(t) - lag as f32 * p - drift * beat) * rate as f32;
            if !u.is_finite() || u < 0.0 {
                return None;
            }
            let j = u.floor() as usize * channels;
            if j + 2 * channels > left.len() {
                return None;
            }
            let gain = smooth(0.66, 0.93, beat * count as f32)
                * (1.0 - smooth(limit - 0.95 * p, limit - 0.15 * p, t));
            for ch in 0..channels {
                let x = left[j + ch] + (left[j + ch + channels] - left[j + ch]) * u.fract();
                let v = a.vocals[j + ch];
                signal.push(x * gain);
                energy += x * x;
                voice += v * v;
                coherence += x * v;
            }
        }
        if coherence.abs() > 0.2 * (energy * voice + 1.0e-9).sqrt() {
            return None;
        }
        let donor = rms(&signal);
        if donor < 0.035 {
            return None;
        }
        let adjacent = rms(&left[at(last.time - p * 1.25)..at(last.time + p * 0.5)]);
        let level = (0.66 * bed).min(0.52 * adjacent).min(0.85 * donor);
        if level < 0.018 {
            return None;
        }
        for x in &mut signal {
            *x *= level / donor;
        }
        Some(Self {
            start: from,
            block: step,
            signal,
            level,
        })
    }

    pub(super) fn add(&self, pcm: &mut [f32], gain: f32) {
        for (v, x) in pcm[self.start..].iter_mut().zip(&self.signal) {
            *v += gain * x;
        }
    }

    pub(super) fn loss(&self, pcm: &[f32]) -> f32 {
        let mut heard = 0.0;
        let mut total = 0.0;
        for (part, mix) in self
            .signal
            .chunks(self.block)
            .zip(pcm[self.start..].chunks(self.block))
        {
            let power = part.iter().map(|x| x * x).sum::<f32>();
            let weight = power / (power + self.level * self.level * part.len() as f32);
            let share = part.iter().zip(mix).map(|(x, y)| x * y).sum::<f32>() / (power + 0.00001);
            heard += weight * smooth(0.15, 0.95, share);
            total += weight;
        }
        1.0 - heard / total.max(0.001)
    }
}

#[derive(Clone, Copy)]
pub(in crate::crossfade) struct Backing {
    open: f32,
    sustain: f32,
    fall: f32,
    boost: f32,
    confidence: f32,
    end: f32,
}

impl Backing {
    pub(super) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        plan: Bridge,
        rate: u32,
        channels: usize,
    ) -> Option<Self> {
        let p = plan.period;
        if !(0.29..=0.85).contains(&p) || plan.length < (p * 9.0).max(5.0)
            || !(1..=2).contains(&channels) || rate < 8000 || a.pcm.len() != b.pcm.len()
        {
            return None;
        }
        let frames = rate as usize * channels;
        let end = (plan.length * 0.58).min(7.5);
        let n = ((end * rate as f32) as usize * channels).min(a.pcm.len());
        let rms = |x: &[f32]| (x[..n].iter().map(|v| v * v).sum::<f32>() / n.max(1) as f32).sqrt();
        let music = rms(b.harmonic);
        let loud = rms(a.pcm);
        let ratio = loud / (music + 0.001);
        if music < 0.009 || ratio < 2.45 || music < 0.73 * rms(b.pcm)
            || rms(b.vocals) > 0.21 * music
        {
            return None;
        }
        let bass = rms(b.bass?) / music;
        let confidence = 1.0 - smooth(0.25, 0.65, bass);
        if confidence < 0.1 { return None; }
        let rhythm = drums(a)?;
        let other = drums(b)?;
        if rms(&rhythm) < 0.28 * loud || rms(&other) > music * 0.29 { return None; }
        let beats = hits(&rhythm[..n], rate, channels, p);
        let beat = |t| plan.tempo.map_or(t, |c| c.media_time(t)) / p;
        let mut pulse = Vec::new();
        for hit in &beats {
            let at = beat(hit.time);
            let aligned = beats.iter().filter(|h| {
                let diff = (beat(h.time) - at).abs();
                diff < 6.15 && (diff - diff.round()).abs() < 0.103
            }).count();
            if aligned >= 3 && hit.peak >= 0.18 * loud {
                pulse.push(hit.time);
            }
        }
        let last = *pulse.last()?;
        if pulse.len() < 4 || last < plan.length * 0.40 { return None; }
        let width = (0.25 * p * rate as f32) as usize * channels;
        let active = b.harmonic[..n].chunks_exact(width)
            .filter(|s| s.iter().map(|v| v * v).sum::<f32>() > width as f32 * (music * 0.4).powi(2))
            .count();
        if active * width < n * 2 / 3 { return None; }
        let line = a.vocals[..n].chunks_exact(width)
            .enumerate().filter(|(_, s)| s.iter().map(|v| v * v).sum::<f32>()
                > width as f32 * (loud * 0.13).max(0.018).powi(2))
            .map(|(i, _)| (i + 1) as f32 * width as f32 / frames as f32)
            .next_back().unwrap_or(0.0);
        let open = pulse.into_iter().find(|&t| t > 0.65 * p && t >= line - 0.08)?;
        if last - open < 2.7 * p || open > 0.32 * plan.length { return None; }
        Some(Self {
            open,
            sustain: (open + 1.4 * p).min(last - p),
            fall: (last + 1.1 * p).min(0.70 * plan.length),
            boost: 1.0 + confidence * (ratio / 3.2 - 1.0).clamp(0.0, 0.75),
            confidence,
            end: plan.length,
        })
    }

    pub(super) fn extended(mut self, plan: Bridge, end: f32, fade: f32) -> Self {
        let p = plan.period;
        let release = end - fade;
        let room = (release - self.open).max(0.0);
        let beats = ((room / p) * 0.35).floor().clamp(0.0, 4.0);
        let advance = |time| plan.tempo.map_or(time, |c| c.media_time(time));
        let offset = advance(self.open) + beats * p;
        let open = plan.tempo.map_or(offset, |c| c.output_time(offset));
        let sustain = (open + 3.0 * p).min(release).min(0.61 * self.end);
        if sustain > open + p {
            self.open = open;
            self.sustain = sustain.max(self.sustain);
        }
        self.fall = end.max(self.fall).min(self.end);
        self
    }

    pub(super) fn duck(self, t: f32) -> f32 {
        1.0 - 0.35 * smooth(self.open, self.sustain, t)
    }

    pub(super) fn gains(self, t: f32) -> (f32, f32, f32) {
        let handoff = smooth(self.open * 0.65, self.sustain, t);
        let release = smooth(self.sustain, self.fall, t);
        let drum = (0.75 - 0.31 * handoff) * (1.0 - release);
        let enter = smooth(self.open * 0.86, self.sustain + 0.23, t);
        let lift = self.boost - (self.boost - 1.0) * smooth(self.sustain, self.end * 0.73, t);
        (1.0 - handoff, enter * lift, drum)
    }

    pub(super) fn loss(self, a: Deck<'_>, b: Deck<'_>, pcm: &[f32], rate: u32, channels: usize) -> f32 {
        let hop = rate as usize / 10 * channels;
        let mut loss = 0.0;
        let mut sum = 0.0;
        for (j, block) in pcm.chunks_exact(hop).take(a.pcm.len() / hop).enumerate() {
            let t = (j as f32 + 0.5) * hop as f32 / (rate as usize * channels) as f32;
            if t < self.open || t >= self.fall { continue; }
            let (_, entry, drums) = self.gains(t);
            let mut gram = [[0.0; 4]; 4];
            let mut inner = [0.0; 4];
            let mut power = 0.0;
            for (k, &v) in block.iter().enumerate().step_by(5) {
                let i = j * hop + k;
                let drum = a.pcm[i] - a.vocals[i] - a.harmonic[i] - a.bass.unwrap()[i];
                let parts = [b.harmonic[i], drum, a.pcm[i] - drum, b.pcm[i] - b.harmonic[i]];
                for m in 0..4 {
                    inner[m] += v * parts[m];
                    for n in 0..4 { gram[m][n] += parts[m] * parts[n]; }
                }
                power += v * v;
            }
            let count = hop.div_ceil(5) as f32;
            let fit = super::diction::fit(gram, count);
            let presence = |i: usize| {
                let gain = fit[i].iter().zip(inner).map(|(x, y)| x * y).sum::<f32>();
                let share = gain * (gram[i][i] / (power + count * 0.00001)).sqrt();
                smooth(0.06, 0.45, share) * smooth(0.04, 0.40, gain)
            };
            let weight = smooth(0.10, 0.85, entry) * smooth(0.005, 0.023, (gram[0][0] / count).sqrt());
            let beat = smooth(0.10, 0.30, drums) * smooth(0.035, 0.13, (gram[1][1] / count).sqrt());
            loss += weight * (1.0 - presence(0)) + 0.65 * beat * (1.0 - presence(1));
            sum += weight + 0.65 * beat;
        }
        self.confidence * loss / sum.max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pulse_ramp_brings_in_exposed_drums_gradually_only_over_clear_music() {
        let n = 80000;
        let drum: Vec<_> = (0..n).map(|i| {
            let time = (i % 4000) as f32 / 8000.0;
            0.78 * (-time * 16.0).exp() * (time * 70.0 * std::f32::consts::TAU).sin()
        }).collect();
        let music: Vec<_> = (0..n).map(|i| 0.035 * (i as f32 * 0.17279).sin()).collect();
        let empty = vec![0.0; n];
        let b = Deck { pcm: &drum, harmonic: &empty, bass: Some(&empty), vocals: &empty };
        let a = Deck { pcm: &music, harmonic: &music, ..b };
        let bridge = Bridge {
            period: 0.8, length: 10.0, cut: 5.0, width: 3.0, locked: false, clash: true,
            tempo: None, style: super::super::Style::FilterReverb,
        };
        let plan = PulseRamp::analyze(a, b, bridge, 8000, 1).unwrap();
        let dry: Vec<_> = (0..n).map(|i| music[i] + drum[i] * if i < 24000 { 0.003 } else { 0.4 }).collect();
        let mut mix = dry.clone();
        plan.layer(&mut mix, 1.0);
        let gains = plan.envelope(&mix);
        assert!(gains[0].1 > 0.025 && gains[0].1 < 0.15);
        assert!(gains[4].1 > gains[0].1 && gains[4].1 < 0.35);
        assert!(plan.loss(&mix) + 0.12 < plan.loss(&dry));
        assert_eq!(dry[0], mix[0]);
        assert_eq!(dry[42400..], mix[42400..]);
        assert!(PulseRamp::analyze(a, Deck { vocals: &drum, ..b }, bridge, 8000, 1).is_none());
        assert!(PulseRamp::analyze(b, b, bridge, 8000, 1).is_none());
    }

    #[test]
    fn backing_uses_existing_drums_under_quiet_music_and_rejects_a_duet() {
        let n = 80000;
        let drum: Vec<_> = (0..n).map(|i| {
            let time = (i % 4000) as f32 / 8000.0;
            0.62 * (-time * 17.0).exp() * (time * 66.0 * std::f32::consts::TAU).sin()
        }).collect();
        let music: Vec<_> = (0..n).map(|i| 0.038 * (i as f32 * 0.408).sin()).collect();
        let empty = vec![0.0; n];
        let a = Deck { pcm: &drum, harmonic: &empty, bass: Some(&empty), vocals: &empty };
        let b = Deck { pcm: &music, harmonic: &music, ..a };
        let bridge = Bridge {
            period: 0.5, length: 10.0, cut: 5.0, width: 3.0, locked: false, clash: true,
            tempo: None, style: super::super::Style::FilterReverb,
        };
        let plan = Backing::analyze(a, b, bridge, 8000, 1).unwrap();
        let long = plan.extended(bridge, 9.0, 1.5);
        assert!(long.open > plan.open && long.sustain < long.fall);
        assert_eq!(long.duck(0.0), 1.0);
        assert!(long.duck(6.5) < 0.8 && long.gains(6.5).1 >= 1.0);
        assert_eq!(plan.gains(0.0).1, 0.0);
        assert_eq!(plan.gains(10.0), (0.0, 1.0, 0.0));
        let layered: Vec<_> = (0..n).map(|i| {
            let (_, g, d) = plan.gains(i as f32 / 8000.0);
            music[i] * g + drum[i] * d
        }).collect();
        let risk = |pcm: &[f32]| plan.loss(a, b, pcm, 8000, 1);
        assert!(risk(&layered) + 0.15 < risk(&drum));
        assert!(risk(&layered) < risk(&music));
        let late: Vec<_> = (0..n).map(|i| {
            let (_, g, d) = long.gains(i as f32 / 8000.0);
            music[i] * g + drum[i] * d
        }).collect();
        assert!(risk(&late) > risk(&layered) + 0.1);
        assert!(long.loss(a, b, &late, 8000, 1) < risk(&late));
        assert!(Backing::analyze(a, Deck { vocals: &music, ..b }, bridge, 8000, 1).is_none());
        assert!(Backing::analyze(a, a, bridge, 8000, 1).is_none());
        let bass = |ratio: f32| {
            let low: Vec<_> = (0..n).map(|i| ratio * 0.038 * (i as f32 * 0.055).sin()).collect();
            let input: Vec<_> = music.iter().zip(&low).map(|(x, y)| x + y).collect();
            Backing::analyze(a, Deck { pcm: &input, bass: Some(&low), ..b }, bridge, 8000, 1)
        };
        let weak = bass(0.30).unwrap();
        let moderate = bass(0.45).unwrap();
        assert!(weak.confidence > moderate.confidence && weak.boost >= moderate.boost);
        assert!(bass(0.90).is_none());
        assert!(Backing::analyze(b, a, bridge, 8000, 1).is_none());
    }

    #[test]
    fn repeats_whole_bars_and_stops_before_the_new_kick() {
        let rate = 8000;
        let n = 21 * rate;
        let click = |i: usize| {
            let at = (i + 3000) % 4000;
            if at < 1280 {
                0.36 * (at as f32 * 0.051).sin() * (-0.002 * at as f32).exp()
            } else {
                0.0
            }
        };
        let empty = vec![0.0; n];
        let drums: Vec<_> = (0..n)
            .map(|i| if i < 16 * rate { click(i) } else { 0.0 })
            .collect();
        let voice: Vec<_> = (0..n).map(|i| 0.115 * (i as f32 * 0.52).cos()).collect();
        let into = |shift: usize| {
            (0..n)
                .map(|i| {
                    voice[i]
                        + if i >= 20 * rate {
                            click(i + shift)
                        } else {
                            0.0
                        }
                })
                .collect::<Vec<_>>()
        };
        let target = into(0);
        let a = Deck {
            pcm: &drums,
            vocals: &empty,
            harmonic: &empty,
            bass: Some(&empty),
        };
        let b = Deck {
            pcm: &target,
            vocals: &voice,
            ..a
        };
        let bridge = Bridge {
            period: 0.5,
            length: 21.0,
            cut: 9.125,
            width: 2.0,
            locked: true,
            clash: false,
            tempo: None,
            style: super::super::Style::VocalB,
        };
        let plan = |a, b, bridge| Fill::analyze(a, b, bridge, rate as u32, 1, 4);
        let layer = plan(a, b, bridge).unwrap();
        let mut mix = target.clone();
        let old = layer.loss(&mix);
        layer.add(&mut mix, 1.0);
        assert!(layer.loss(&mix) < old * 0.15);
        assert_eq!(&mix[..16 * rate], &target[..16 * rate]);
        assert_eq!(&mix[20 * rate + 1000..], &target[20 * rate + 1000..]);
        for k in 0..8 {
            let at = 16 * rate + 1000 + k * 4000;
            let peak = |from: usize| {
                (from..from + 800)
                    .map(|i| (mix[i] - target[i]).abs())
                    .fold(0.0, f32::max)
            };
            assert!(peak(at) > 0.08 && peak(at + 1600) < 0.001);
        }
        assert!(plan(
            a,
            b,
            Bridge {
                locked: false,
                ..bridge
            }
        )
        .is_none());
        let shifted = into(1100);
        assert!(plan(a, Deck { pcm: &shifted, ..b }, bridge).is_none());
        assert!(plan(a, Deck { pcm: &voice, ..b }, bridge).is_none());
        assert!(plan(Deck { pcm: &empty, ..a }, b, bridge).is_none());
    }
}
