use super::super::arrangement::{phrases, Deck};
use super::super::tempo::Tempo;

#[derive(Default)]
pub(in crate::crossfade) struct Lines {
    blocks: Vec<Block>,
    ranges: [Vec<(usize, usize)>; 2],
    step: usize,
    stride: usize,
    dt: f32,
    phrase: std::ops::Range<usize>,
}

struct Block {
    projections: [[f32; 4]; 2],
    activity: [f32; 2],
    speed: [f32; 2],
    voice: [f32; 2],
}

fn parts(a: Deck<'_>, b: Deck<'_>, index: usize) -> [f32; 4] {
    [
        a.vocals[index],
        b.vocals[index],
        a.pcm[index] - a.vocals[index],
        b.pcm[index] - b.vocals[index],
    ]
}

pub(super) fn fit(mut gram: [[f32; 4]; 4], count: f32) -> [[f32; 4]; 2] {
    let mut inverse = [[0.0; 4]; 4];
    for i in 0..4 {
        inverse[i][i] = 1.0;
        gram[i][i] += count * 1e-6 + gram[i][i] * 0.015;
    }
    for i in 0..4 {
        let scale = gram[i][i].max(1e-9);
        for j in 0..4 {
            gram[i][j] /= scale;
            inverse[i][j] /= scale;
        }
        for k in 0..4 {
            if k == i {
                continue;
            }
            let amount = gram[k][i];
            for j in 0..4 {
                gram[k][j] -= amount * gram[i][j];
                inverse[k][j] -= amount * inverse[i][j];
            }
        }
    }
    [inverse[0], inverse[1]]
}

impl Lines {
    pub(in crate::crossfade) fn analyze(
        a: Deck<'_>,
        b: Deck<'_>,
        rate: u32,
        channels: usize,
        period: f32,
        curves: [Option<Tempo>; 2],
    ) -> Self {
        let step = (rate as usize / 25).max(1) * channels;
        let stride = ((rate as usize / 12000).max(1) * channels).saturating_sub(channels - 1);
        let dt = step as f32 / (channels as f32 * rate as f32);
        let mut blocks = Vec::new();
        let confidence = [a, b].map(|deck| super::activity::detect(deck, rate, channels));
        for start in (0..a.pcm.len()).step_by(step) {
            let stop = (start + step).min(a.pcm.len());
            let mut gram = [[0.0; 4]; 4];
            let mut n = 0.0;
            for k in (start..stop).step_by(stride) {
                let v = parts(a, b, k);
                for i in 0..4 {
                    for j in 0..4 {
                        gram[i][j] += v[i] * v[j];
                    }
                }
                n += 1.0;
            }
            let activity = [0, 1].map(|i| {
                let p = gram[i][i];
                let strength = (p / (p + 0.0625 * gram[i + 2][i + 2] + n * 0.00006)).sqrt();
                let probability = confidence[i][blocks.len()];
                (strength * probability).sqrt()
            });
            let t = blocks.len() as f32 * dt;
            let speed = curves.map(|c| {
                c.map_or(0.0, |x| {
                    ((x.media_time(t + dt) - x.media_time(t)) / dt - 1.0).abs()
                })
            });
            blocks.push(Block {
                projections: fit(gram, n),
                voice: [0, 1].map(|i| {
                    let p = confidence[i].get(blocks.len()).copied().unwrap_or_default();
                    (gram[i][i] / n).sqrt() * super::smooth(0.2, 0.8, p)
                }),
                activity,
                speed,
            });
        }
        let ranges = [0, 1].map(|j| {
            phrases(blocks.iter().map(|x| x.activity[j]), dt, period)
                .into_iter()
                .filter(|l| l.strength > 0.63 && l.to - l.from >= 0.23)
                .map(|l| {
                    (
                        (l.from / dt).round() as usize,
                        ((l.to / dt).round() as usize).min(blocks.len()),
                    )
                })
                .collect()
        });
        Self {
            blocks,
            ranges,
            step,
            stride,
            dt,
            phrase: 0..0,
        }
    }

    pub(super) fn protect_phrase(&mut self, down: f32, release: f32) {
        self.phrase = (down / self.dt).ceil() as usize..(release / self.dt).floor() as usize;
    }

    fn presence(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32]) -> Vec<[f32; 2]> {
        self.blocks
            .iter()
            .enumerate()
            .map(|(index, block)| {
                let mut dot = [0.0; 4];
                let start = index * self.step;
                for i in (start..(start + self.step).min(a.pcm.len())).step_by(self.stride) {
                    for (m, x) in dot.iter_mut().zip(parts(a, b, i)) {
                        *m += x * mix[i];
                    }
                }
                block.projections.map(|p| {
                    p.iter()
                        .zip(dot)
                        .map(|(x, y)| x * y)
                        .sum::<f32>()
                        .clamp(0.0, 1.0)
                })
            })
            .collect()
    }

    pub(super) fn restore(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        output: &mut [f32],
        channels: usize,
        length: f32,
        tension: &[(f32, f32)],
    ) -> bool {
        if self.ranges.iter().all(Vec::is_empty) {
            return false;
        }
        let presence = self.presence(a, b, output);
        let mut changed = false;
        for (j, deck) in [a, b].into_iter().enumerate() {
            for &(start, end) in &self.ranges[j] {
                let from = start as f32 * self.dt;
                let to = end as f32 * self.dt;
                if start < 3
                    || end + 3 >= self.blocks.len()
                    || to > length - 0.14
                    || to - from > 3.2
                    || (j == 0 && to > 0.82 * length)
                    || (j == 1 && from < 0.12 * length)
                    || tension
                        .iter()
                        .any(|&(t, risk)| t >= from - 0.25 && t < to + 0.25 && risk > 0.30)
                {
                    continue;
                }
                let line = &self.blocks[start..end];
                let clear = self.blocks[start - 2..end + 2]
                    .iter()
                    .all(|block| block.activity[1 - j] < 0.32 && block.speed[j] < 0.075);
                let strong = line.iter().filter(|x| x.activity[j] >= 0.72).count();
                if !clear || strong < 4 || 3 * strong < line.len() {
                    continue;
                }
                let mut gain = vec![0.0; end - start + 4];
                for i in start..end {
                    gain[i - start + 2] = (0.82 - presence[i][j]).clamp(0.0, 0.76);
                }
                if gain.iter().filter(|&&x| x > 0.23).count() < 3 {
                    continue;
                }
                gain[1] = gain[2];
                gain[end - start + 2] = gain[end - start + 1];
                for _ in 0..2 {
                    let old = gain.clone();
                    for i in 1..gain.len() - 1 {
                        gain[i] = 0.25 * (old[i - 1] + 2.0 * old[i] + old[i + 1]);
                    }
                }
                for (k, pair) in gain.windows(2).enumerate() {
                    let offset = (start - 2 + k) * self.step + self.step / channels / 2 * channels;
                    for i in (0..self.step).step_by(channels) {
                        let t = super::smooth(0.0, self.step as f32, i as f32);
                        let g = pair[0] + (pair[1] - pair[0]) * t;
                        for n in offset + i..offset + i + channels {
                            output[n] += g * deck.vocals[n];
                        }
                    }
                }
                changed = true;
            }
        }
        changed
    }

    pub(in crate::crossfade) fn interrupted_entry(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        mix: &[f32],
        activity: &[f32],
    ) -> (f32, Option<f32>) {
        let n = self.blocks.len().min(activity.len());
        let voice = |i: usize| {
            let from = i * self.step;
            let block = &a.vocals[from..(from + self.step).min(a.vocals.len())];
            let rms = (block.iter().map(|x| x * x).sum::<f32>() / block.len() as f32).sqrt();
            super::smooth(0.35, 0.78, activity[i])
                * super::smooth(0.35, 0.77, self.blocks[i].activity[0])
                * super::smooth(0.005, 0.022, rms)
        };
        if n < 15 || (0..5).map(voice).sum::<f32>() < 2.2 {
            return (0.0, None);
        }
        let presence = self.presence(a, b, mix);
        let mut missing = 0.0;
        let mut weight = 0.0;
        let mut rest = 0;
        let mut release = None;
        for (i, gain) in presence.iter().take(n).enumerate() {
            let level = voice(i);
            if level < 0.16 {
                rest += 1;
                if rest == 8 {
                    release = Some((i - 6) as f32 * self.dt);
                    break;
                }
            } else {
                rest = 0;
            }
            let t = i as f32 * self.dt;
            let importance = level * (1.0 - super::smooth(0.22, 0.85, t));
            missing += importance * (1.0 - super::smooth(0.10, 0.67, gain[0]));
            weight += importance;
        }
        let cut = super::smooth(0.18, 0.75, missing / weight.max(1.0))
            * super::smooth(0.12, 0.38, weight * self.dt);
        (cut, release.filter(|_| cut > 0.25))
    }

    pub(in crate::crossfade) fn exposed_word(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        mix: &[f32],
        activity: &[f32],
    ) -> Option<(f32, f32)> {
        let start = activity
            .windows(7)
            .take(25)
            .position(|w| w.iter().filter(|&&v| v > 0.55).count() >= 5)?;
        let stop = (start + 18).min(activity.len()).min(self.blocks.len());
        let mut sung = 0.0;
        let mut backing = 0.0;
        let mut weight = 0.0;
        let mut missing = 0.0;
        let mut onset = None;
        let gains = self.presence(a, b, mix);
        for i in start..stop {
            let at = i * self.step..((i + 1) * self.step).min(b.pcm.len());
            let mut voice = 0.0;
            let mut rest = 0.0;
            for (&x, &v) in b.pcm[at.clone()].iter().zip(&b.vocals[at.clone()]) {
                voice += v * v;
                rest += (x - v).powi(2);
            }
            let level = (voice / at.len() as f32).sqrt();
            let strength =
                super::smooth(0.35, 0.78, activity[i]) * super::smooth(0.003, 0.018, level);
            if strength > 0.35 {
                onset.get_or_insert(i as f32 * self.dt);
            }
            sung += voice;
            backing += rest;
            weight += strength;
            missing += strength * (1.0 - super::smooth(0.08, 0.58, gains[i][1]));
        }
        if weight * self.dt < 0.20 || sung < 3.0 * backing {
            return None;
        }
        let loss = super::smooth(0.12, 0.46, missing * self.dt)
            * super::smooth(0.20, 0.80, missing / weight);
        Some((onset?, loss))
    }

    pub(in crate::crossfade) fn opening_loss(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        mix: &[f32],
        activity: &[f32],
    ) -> f32 {
        let start = activity
            .windows(7)
            .take(100)
            .position(|w| w.iter().filter(|&&v| v > 0.55).count() >= 5);
        let Some(start) = start else { return 0.0 };
        let presence = self.presence(a, b, mix);
        let mut words = 0.0;
        let mut lost = 0.0;
        let mut missing = 0.0_f32;
        let mut longest = 0.0_f32;
        let mut rest = 0;
        for (gain, &prob) in presence.iter().zip(activity).skip(start).take(65) {
            let weight = super::smooth(0.35, 0.75, prob);
            if weight < 0.15 {
                rest += 1;
                if rest >= 8 {
                    break;
                }
            } else {
                rest = 0;
            }
            words += weight;
            let absent = 1.0 - super::smooth(0.08, 0.62, gain[1]);
            lost += weight * absent;
            missing = (missing + weight * (2.0 * absent - 1.0)).max(0.0);
            longest = longest.max(missing);
        }
        let fraction = lost / words.max(1.0);
        let dropped =
            super::smooth(0.56, 0.94, fraction) * super::smooth(0.28, 1.2, longest * self.dt);
        0.38 * fraction * super::smooth(7.0, 22.0, words) + 0.55 * dropped
    }

    pub(in crate::crossfade) fn competing_lines(
        &self,
        a: Deck<'_>,
        b: Deck<'_>,
        mix: &[f32],
        activity: [&[f32]; 2],
    ) -> f32 {
        let [left, right] = activity;
        let original = super::activity::tradeoff(left, right);
        if original == 0.0 {
            return 0.0;
        }
        let presence = self.presence(a, b, mix);
        let audible = [0, 1].map(|j| {
            presence
                .iter()
                .zip(activity[j])
                .map(|(gain, &probability)| probability * super::smooth(0.06, 0.64, gain[j]))
                .collect::<Vec<_>>()
        });
        let heard = super::activity::tradeoff(&audible[0], &audible[1]);
        let mut conflicted = 0.0;
        let mut resolved = 0.0;
        for (i, (&x, &y)) in left.iter().zip(right).take(presence.len()).enumerate() {
            let weight = (x.min(y) - 0.25).max(0.0);
            let one = (audible[0][i] - audible[1][i]).abs();
            let certainty = y.max(x).max(0.01);
            resolved += weight * (one / certainty).clamp(0.0, 1.0);
            conflicted += weight;
        }
        let clear = resolved / conflicted.max(0.01);
        original + (heard - original) * clear
    }

    pub(super) fn carry(&self, center: f32, period: f32) -> Option<super::handover::Cut> {
        let n = self.blocks.len();
        if self.ranges[0].is_empty() || n < 48 {
            return None;
        }
        let start = (center / self.dt).round() as usize;
        let span = ((period * 1.6).clamp(0.75, 1.3) / self.dt).ceil() as usize;
        let lead = |b: &Block, j: usize| {
            super::smooth(0.36, 0.78, b.activity[j]) * super::smooth(0.005, 0.024, b.voice[j])
        };
        let pause = ((period * 0.75).clamp(0.30, 0.48) / self.dt).ceil() as usize;
        let mut rest_frames = self.blocks[..start.min(n)]
            .iter()
            .rev()
            .take_while(|b| lead(b, 0) < 0.20)
            .count();
        let mut sung = 0.0;
        let mut responses = 0.0;
        let mut strong = 0;
        let mut best = None;
        let mut score = 0.0;
        for i in start..n - 6 {
            let b = &self.blocks[i];
            let y = lead(b, 1);
            let x = lead(b, 0);
            if rest_frames >= pause && self.ranges[0][0].0 < i.saturating_sub(rest_frames) {
                break;
            }
            rest_frames = if x < 0.20 { rest_frames + 1 } else { 0 };
            strong = if y > 0.55 { strong + 1 } else { 0 };
            responses += y;
            if strong >= 4 || responses * self.dt > 0.30 || b.speed[0] > 0.075 {
                break;
            }
            sung += x * (1.0 - y);
            if i - start < span || sung < 0.62 * span as f32 {
                continue;
            }
            let trailing = &self.blocks[i - 6..i];
            let after = &self.blocks[i..i + 5];
            let body = trailing.iter().map(|b| lead(b, 0)).sum::<f32>() / 6.0;
            let rest = after[..3].iter().map(|b| lead(b, 0)).sum::<f32>() / 3.0;
            if body < 0.40 || rest > 0.25 || after.iter().any(|b| lead(b, 1) > 0.55) {
                continue;
            }
            let value = (sung - 2.0 * responses) * self.dt + 0.45 * (body - rest);
            if value > score {
                score = value;
                best = Some(super::handover::Cut {
                    at: (i + 2) as f32 * self.dt,
                    width: 5.0 * self.dt,
                });
            }
        }
        best
    }

    pub(super) fn breath(&self, center: f32, period: f32) -> Option<super::handover::Cut> {
        let n = self.blocks.len();
        if n < 48 || self.ranges.iter().any(Vec::is_empty) {
            return None;
        }
        let mut missed = vec![0.0; n + 1];
        for (i, b) in self.blocks.iter().enumerate() {
            let [x, y] = b.activity.map(|v| super::smooth(0.32, 0.82, v));
            missed[i + 1] = missed[i] + self.dt * (y - x);
        }
        let edge = |i: usize, j: usize| {
            let mean = |part: &[Block]| {
                part.iter().map(|b| b.activity[j].powi(2)).sum::<f32>() / part.len() as f32
            };
            let before = mean(&self.blocks[i - 7..i - 2]);
            let after = mean(&self.blocks[i + 2..i + 7]);
            let inside = self.ranges[j].iter().any(|&(s, e)| s < i && i < e);
            let across = if inside {
                before.min(after).sqrt()
            } else {
                0.0
            };
            let wrong_side = if j == 0 { after } else { before };
            let pressure = mean(&self.blocks[i - 2..i + 2]);
            (pressure + 0.8 * across + 0.25 * wrong_side, pressure)
        };
        let cost = |i: usize| {
            let distance = (i as f32 * self.dt - center).abs() / (n as f32 * self.dt);
            let (left, x) = edge(i, 0);
            let (right, y) = edge(i, 1);
            let overlap = x.min(y);
            let loss = left
                + right
                + 0.75 * overlap
                + 0.60 * missed[i] / period.max(0.35)
                + 0.8 * distance
                + 1.8 * distance * distance;
            (loss, x.max(y))
        };
        let margin = (n / 7).max(8);
        let current = ((center / self.dt).round() as usize).clamp(7, n - 7);
        let (price, _) = cost(current);
        let (i, (score, peak)) = (margin..n - margin)
            .map(|i| (i, cost(i)))
            .min_by(|(_, x), (_, y)| x.0.total_cmp(&y.0))?;
        let at = i as f32 * self.dt;
        if price - score < 0.25 || (at - center).abs() < 0.22 || peak > 0.54 {
            return None;
        }
        let mut radius = 2;
        while radius < 6
            && [i - radius - 1, i + radius]
                .iter()
                .all(|&k| self.blocks[k].activity.iter().all(|&x| x < 0.4))
        {
            radius += 1;
        }
        Some(super::handover::Cut {
            at,
            width: (radius as f32 * 1.7 * self.dt).max(0.16),
        })
    }

    fn silence(&self, presence: &[[f32; 2]]) -> f32 {
        let mut sum = 0.0;
        let mut span = 0.0_f32;
        let mut longest = 0.0_f32;
        for (block, gain) in self.blocks.iter().zip(presence) {
            let [x, y] = block.activity;
            let expected = super::smooth(0.50, 0.84, x.min(y));
            let lead = (x * gain[0]).max(y * gain[1]);
            let hole = expected * (1.0 - super::smooth(0.12, 0.50, lead));
            sum += hole;
            span = (span + self.dt * (2.0 * hole - 1.0)).max(0.0);
            longest = longest.max(span);
        }
        1.45 * sum / self.blocks.len().max(1) as f32 + 0.24 * super::smooth(0.08, 0.40, longest)
    }

    fn unfinished_reply(&self, presence: &[[f32; 2]]) -> f32 {
        let lead = |i: usize| {
            let b = &self.blocks[i];
            super::smooth(0.35, 0.78, b.activity[0]) * super::smooth(0.004, 0.020, b.voice[0])
        };
        let heard = |i: usize| lead(i) * super::smooth(0.14, 0.72, presence[i][0]);
        let mut pause = 0;
        let mut worst = 0.0_f32;
        for i in 0..self.blocks.len() {
            if lead(i) < 0.22 {
                pause += 1;
                continue;
            }
            let end = i - pause;
            let gap = pause as f32 * self.dt;
            pause = 0;
            if !(0.16..=1.2).contains(&gap) || end < 10 {
                continue;
            }
            let earlier = (end - 10..end).map(heard).sum::<f32>();
            if earlier < 5.0 {
                continue;
            }
            let mut onset = 0.0;
            let mut kept = 0.0;
            let mut dropped = 0.0;
            let mut quiet = 0;
            for j in i..(i + 45).min(self.blocks.len()) {
                let voice = lead(j);
                quiet = if voice < 0.22 { quiet + 1 } else { 0 };
                if quiet >= 5 {
                    break;
                }
                let audible = heard(j);
                if j - i < 10 {
                    onset += audible * self.dt;
                }
                kept += audible * self.dt;
                dropped += (voice - audible) * self.dt;
            }
            let fragment = super::smooth(0.07, 0.24, onset)
                * super::smooth(0.18, 0.55, dropped)
                * (1.0 - super::smooth(0.55, 1.10, kept));
            worst = worst.max(fragment);
        }
        0.24 * worst
    }

    fn lost_lead(&self, presence: &[[f32; 2]], mix: &[f32]) -> f32 {
        if self.ranges.iter().any(Vec::is_empty) || self.step == 0 {
            return 0.0;
        }
        let mut expected = 0.0_f32;
        let mut rendered = [0.0_f32; 2];
        let mut total = 0.0;
        let mut span = 0.0_f32;
        let mut longest = 0.0_f32;
        let mut energy = 0.0;
        let follow = 1.0 - (-self.dt / 0.105).exp();
        let context = (0.40 / self.dt).round().max(1.0) as usize;
        for (index, ((block, gains), audio)) in self
            .blocks
            .iter()
            .zip(presence)
            .zip(mix.chunks(self.step))
            .enumerate()
        {
            let count = audio.len().div_ceil(self.stride);
            let power = audio
                .iter()
                .step_by(self.stride)
                .map(|x| x * x)
                .sum::<f32>()
                / count as f32;
            energy += follow * (power - energy);
            expected += follow * (block.voice[1].powi(2) - expected);
            for j in 0..2 {
                let p = block.voice[j].powi(2);
                rendered[j] += follow * (p * gains[j].powi(2) - rendered[j]);
            }
            let floor = (energy + 0.0004).sqrt();
            let next = &self.blocks[index..(index + context).min(self.blocks.len())];
            let line = next.iter().map(|b| b.voice[1].powi(2)).sum::<f32>() / context as f32;
            let available = expected.min(line).sqrt() / floor;
            let heard = rendered[0].max(rendered[1]).sqrt() / floor;
            let gap =
                super::smooth(0.32, 0.55, available) * (1.0 - super::smooth(0.12, 0.38, heard));
            total += gap * self.dt;
            span = (span + self.dt * (2.0 * gap - 1.0)).max(0.0);
            longest = longest.max(span);
        }
        0.065 * total.min(2.0) + 0.085 * super::smooth(0.16, 0.60, longest)
    }

    pub(in crate::crossfade) fn loss(&self, a: Deck<'_>, b: Deck<'_>, mix: &[f32]) -> f32 {
        if self.ranges.iter().all(Vec::is_empty) {
            return 0.0;
        }
        let presence = self.presence(a, b, mix);
        let mut double = 0.0;
        let mut interrupted = 0.0;
        let mut weight = 0.0_f32;
        let mut stretch = 0.0;
        for (index, block) in self.blocks.iter().enumerate() {
            let gain = presence[index];
            let audible = [0, 1].map(|i| gain[i] * block.activity[i]);
            double += (audible[0].min(audible[1]) - 0.16).max(0.0);
            for (p, speed) in audible.iter().zip(block.speed) {
                stretch += p * (speed - 0.032).max(0.0).powi(2);
            }
            if self.phrase.contains(&index) {
                let lead = block.activity[0].powi(2);
                interrupted += lead * (0.75 - gain[0]).max(0.0).powi(2);
                weight += lead;
            }
        }
        let mut incomplete = 0.0_f32;
        let mut lost = 0.0;
        for (j, lines) in self.ranges.iter().enumerate() {
            for &(start, end) in lines {
                let mut total = 0.0;
                let mut kept = 0.0;
                for (i, p) in presence.iter().enumerate().take(end).skip(start) {
                    let activity = self.blocks[i].activity;
                    total += activity[j];
                    kept += activity[j] * (p[j] * 1.3).min(1.0);
                    lost += activity[j] * (1.0 - activity[1 - j]).powi(2) * (0.55 - p[j]).max(0.0);
                }
                let fraction = kept / total.max(0.01);
                incomplete =
                    incomplete.max(4.0 * fraction * (1.0 - fraction) * (total / 17.0).min(1.0));
            }
        }
        interrupted / weight.max(1.0)
            + self.silence(&presence)
            + self.lost_lead(&presence, mix)
            + self.unfinished_reply(&presence)
            + 0.15 * incomplete
            + (2.6 * double + 0.85 * lost + 35.0 * stretch) / self.blocks.len().max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_copy_of_the_accompaniment_does_not_create_a_vocal_phrase() {
        let n = 32_000;
        let tone = |w: f32| {
            (0..n)
                .map(|i| 0.1 * (w * i as f32).sin())
                .collect::<Vec<_>>()
        };
        let bed = tone(0.13);
        let voice = tone(0.27);
        let empty = vec![0.0; n];
        let singer = Deck {
            pcm: &voice,
            vocals: &voice,
            harmonic: &empty,
            bass: Some(&empty),
        };
        for polarity in [0.35, -0.35] {
            let spill: Vec<_> = bed.iter().map(|x| polarity * x).collect();
            let instrumental = Deck {
                pcm: &bed,
                vocals: &spill,
                harmonic: &bed,
                bass: Some(&empty),
            };
            let lines = Lines::analyze(instrumental, singer, 8_000, 1, 0.5, [None, None]);
            assert!(lines.ranges[0].is_empty());
            assert_eq!(lines.ranges[1], vec![(0, 100)]);
            let mix: Vec<_> = bed.iter().zip(&voice).map(|(x, y)| x + y).collect();
            assert!(lines.loss(instrumental, singer, &mix) < 0.01);
            let independent = Deck {
                pcm: &mix,
                vocals: &voice,
                ..instrumental
            };
            let lines = Lines::analyze(independent, instrumental, 8_000, 1, 0.5, [None, None]);
            assert_eq!(lines.ranges[0], vec![(0, 100)]);
            assert!(lines.ranges[1].is_empty());
        }
    }

    #[test]
    fn rejects_a_new_word_that_would_be_cut_off_after_a_breath() {
        let mut lines = Lines { dt: 0.04, ..Default::default() };
        for i in 0..95 {
            let x = if (30..36).contains(&i) { 0.0 } else { 0.95 };
            lines.blocks.push(Block {
                projections: [[0.0; 4]; 2],
                activity: [x, 0.0],
                speed: [0.0; 2],
                voice: [x * 0.10, 0.0],
            });
        }
        let cost = |stop| {
            let mut heard = vec![[1.0, 0.0]; 95];
            heard[stop..].fill([0.0, 1.0]);
            lines.unfinished_reply(&heard)
        };
        assert_eq!(cost(33), 0.0);
        assert!(cost(45) > 0.2);
        assert_eq!(cost(95), 0.0);
    }

    #[test]
    fn keeps_an_unanswered_line_until_a_rest_but_yields_to_a_reply() {
        let mut lines = Lines {
            dt: 0.04,
            ranges: [vec![(20, 84)], vec![]],
            ..Default::default()
        };
        for i in 0..120 {
            let sung = if (20..84).contains(&i) { 0.93 } else { 0.0 };
            lines.blocks.push(Block {
                projections: [[0.0; 4]; 2],
                activity: [sung, 0.0],
                speed: [0.0; 2],
                voice: [sung * 0.08, 0.0],
            });
        }
        let cut = lines.carry(0.7, 0.5).unwrap();
        assert!((3.36..=3.55).contains(&cut.at));
        assert!(lines.carry(3.2, 0.5).is_none());
        for b in &mut lines.blocks[87..] {
            b.activity[0] = 0.95;
            b.voice[0] = 0.08;
        }
        let short_rest = lines.carry(0.7, 0.5).unwrap();
        assert!((3.36..=3.55).contains(&short_rest.at));
        lines.ranges[0] = vec![(0, 7), (20, 84)];
        for b in &mut lines.blocks[..7] {
            b.activity[0] = 0.9;
            b.voice[0] = 0.08;
        }
        assert!(lines.carry(0.7, 0.5).is_none());
        lines.ranges[0].remove(0);
        for b in &mut lines.blocks[40..52] {
            b.activity[1] = 0.90;
            b.voice[1] = 0.06;
        }
        assert!(lines.carry(0.7, 0.5).is_none());
    }

    #[test]
    fn looks_beyond_the_nearby_syllables_for_a_shared_breath() {
        let n = 200;
        let mut lines = Lines {
            dt: 0.04,
            ranges: [vec![(0, 50), (62, n)], vec![(0, 50), (62, n)]],
            ..Default::default()
        };
        for i in 0..n {
            lines.blocks.push(Block {
                projections: [[0.0; 4]; 2],
                activity: if (50..62).contains(&i) {
                    [0.0; 2]
                } else {
                    [0.91; 2]
                },
                speed: [0.0; 2],
                voice: [0.0; 2],
            });
        }
        let cut = lines.breath(4.0, 0.5).unwrap();
        assert!(
            cut.at - cut.width * 0.5 >= 2.0 && cut.at + cut.width * 0.5 <= 2.48,
            "{cut:?}"
        );
        assert!(lines.breath(cut.at, 0.5).is_none());
        let mut heard = vec![[1.0, 0.0]; n];
        heard[50..62].fill([0.0, 0.0]);
        assert_eq!(lines.silence(&heard), 0.0);
        heard[102..113].fill([0.0, 0.0]);
        assert!(lines.silence(&heard) > 0.22);
        for b in &mut lines.blocks {
            b.activity[0] = 0.0;
        }
        assert_eq!(lines.silence(&heard), 0.0);
    }

    #[test]
    fn an_immediate_reply_cannot_erase_the_end_of_a_sung_word() {
        let n = 16000;
        let lead: Vec<_> = (0..n)
            .map(|i| {
                if i < 8000 {
                    0.12 * (i as f32 * 0.24).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let reply: Vec<_> = (0..n).map(|i| 0.16 * (i as f32 * 0.13).sin()).collect();
        let zero = vec![0.0; n];
        let a = Deck {
            pcm: &lead,
            vocals: &lead,
            harmonic: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &reply,
            vocals: &reply,
            ..a
        };
        let lines = Lines::analyze(a, b, 8000, 1, 0.5, [None, None]);
        let mut active = vec![0.92; 50];
        active[7..10].fill(0.0);
        let mut cut = reply.clone();
        cut[..400].copy_from_slice(&lead[..400]);
        let (loss, time) = lines.interrupted_entry(a, b, &cut, &active);
        assert!(loss > 0.7 && (time.unwrap() - 1.0).abs() < 0.08);
        assert_eq!(lines.interrupted_entry(a, b, &lead, &active), (0.0, None));
        active[..10].fill(0.0);
        assert_eq!(lines.interrupted_entry(a, b, &cut, &active), (0.0, None));
    }

    #[test]
    fn interleaved_answers_require_free_space_and_keep_the_same_timing() {
        let n = 64000;
        let mut lead = vec![0.0; n];
        let mut answer = lead.clone();
        let zero = lead.clone();
        for i in 0..n {
            if (4000..12000).contains(&i) || (22800..29000).contains(&i) {
                lead[i] = (i as f32 * 0.11).sin() * 0.18;
            }
            if (14600..19600).contains(&i) {
                answer[i] = (i as f32 * 0.24).sin() * 0.19;
            }
        }
        let a = Deck {
            pcm: &lead,
            vocals: &lead,
            harmonic: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &answer,
            vocals: &answer,
            ..a
        };
        let lines = Lines::analyze(a, b, 8000, 1, 0.5, [None, None]);
        let mut mixed = lead.clone();
        let before = lines.loss(a, b, &mixed);
        assert!(lines.restore(a, b, &mut mixed, 1, 8.0, &[]));
        assert!(lines.loss(a, b, &mixed) < before);
        assert_eq!(mixed[..14600], lead[..14600]);
        assert_eq!(mixed[19600..], lead[19600..]);
        assert!(mixed[15000..19000].iter().any(|x| x.abs() > 0.12));
        assert!(!lines.restore(a, b, &mut mixed, 1, 8.0, &[]));
        assert!(!lines.restore(a, b, &mut lead.clone(), 1, 8.0, &[(2.0, 0.9)]));
        let competing = Lines::analyze(b, b, 8000, 1, 0.5, [None, None]);
        assert!(!competing.restore(b, b, &mut lead.clone(), 1, 8.0, &[]));
    }

    #[test]
    fn keeps_the_lead_across_repeated_answers_only_while_singing() {
        let v: Vec<_> = (0..32000).map(|i| (i as f32 * 0.14).sin() * 0.18).collect();
        let zero = vec![0.0; v.len()];
        let a = Deck {
            pcm: &v,
            vocals: &v,
            harmonic: &zero,
            bass: Some(&zero),
        };
        let b = Deck {
            pcm: &zero,
            vocals: &zero,
            ..a
        };
        let mut lines = Lines::analyze(a, b, 8000, 1, 0.5, [None, None]);
        let mut cut = v.clone();
        cut[16000..].fill(0.0);
        let before = lines.loss(a, b, &cut);
        lines.protect_phrase(0.0, 1.9);
        assert!((before - lines.loss(a, b, &cut)).abs() < 0.001);
        lines.protect_phrase(2.0, 3.8);
        assert!(lines.loss(a, b, &cut) > before + 0.4);
        assert!(lines.loss(a, b, &v) < 0.001);
    }

    #[test]
    fn a_covered_line_can_be_heard_on_either_deck_but_a_breath_needs_no_voice() {
        let n = 100;
        let mut lines = Lines {
            dt: 0.04,
            step: 320,
            stride: 1,
            ranges: [vec![(0, n)], vec![(0, n)]],
            ..Default::default()
        };
        for _ in 0..n {
            lines.blocks.push(Block {
                projections: [[0.0; 4]; 2],
                activity: [0.9; 2],
                speed: [0.0; 2],
                voice: [0.08; 2],
            });
        }
        let mix = vec![0.13; 320 * n];
        let mut handoff = vec![[1.0, 0.0]; n];
        handoff[50..].fill([0.0, 1.0]);
        assert!(lines.lost_lead(&handoff, &mix) < 0.001);
        handoff[49..51].fill([0.0, 0.0]);
        assert!(lines.lost_lead(&handoff, &mix) < 0.005);
        handoff[40..60].fill([0.06, 0.0]);
        assert!(lines.lost_lead(&handoff, &mix) > 0.08);
        let mut rest = handoff.clone();
        rest[60..].fill([1.0, 0.0]);
        for b in &mut lines.blocks[40..] {
            b.voice[1] = 0.0;
        }
        assert!(lines.lost_lead(&rest, &mix) < 0.001);
        for b in &mut lines.blocks[60..] {
            b.voice[1] = 0.08;
        }
        for b in &mut lines.blocks[40..60] {
            b.voice = [0.0, 0.0];
        }
        assert!(lines.lost_lead(&handoff, &mix) < 0.001);
    }

    #[test]
    fn hears_a_partial_word_a_second_singer_and_stretched_exposed_vocals() {
        let n = 32000;
        let lead = |f: f32| {
            (0..n)
                .map(|i| 0.17 * (i as f32 * f).sin())
                .collect::<Vec<_>>()
        };
        let x = lead(0.172);
        let y = lead(0.268);
        let silent = vec![0.0; n];
        let first = Deck {
            pcm: &x,
            vocals: &x,
            harmonic: &silent,
            bass: Some(&silent),
        };
        let other = Deck {
            pcm: &y,
            vocals: &y,
            ..first
        };
        let duo: Vec<_> = x.iter().zip(&y).map(|(a, b)| a + b).collect();
        let mut cut = x.clone();
        cut[n / 2..].fill(0.0);
        let lines = Lines::analyze(first, other, 8000, 1, 0.5, [None, None]);
        let voices = [0.95; 100];
        let conflict = |mix: &[f32]| lines.competing_lines(first, other, mix, [&voices, &voices]);
        assert!(conflict(&x) < 0.05);
        assert!(conflict(&duo) > 0.65);
        assert!(conflict(&silent) > 0.65);
        assert!(lines.opening_loss(first, other, &x, &voices) > 0.85);
        let mut delayed = y.clone();
        delayed[..6400].fill(0.0);
        assert!(lines.opening_loss(first, other, &delayed, &voices) < 0.15);
        let mut breath = voices;
        breath[..20].fill(0.0);
        assert!(lines.opening_loss(first, other, &delayed, &breath) < 0.01);
        assert!(lines.opening_loss(first, other, &y, &voices) < 0.01);
        assert_eq!(lines.opening_loss(first, other, &x, &voices[..7]), 0.0);
        let test_word = |pcm: &[f32], activity: &[f32]| {
            lines.exposed_word(first, other, pcm, activity).unwrap()
        };
        assert!(test_word(&delayed, &voices).1 > 0.95);
        assert!(test_word(&delayed, &breath).1 < 0.01);
        assert!(test_word(&y, &voices).1 < 0.01);
        assert!(lines
            .exposed_word(first, Deck { pcm: &duo, ..other }, &delayed, &voices)
            .is_none());
        let clean = lines.loss(first, other, &x);
        assert!(lines.loss(first, other, &duo) > clean + 0.25);
        assert!(lines.loss(first, other, &cut) > clean + 0.1);
        let curve = Tempo {
            ratio: 1.13,
            end_ratio: 1.0,
            hold: 0.0,
            release: 4.0,
            ramp_offset: Some(0.0),
            drift: Default::default(),
        };
        let slow = Lines::analyze(first, other, 8000, 1, 0.5, [Some(curve), None]);
        assert!(slow.loss(first, other, &x) > clean + 0.04);
    }
}
