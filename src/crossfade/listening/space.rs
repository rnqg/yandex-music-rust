use super::{mean, profile, Frame};
use crate::crossfade::{advanced::PEAK_CEILING, meter};

fn soft(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(in crate::crossfade) fn preserve_rest(
    deck: crate::crossfade::arrangement::Deck<'_>,
    incoming: &[f32],
    output: &mut [f32],
    rate: u32,
    channels: usize,
) {
    let step = (rate as usize / 100).max(1) * channels;
    let n = incoming.len().min(deck.pcm.len()).min(output.len()) / step;
    if n < 180 || deck.bass.is_none() {
        return;
    }
    let power = |x: &[f32]| x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
    let similarity = |x: &[f32], y: &[f32]| {
        let cross = x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>() / x.len() as f32;
        cross / (power(x) * power(y) + 1e-14).sqrt()
    };
    let mut start = 0;
    for (i, block) in incoming.chunks_exact(step).take(n - 30).enumerate() {
        if power(block) < 0.0000015 {
            continue;
        }
        let from = start;
        start = i + 1;
        if from < n * 2 / 5 || !(16..=80).contains(&(i - from)) {
            continue;
        }
        let before = (from - 25) * step..from * step;
        let after = i * step..(i + 25) * step;
        let gap = from * step..i * step;
        let led_by_next = |span: std::ops::Range<usize>| {
            let b = &incoming[span.clone()];
            let z = &output[span];
            power(b) > 0.001 && power(z) > 0.0004 && similarity(b, z) > 0.82
        };
        if !led_by_next(before.clone()) || !led_by_next(after.clone())
            || power(&incoming[after.start..after.start + 8 * step]) < 0.003
            || deck.vocals[before.start..after.end].chunks_exact(step * 5).any(|s| power(s) > 0.00004)
        {
            continue;
        }
        let spill = power(&output[gap.clone()]);
        let surround = power(&output[before]).min(power(&output[after]));
        if spill < 0.000012 || spill > 0.32 * surround
            || similarity(&deck.pcm[gap.clone()], &output[gap.clone()]) < 0.60
        {
            continue;
        }
        let depth = 1.0 - (0.0000015 / spill).sqrt().clamp(0.025, 0.35);
        let len = gap.len() / channels;
        let fade = (len / 3).min(7 * step / channels) as f32;
        let release = (len / 4).min(4 * step / channels) as f32;
        for (j, frame) in output[gap].chunks_exact_mut(channels).enumerate() {
            let cut = soft(j as f32 / fade) * soft((len - j - 1) as f32 / release);
            for sample in frame {
                *sample *= 1.0 - depth * cut;
            }
        }
        #[cfg(test)]
        println!("protected rest {from} {i} {depth:.3}");
    }
}

pub(in crate::crossfade) fn clear_return(
    a: crate::crossfade::arrangement::Deck<'_>,
    b: &[f32],
    output: &mut [f32],
    rate: u32,
    channels: usize,
) -> f32 {
    let width = rate as usize / 20 * channels;
    let n = a.pcm.len().min(b.len()).min(output.len()) / width;
    if n < 60 {
        return 0.0;
    }
    let dot = |x: &[f32], y: &[f32]| {
        x.iter().zip(y).step_by(5).map(|(x, y)| x * y).sum::<f32>() * 5.0 / x.len() as f32
    };
    let blocks: Vec<_> = (0..n)
        .map(|i| {
            let at = i * width..(i + 1) * width;
            let x = &a.pcm[at.clone()];
            let y = &b[at.clone()];
            let z = &output[at.clone()];
            let v = &a.vocals[at];
            let (xx, yy, zz, vv) = (dot(x, x), dot(y, y), dot(z, z), dot(v, v));
            let corr = |u: &[f32], p: f32| dot(u, z) / (p * zz + 1e-10).sqrt();
            [
                corr(x, xx),
                corr(y, yy),
                xx,
                yy,
                zz,
                corr(v, vv).abs() * (vv / (vv + 0.00006)).sqrt(),
            ]
        })
        .collect();
    let mean = |i: usize, count: usize, j: usize| {
        blocks[i..i + count].iter().map(|b| b[j]).sum::<f32>() / count as f32
    };
    let mut chosen = None;
    let mut weight = 0.0;
    for i in n / 2..n - 18 {
        let start = mean(i, 4, 1);
        let incoming = mean(i, 4, 3);
        if start < 0.82
            || mean(i, 4, 0) > 0.36
            || incoming < 0.00025
            || mean(i - 8, 6, 0) < 0.68
            || mean(i - 8, 6, 2) < 6.0 * incoming
        {
            continue;
        }
        let Some(end) =
            (i + 10..(i + 54).min(n - 5)).find(|&j| mean(j, 5, 1) > 0.94 && mean(j, 5, 0) < 0.15)
        else {
            continue;
        };
        if blocks[i..end].iter().any(|b| b[5] > 0.48) || mean(i, end - i, 3) < 0.00018 {
            continue;
        }
        let severity = (i + 4..end - 3)
            .map(|j| {
                let x = mean(j, 4, 0);
                let y = mean(j, 4, 1);
                let gain = mean(j, 4, 4);
                let bed = mean(j, 4, 3);
                if x < 0.42
                    || y > 0.72
                    || bed < 0.000012
                    || gain < 0.00018
                    || mean(j, 4, 2) < 5.0 * bed
                {
                    return 0.0;
                }
                (x - mean(i, 4, 0)).max(0.0) * (start - y).max(0.0)
            })
            .fold(0.0, f32::max);
        if severity > weight && severity > 0.11 {
            chosen = Some((i, end));
            weight = severity;
        }
    }
    let Some((i, end)) = chosen else {
        return 0.0;
    };
    let range = i * width..(end + 4) * width;
    let dry = &b[range.clone()];
    let out = &mut output[range];
    let mut best = weight;
    let mut winner = None;
    for amount in [0.62, 0.80, 0.94] {
        let mut candidate = out.to_vec();
        let mut cost = 0.0_f32;
        let mut levels = vec![1.0];
        for j in i..end + 4 {
            let from = j.saturating_sub(2);
            let len = 5.min(n - from);
            let balance = (mean(from, len, 4) / (mean(from, len, 3) + 0.000003)).sqrt();
            levels.push(balance.clamp(0.66, 2.4));
        }
        for (frame, x) in candidate.chunks_exact_mut(channels).enumerate() {
            let u = frame as f32 / (width / channels) as f32;
            let j = u as usize;
            let env = soft(u / 5.0) * soft((levels.len() as f32 - 1.0 - u) / 6.0);
            let gain = levels[j] + (levels[j + 1] - levels[j]) * soft(u.fract());
            for (ch, s) in x.iter_mut().enumerate() {
                *s += env * amount * (gain * dry[frame * channels + ch] - *s);
            }
        }
        for j in i + 4..end - 3 {
            let at = (j - i) * width..(j - i + 4) * width;
            let block = &candidate[at.clone()];
            let corr = |s: &[f32]| dot(s, block) / (dot(s, s) * dot(block, block) + 1e-10).sqrt();
            let x = corr(&a.pcm[j * width..(j + 4) * width]);
            let y = corr(&dry[at]);
            cost = cost.max((x - mean(i, 4, 0)).max(0.0) * (mean(i, 4, 1) - y).max(0.0));
        }
        for (old, new) in out
            .chunks_exact(width * 3)
            .zip(candidate.chunks_exact(width * 3))
        {
            let diff = 10.0 * ((dot(new, new) + 0.00001) / (dot(old, old) + 0.00001)).log10();
            cost += 0.012 * (diff.abs() - 1.6).max(0.0).powi(2);
        }
        if cost + 0.015 < best
            && meter::peaks(&candidate, channels, width)
                .iter()
                .all(|&x| x <= PEAK_CEILING)
        {
            winner = Some(candidate);
            best = cost;
        }
    }
    if let Some(selected) = winner {
        #[cfg(test)]
        println!("late return {i} {end} risk {weight:.3} -> {best:.3}");
        out.copy_from_slice(&selected);
    }
    best
}

fn boundary(a: &[f32], b: &[f32], output: &[f32], block: usize) -> Option<usize> {
    let corr = |x: &[f32], y: &[f32]| {
        let mut xx = 0.0;
        let mut yy = 0.0;
        let mut xy = 0.0;
        for (&u, &v) in x.iter().zip(y) {
            xx += u * u;
            yy += v * v;
            xy += u * v;
        }
        xy / (xx * yy + 1.0e-8).sqrt()
    };
    let coefs: Vec<_> = a
        .chunks_exact(block)
        .zip(b.chunks_exact(block))
        .zip(output.chunks_exact(block))
        .map(|((x, y), z)| {
            let power = |w: &[f32]| w.iter().map(|t| t * t).sum::<f32>() / block as f32;
            (corr(x, z), corr(y, z), power(x), power(y), power(z))
        })
        .collect();
    let avg = |s: &[(f32, f32, f32, f32, f32)]| {
        let n = s.len() as f32;
        let sum = s.iter().fold([0.0; 5], |[a, b, c, d, e], v| {
            [a + v.0, b + v.1, c + v.2, d + v.3, e + v.4]
        });
        sum.map(|x| x / n)
    };
    (22..coefs.len().saturating_sub(36))
        .filter_map(|i| {
            let pre = avg(&coefs[i - 9..i - 2]);
            let post = avg(&coefs[i + 2..i + 9]);
            let later = avg(&coefs[i + 9..i + 22]);
            let gap = (pre[0] - post[0]).min(post[1] - pre[1]);
            let tail = post[4].min(later[4]);
            let contrast = pre[2] / (post[3] + 0.00001);
            if gap < 0.52
                || pre[0] < 0.82
                || post[1] < 0.80
                || later[1] < 0.76
                || contrast < 2.0
                || pre[4] < 0.0008
                || tail < 0.0002
                || tail > pre[4] * 1.05
                || coefs[i - 4..i + 24].iter().any(|p| p.4 < 0.00002)
            {
                return None;
            }
            Some((i, gap))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|p| p.0)
}

fn wash(a: &[f32], pivot: usize, rate: u32, channels: usize) -> Vec<f32> {
    let n = a.len() / channels;
    let mut lines = [
        0.0297, 0.0371, 0.0411, 0.0437, 0.0531, 0.0613, 0.0719, 0.0797,
    ]
    .map(|s| vec![0.0; (rate as f32 * s).round() as usize | 1]);
    let decay = lines
        .each_ref()
        .map(|line| 10.0_f32.powf(-3.0 * line.len() as f32 / (rate as f32 * 1.65)));
    let mut bass = [0.0; 2];
    let mut damping = [0.0; 8];
    let poles = [310.0, 3350.0].map(|hz| 1.0 - (-std::f32::consts::TAU * hz / rate as f32).exp());
    let mut result = vec![0.0; a.len()];
    for i in 0..n {
        let t = (i as f32 - pivot as f32) / rate as f32;
        let input = soft((t + 0.95) / 0.38) * soft(-t / 0.18);
        let tap = soft((t + 0.42) / 0.65) * soft((1.70 - t) / 0.60);
        let source: [f32; 2] = std::array::from_fn(|ch| {
            let x = a[i * channels + ch % channels] * input;
            bass[ch] += poles[0] * (x - bass[ch]);
            x - bass[ch]
        });
        let mut old: [f32; 8] = std::array::from_fn(|k| lines[k][i % lines[k].len()]);
        for ch in 0..channels {
            result[i * channels + ch] =
                tap * (old[ch] - old[ch + 2] + old[ch + 4] - old[ch + 6]) * 0.5;
        }
        for width in [1, 2, 4] {
            for chunk in old.chunks_exact_mut(2 * width) {
                for j in 0..width {
                    let x = chunk[j];
                    let y = chunk[j + width];
                    chunk[j] = x + y;
                    chunk[j + width] = x - y;
                }
            }
        }
        for k in 0..8 {
            let j = i % lines[k].len();
            damping[k] += poles[1] * (old[k] - damping[k]);
            lines[k][j] = 0.5 * source[k % 2] + decay[k] * damping[k] * 0.35355338;
        }
    }
    result
}

fn motion(data: &[Frame], pivot: usize) -> f32 {
    let mut cost = 0.0;
    for width in [3, 6, 10] {
        let mut worst = 0.0_f32;
        for i in pivot - 7..=pivot + 18 {
            let l = mean(&data[i - width..i]);
            let r = mean(&data[i..i + width]);
            let jump = l.texture(r) + 0.05 * (l.level() - r.level()).abs();
            worst = worst.max(jump);
        }
        cost += worst;
    }
    cost
}

pub(in crate::crossfade) fn release(
    a: &[f32],
    b: &[f32],
    output: &mut [f32],
    rate: u32,
    channels: usize,
) {
    let hop = rate as usize / 20;
    let width = hop * channels;
    let Some(at) = boundary(a, b, output, width) else {
        return;
    };
    let begin = (at - 21) * width;
    let stop = (at + 35) * width;
    let segment = &mut output[begin..stop];
    let wash = wash(&a[begin..stop], 21 * hop, rate, channels);
    let energy = |v: &[f32]| v[24 * width..34 * width].iter().map(|x| x * x).sum::<f32>();
    let gain = (energy(segment) / (energy(&wash) + 0.00001)).sqrt();
    let base = profile(segment, rate, channels);
    let original = motion(&base, 21);
    let mut best = original;
    let mut selected = None;
    for relative in [0.20, 0.38, 0.55] {
        let level = (gain * relative).min(1.05);
        let candidate: Vec<_> = segment
            .iter()
            .zip(&wash)
            .map(|(x, y)| x + level * y)
            .collect();
        if candidate.iter().any(|x| x.abs() > PEAK_CEILING) {
            continue;
        }
        let frames = profile(&candidate, rate, channels);
        let cost = motion(&frames, 21) + 0.08 * relative * relative;
        if cost + 0.012 >= best
            || frames
                .iter()
                .zip(&base)
                .any(|(x, y)| (x.level() - y.level()).abs() > 2.6)
        {
            continue;
        }
        if meter::peaks(&candidate, channels, width)
            .iter()
            .any(|x| *x > PEAK_CEILING)
        {
            continue;
        }
        selected = Some(candidate);
        best = cost;
    }
    if let Some(chosen) = selected {
        #[cfg(test)]
        println!(
            "diffuse {:.2} cost {original:.3} -> {best:.3}",
            at as f32 / 20.0
        );
        segment.copy_from_slice(&chosen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn written_stop_before_a_drop_requires_a_real_handover_and_no_words() {
        use crate::crossfade::arrangement::Deck;
        let n = 32000;
        let guitar: Vec<_> = (0..n).map(|i| 0.04 * (i as f32 * 0.14).sin()).collect();
        let gap = 16000..19200;
        let beat: Vec<_> = (0..n).map(|i| {
            if gap.contains(&i) { 0.0 } else { 0.22 * (i as f32 * 0.046).sin() }
        }).collect();
        let silent = vec![0.0; n];
        let a = Deck { pcm: &guitar, vocals: &silent, bass: Some(&silent), harmonic: &guitar };
        let original: Vec<_> = guitar.iter().zip(&beat).map(|(x,y)| x + y).collect();
        let mut output = original.clone();
        preserve_rest(a, &beat, &mut output, 8000, 1);
        assert_eq!(output[..=gap.start], original[..=gap.start]);
        assert_eq!(output[gap.end - 1..], original[gap.end - 1..]);
        assert!(output[16700..18700].iter().all(|v| v.abs() < 0.004));
        assert!(output[gap.clone()].windows(2).all(|p| (p[1]-p[0]).abs() < 0.007));
        let mut exposed = guitar.clone();
        preserve_rest(a, &beat, &mut exposed, 8000, 1);
        assert_eq!(exposed, guitar);
        let mut words = original.clone();
        preserve_rest(Deck { vocals: &guitar, ..a }, &beat, &mut words, 8000, 1);
        assert_eq!(words, original);
        let mut breakdown = beat.clone();
        breakdown[gap].fill(0.006);
        preserve_rest(a, &breakdown, &mut words, 8000, 1);
        assert_eq!(words, original);
    }

    #[test]
    fn a_quiet_instrument_does_not_yield_to_an_already_faded_track() {
        use crate::crossfade::arrangement::Deck;
        let rate = 8000;
        let left: Vec<_> = (0..rate * 6)
            .map(|i| 0.28 * (i as f32 * 0.21).cos())
            .collect();
        let right: Vec<_> = (0..rate * 6)
            .map(|i| 0.045 * (i as f32 * 0.33).sin())
            .collect();
        let zero = vec![0.0; left.len()];
        let a = Deck {
            pcm: &left,
            vocals: &zero,
            harmonic: &left,
            bass: Some(&zero),
        };
        let mut mix = left.clone();
        let at = rate * 7 / 2;
        mix[at..].copy_from_slice(&right[at..]);
        let mut natural = mix.clone();
        assert_eq!(clear_return(a, &right, &mut natural, rate as u32, 1), 0.0);
        assert_eq!(natural, mix);
        for i in rate * 4..rate * 5 {
            mix[i] += left[i] * 0.22;
        }
        let mut line = mix.clone();
        clear_return(
            Deck { vocals: &left, ..a },
            &right,
            &mut line,
            rate as u32,
            1,
        );
        assert_eq!(line, mix);
        clear_return(a, &right, &mut mix, rate as u32, 1);
        let distance = |x: &[f32]| {
            x.iter()
                .zip(right.iter())
                .skip(rate * 4)
                .take(rate)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
        };
        assert!(distance(&mix) < 0.6 * distance(&line));
        assert_eq!(line[..at], mix[..at]);
        assert_eq!(line[rate * 11 / 2..], mix[rate * 11 / 2..]);
    }

    #[test]
    fn wash_is_band_limited_and_returns_to_dry_without_repeating_the_input() {
        let rate = 16000;
        let mut a = vec![0.0; rate * 3];
        a[rate / 2] = 1.0;
        let impulse = wash(&a, rate, rate as u32, 1);
        assert!(impulse[..rate / 2].iter().all(|x| *x == 0.0));
        assert!(impulse[rate..rate * 3 / 2]
            .iter()
            .any(|x| x.abs() > 1.0e-6_f32));
        assert!(impulse[rate * 27 / 10..].iter().all(|x| *x == 0.0));
        assert!(impulse.iter().all(|x| x.is_finite() && x.abs() < 1.0));
    }
    #[test]
    fn only_follows_a_real_transfer_of_the_foreground() {
        let a: Vec<_> = (0..48000).map(|i| (i as f32 * 0.25).sin() * 0.22).collect();
        let b: Vec<_> = (0..48000).map(|i| (i as f32 * 0.07).sin() * 0.10).collect();
        let mut mix = a.clone();
        assert!(boundary(&a, &b, &mix, 400).is_none());
        mix[24000..].copy_from_slice(&b[24000..]);
        assert!(boundary(&a, &b, &mix, 400).unwrap().abs_diff(60) <= 2);
        mix[24000..26000].fill(0.0);
        assert!(boundary(&a, &b, &mix, 400).is_none());
    }
}
