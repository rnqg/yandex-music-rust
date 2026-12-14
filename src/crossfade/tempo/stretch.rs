use super::Tempo;
use signalsmith_stretch::Stretch;

fn phase_match(wet: &mut [f32], dry: &[f32], rate: usize, channels: usize, start: bool) {
    let length = wet.len() / channels;
    let zone = rate * 70 / 1000;
    let span = rate * 16 / 1000;
    if length < zone * 3 || dry.len() / channels < zone {
        return;
    }
    let edge = if start { 0 } else { length - zone };
    let from = if start {
        0
    } else {
        dry.len() / channels - zone
    };
    let stride = (rate / 12000).max(1);
    let extent = (rate * 9 / 1000).min((length - zone - 4) / 160);
    let loss = |offset: usize, lag: isize, step: usize| {
        let p = (edge + offset).saturating_add_signed(lag);
        let mut energy = 0.0;
        let mut error = 0.0;
        for i in (0..span).step_by(step) {
            for c in 0..channels {
                let x = wet[(p + i) * channels + c];
                let y = dry[(from + offset + i) * channels + c];
                energy += x * x + y * y;
                error += (x - y).powi(2);
            }
        }
        let noise = 0.000002 * (span * channels / step) as f32;
        error / (energy + noise) + 0.18 * lag.unsigned_abs() as f32 / extent as f32
    };
    let step = (rate / 1000).max(1);
    let margin = rate * 12 / 1000;
    let mid = (zone - span) / 2;
    let anchors = [margin, mid, zone - span - margin];
    let best_dry = anchors
        .into_iter()
        .map(|pos| loss(pos, 0, stride))
        .fold(f32::INFINITY, f32::min);
    if best_dry < 0.095 {
        return;
    }
    let bound = extent as isize;
    let coarse = (rate / 18000).max(1);
    let mut best = best_dry;
    let mut shift = 0;
    for pos in anchors {
        let mut candidate = 0;
        let mut error = best_dry;
        for lag in (-bound..=bound).step_by(coarse) {
            let cost = loss(pos, lag, stride);
            if cost < error {
                error = cost;
                candidate = lag;
            }
        }
        let lo = (candidate - coarse as isize).max(-bound);
        let hi = (candidate + coarse as isize).min(bound);
        for lag in lo..=hi {
            let local = loss(pos, lag, 1);
            let neighborhood = 0.5 * (loss(pos - step * 2, lag, 1) + loss(pos + step * 2, lag, 1));
            let cost = 0.7 * local + 0.3 * neighborhood;
            if cost < best {
                best = cost;
                shift = lag;
            }
        }
    }
    if shift == 0 || best > 0.44 || best > best_dry * 0.65 {
        return;
    }
    let ramp = (shift.unsigned_abs() * 160)
        .max(rate / 6)
        .min(length - zone - 4);
    let n = zone + ramp;
    let origin = if start { 0 } else { length - n };
    let data = wet[origin * channels..(origin + n) * channels].to_vec();
    for frame in 0..n {
        let distance = if start { frame } else { n - 1 - frame };
        if distance < zone / 7 {
            continue;
        }
        let t = (distance.saturating_sub(zone) as f64 / ramp as f64).min(1.0);
        let idx = frame as f64 + shift as f64 * (1.0 - t * t * (3.0 - 2.0 * t));
        if idx < 1.0 || idx >= (n - 2) as f64 {
            continue;
        }
        let base = idx as usize;
        let f = (idx - base as f64) as f32;
        for ch in 0..channels {
            let at = |i: usize| data[i * channels + ch];
            let x = at(base - 1);
            let y = at(base);
            let z = at(base + 1);
            let w = at(base + 2);
            wet[(origin + frame) * channels + ch] = y + 0.5
                * f
                * ((z - x) + f * (2.0 * x - 5.0 * y + 4.0 * z - w + f * (3.0 * (y - z) + w - x)));
        }
    }
    let original = if start {
        &data[..zone * channels]
    } else {
        &data[data.len() - zone * channels..]
    };
    let reference = &dry[from * channels..(from + zone) * channels];
    let shifted = &wet[edge * channels..(edge + zone) * channels];
    let width = rate * 12 / 1000;
    let risk = |signal: &[f32]| {
        let Some(at) = join_position(signal, reference, rate, channels, width) else {
            return f32::INFINITY;
        };
        let mut worst = 0.0_f32;
        let hop = width / 4;
        for offset in (0..=width - hop).step_by(hop / 2) {
            let mut disagreement = 0.0;
            let mut energy = 0.0;
            for i in offset..offset + hop {
                let time = i as f32 / width as f32;
                let x = time * time * (3.0 - 2.0 * time);
                let x = if start { 1.0 - x } else { x };
                for j in (at + i) * channels..(at + i + 1) * channels {
                    let (a, b) = (signal[j], reference[j]);
                    disagreement += x * (1.0 - x) * (a - b).powi(2);
                    energy += (1.0 - x) * a * a + x * b * b;
                }
            }
            worst = worst.max(disagreement / (energy + 0.000001 * (hop * channels) as f32));
        }
        worst
    };
    let uncorrected = risk(original);
    if uncorrected < 0.10 || risk(shifted) >= 0.8 * uncorrected {
        wet[origin * channels..(origin + n) * channels].copy_from_slice(&data);
    }
}

fn join_position(
    a: &[f32],
    b: &[f32],
    rate: usize,
    channels: usize,
    width: usize,
) -> Option<usize> {
    let count = a.len() / channels;
    let loss = |i: usize| {
        let span = i * channels..(i + width) * channels;
        let mut energy = 0.0;
        let mut error = 0.0;
        for (&x, &y) in a[span.clone()].iter().zip(&b[span]) {
            energy += x * x + y * y;
            error += (x - y).powi(2);
        }
        error / (energy + 0.00001) + 0.12 * energy / (width * channels) as f32
    };
    (width..count.saturating_sub(2 * width))
        .step_by((rate / 1000).max(1))
        .min_by(|&i, &j| loss(i).total_cmp(&loss(j)))
}

fn handoff(wet: &mut [f32], dry: &[f32], rate: usize, channels: usize, start: bool) {
    phase_match(wet, dry, rate, channels, start);
    splice(wet, dry, rate, channels, start);
}

fn splice(
    wet: &mut [f32],
    dry: &[f32],
    rate: usize,
    channels: usize,
    start: bool,
) -> Option<(usize, usize)> {
    let count = (rate * 70 / 1000).min(wet.len().min(dry.len()) / (3 * channels));
    let samples = count * channels;
    let wet_offset = if start { 0 } else { wet.len() - samples };
    let dry_offset = if start { 0 } else { dry.len() - samples };
    let a = &mut wet[wet_offset..wet_offset + samples];
    let b = &dry[dry_offset..dry_offset + samples];
    let width = (rate * 12 / 1000).min(count / 3).max(1);
    let offset = join_position(a, b, rate, channels, width)?;
    let blend = |i: usize| {
        let t = (i.saturating_sub(offset) as f32 / width as f32).min(1.0);
        let x = t * t * (3.0 - 2.0 * t);
        if start { 1.0 - x } else { x }
    };
    let mut error = 0.0;
    let mut left = 0.0;
    let mut right = 0.0;
    let mut limit = 0.5_f32;
    for i in offset..offset + width {
        let x = blend(i);
        let w = 4.0 * x * (1.0 - x);
        for j in i * channels..(i + 1) * channels {
            let mixed = a[j] * (1.0 - x) + b[j] * x;
            if mixed.abs() > 0.69 && w > 0.0 {
                limit = limit.min((1.0 - (mixed / 0.98).powi(2)) / w);
            }
            left += w * a[j].powi(2);
            right += w * b[j].powi(2);
            error += w * (a[j] - b[j]).powi(2);
        }
    }
    let floor = 0.000002 * (width * channels) as f32;
    let balance = (4.0 * left.min(right) / (left + right + floor)).min(1.0);
    let loss = (0.5 * error * balance / (left + right + floor)).min(limit.max(0.0));
    for i in 0..count {
        let x = blend(i);
        let gain = (1.0 - 4.0 * x * (1.0 - x) * loss).sqrt().recip();
        for j in i * channels..(i + 1) * channels {
            a[j] = (a[j] * (1.0 - x) + b[j] * x) * gain;
        }
    }
    Some((wet_offset / channels + offset, width))
}

fn process(curve: Tempo, pcm: &[f32], rate: u32, channels: usize) -> Option<Vec<f32>> {
    let (input, output) = curve.frames(rate);
    if input.min(output) < rate as usize / 3 || !(8000..=96000).contains(&rate) {
        return None;
    }
    let mut stretch = Stretch::preset_default(channels as u32, rate);
    let pre = stretch.input_latency();
    let latency = stretch.output_latency();
    if pre >= input || latency >= output {
        return None;
    }
    let start_rate = curve.media_time(0.01) / 0.01;
    stretch.seek(&pcm[..pre * channels], f64::from(start_rate));
    let extra = (latency as f32 * curve.end_ratio).round() as usize;
    let needed = (input + pre + extra) * channels;
    let padded;
    let source = if pcm.len() >= needed {
        &pcm[..needed]
    } else {
        padded = {
            let mut frames = pcm.to_vec();
            frames.resize(needed, 0.0);
            frames
        };
        &padded
    };
    let mut out = vec![0.0; output * channels];
    let step = rate as usize / 100;
    let mut consumed = 0;
    for (i, dst) in out.chunks_mut(step * channels).enumerate() {
        let end = (i * step + dst.len() / channels).min(output);
        let next = if end == output {
            input
        } else {
            (curve.media_time(end as f32 / rate as f32) * rate as f32).round() as usize
        };
        if next < consumed || next > input {
            return None;
        }
        stretch.process(
            &source[(pre + consumed) * channels..(pre + next) * channels],
            dst,
        );
        consumed = next;
    }
    out.copy_within(latency * channels.., 0);
    stretch.process(
        &source[(pre + input) * channels..],
        &mut out[(output - latency) * channels..],
    );
    Some(out)
}

fn guard_attacks(curve: Tempo, dry: &[f32], wet: &mut [f32], rate: usize, channels: usize) {
    let hop = rate / 500;
    let stride = hop * channels;
    let power = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
    let before: Vec<_> = dry.chunks_exact(stride).map(power).collect();
    let mut last = 0;
    for i in 20..before.len().saturating_sub(6) {
        let peak = before[i..i + 3].iter().copied().fold(0.0, f32::max);
        if i < last || peak < 0.0009 || before[i] < 0.20 * peak {
            continue;
        }
        let pre = &before[i - 14..i];
        let high = pre[..12].iter().copied().fold(0.0, f32::max);
        let floor = (pre[..12].iter().sum::<f32>() / 12.0).max(0.25 * high);
        if peak < 12.0 * floor
            || before[i] < 4.0 * floor
            || before[i - 1] > 0.25 * peak
            || before[i - 2] > 0.12 * peak
            || high > 0.08 * peak
        {
            continue;
        }
        let center =
            (curve.output_time((i * hop) as f32 / rate as f32) * rate as f32).round() as usize;
        if center < 16 * hop || (center + 4 * hop) * channels > wet.len() {
            continue;
        }
        let at = center * channels;
        let attack = power(&wet[at..at + 3 * stride]);
        let leak = power(&wet[at - 10 * stride..at - 2 * stride]);
        if attack < 0.12 * peak || leak <= 1.8 * floor + 0.000001 {
            continue;
        }
        let safe = 0.15 + 0.65 * (high / (peak * 0.06)).min(1.0);
        let gain = ((floor + 0.000001) / leak).sqrt().clamp(safe, 1.0);
        let fade = |x: f32| {
            let t = x.clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        for (frame, sample) in wet[at - 14 * stride..at]
            .chunks_exact_mut(channels)
            .enumerate()
        {
            let time = frame as f32 / hop as f32;
            let depth = fade(time / 5.0) * fade((12.0 - time) / 2.0);
            for x in sample {
                *x *= 1.0 - depth * (1.0 - gain);
            }
        }
        last = i + 16;
    }
}

pub(super) fn render(curve: Tempo, pcm: &[f32], rate: u32, channels: usize) -> Option<Vec<f32>> {
    let mut out = process(curve, pcm, rate, channels)?;
    let (input, output) = curve.frames(rate);
    debug_assert_eq!(out.len(), output * channels);
    let pcm = &pcm[..input * channels];
    guard_attacks(curve, pcm, &mut out, rate as usize, channels);
    if curve.ratio == 1.0 && curve.ramp_offset == Some(0.0) {
        handoff(&mut out, pcm, rate as usize, channels, true);
    }
    if curve.end_ratio == 1.0 {
        handoff(&mut out, pcm, rate as usize, channels, false);
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_preserves_power_across_decorrelated_stereo_without_boosting_peaks() {
        let rate = 48000;
        let mut a = Vec::new();
        let mut b = Vec::new();
        for i in 0..rate {
            let phase = (i % 48) as f32 * std::f32::consts::TAU / 48.0;
            a.extend([0.3 * phase.cos(), 0.3 * phase.sin()]);
            b.extend([-0.3 * phase.sin(), 0.3 * phase.cos()]);
        }
        for start in [false, true] {
            let mut wet = a.clone();
            let (at, width) = splice(&mut wet, &b, rate, 2, start).unwrap();
            let center = 2 * (at + width / 2);
            let power = wet[center].powi(2) + wet[center + 1].powi(2);
            assert!((power - 0.09).abs() < 0.006, "{power}");
            let mut same = a.clone();
            splice(&mut same, &a, rate, 2, start).unwrap();
            assert!(same.iter().zip(&a).all(|(x, y)| (x - y).abs() < 1e-6));
            let mut hot = a.iter().map(|x| x * 3.2).collect::<Vec<_>>();
            let mut alt = b.iter().map(|x| x * 3.2).collect::<Vec<_>>();
            for j in (0..hot.len()).step_by(96) {
                hot[j] = 0.975;
                alt[j] = 0.975;
            }
            splice(&mut hot, &alt, rate, 2, start).unwrap();
            assert!(hot.iter().all(|v| v.abs() < 1.0));
        }
    }

    #[test]
    fn pre_echo_control_keeps_the_onset_stereo_and_natural_pickups() {
        let curve = Tempo {
            ratio: 1.10,
            end_ratio: 1.0,
            hold: 0.0,
            release: 2.0,
            ramp_offset: Some(0.0),
            drift: Default::default(),
        };
        let rate = 16000;
        let (input, output) = curve.frames(rate);
        let mut dry = vec![0.0; input * 2];
        let mut wet = vec![0.0; output * 2];
        let center = (curve.output_time(1.0) * rate as f32).round() as usize;
        dry[32000..32640].fill(0.5);
        for f in center - 320..center + 320 {
            let value = if f < center { 0.06 } else { 0.5 };
            wet[f * 2] = value;
            wet[f * 2 + 1] = -0.5 * value;
        }
        let reference = wet.clone();
        guard_attacks(curve, &dry, &mut wet, rate as usize, 2);
        assert!(wet[(center - 140) * 2] < 0.02);
        assert_eq!(&wet[center * 2..], &reference[center * 2..]);
        assert!(wet.as_chunks::<2>().0.iter().all(|p| p[0] == -2.0 * p[1]));
        dry[31936..32000].fill(0.20);
        let mut rising = reference.clone();
        guard_attacks(curve, &dry, &mut rising, rate as usize, 2);
        assert!(rising[(center - 140) * 2] < 0.02);
        assert_eq!(&rising[(center - 32) * 2..], &reference[(center - 32) * 2..]);
        dry[..32000].fill(0.18);
        let mut natural = reference.clone();
        guard_attacks(curve, &dry, &mut natural, rate as usize, 2);
        assert_eq!(natural, reference);
    }

    #[test]
    #[ignore = "compares rendered attacks with local isolated percussion and full stereo mixes"]
    fn measure_pre_echo() {
        let root = std::path::PathBuf::from(std::env::var_os("MUSIC_REFERENCE_STEMS").unwrap());
        for entry in std::fs::read_dir(root).unwrap() {
            let folder = entry.unwrap().path();
            if !folder.is_dir() {
                continue;
            }
            let mut pcm = Vec::<f32>::new();
            for stem in ["drums", "bass", "other", "vocals"] {
                let bytes = std::fs::read(folder.join(format!("{stem}.pcm"))).unwrap();
                pcm.resize(bytes.len() / 4, 0.0);
                for (value, b) in pcm.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *value += f32::from_le_bytes(*b);
                }
                if !matches!(stem, "drums" | "vocals") {
                    continue;
                }
                let rate = 44100;
                for ratio in [0.90, 1.10] {
                    let curve = Tempo {
                        ratio,
                        end_ratio: 1.0,
                        hold: 0.0,
                        release: 5.7,
                        ramp_offset: Some(0.0),
                        drift: Default::default(),
                    };
                    let mut wet = process(curve, &pcm, rate, 2).unwrap();
                    let before = wet.clone();
                    guard_attacks(curve, &pcm, &mut wet, rate as usize, 2);
                    let power = |p: &[f32]| p.iter().map(|v| v * v).sum::<f32>() / p.len() as f32;
                    let step = 440;
                    let p: Vec<_> = pcm.chunks_exact(step).map(power).collect();
                    let mut last = 0;
                    for i in 7..p.len() - 5 {
                        let avg = |s: &[f32]| s.iter().sum::<f32>() / s.len() as f32;
                        let rest = avg(&p[i - 5..i - 1]);
                        let hit = avg(&p[i..i + 2]);
                        if i < last || hit < 0.0004 || hit < rest * 10.0 || p[i] < rest * 4.0 {
                            continue;
                        }
                        last = i + 10;
                        let at = (curve.output_time((i * step / 2) as f32 / rate as f32)
                            * rate as f32)
                            .round() as usize
                            * 2;
                        if at + 4 * step > wet.len() {
                            break;
                        }
                        let db = |x: f32| 10.0 * (x + 1e-8).log10();
                        let excess = |s: &[f32]| db(power(&s[at - 4 * step..at - step])) - db(rest);
                        let attack = |s: &[f32]| db(power(&s[at..at + 2 * step])) - db(hit);
                        let source = if stem == "drums" { "drums" } else { "mixture" };
                        println!(
                            "ONSET {source} {ratio} {:.3} {:.3} {:.3} {:.3}",
                            excess(&before),
                            excess(&wet),
                            attack(&before),
                            attack(&wet)
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "compares release joins on captured incoming PCM"]
    fn audition_release_joins() {
        let root = std::path::PathBuf::from(std::env::var_os("MUSIC_AUDITION_DIR").unwrap());
        let log = std::fs::read_to_string(root.with_extension("log")).unwrap();
        let mut count = 0;
        for line in log.lines().filter(|s| s.starts_with("PAIR ")) {
            let cols: Vec<_> = line.split_whitespace().collect();
            let id = format!("{}-{}", cols[1], cols[2]);
            let rate = cols[3].parse::<usize>().unwrap();
            let channels = cols[4].parse::<usize>().unwrap();
            let pcm: Vec<_> = std::fs::read(root.join(format!("{id}.right")))
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            for ratio in [0.924, 1.061] {
                let profile = Tempo {
                    drift: Default::default(),
                    ramp_offset: Some(0.0),
                    ratio,
                    end_ratio: 1.0,
                    hold: 0.0,
                    release: 3.2,
                };
                let (input, _) = profile.frames(rate as u32);
                assert!(pcm.len() >= input * channels);
                let mut wet = process(profile, &pcm, rate as u32, channels).unwrap();
                let dry = &pcm[..input * channels];
                let measure = |processed: &[f32]| {
                    let mut joined = processed.to_vec();
                    let (at, width) = splice(&mut joined, dry, rate, channels, false).unwrap();
                    let mut measured = 0.0;
                    let mut expected = 0.0;
                    for i in width / 4..width * 3 / 4 {
                        let t = i as f32 / width as f32;
                        let fraction = t * t * (3.0 - 2.0 * t);
                        for j in (at + i) * channels..(at + i + 1) * channels {
                            let a = processed[j];
                            let b = dry[dry.len() - (processed.len() - j)];
                            measured += joined[j].powi(2);
                            expected += a * a * (1.0 - fraction) + b * b * fraction;
                        }
                    }
                    assert!(joined.iter().all(|v| v.is_finite()));
                    assert_eq!(&joined[joined.len() - 64..], &dry[dry.len() - 64..]);
                    let floor = 1e-6 * (width * channels) as f32;
                    10.0 * ((measured + floor) / (expected + floor)).log10()
                };
                let before = measure(&wet);
                phase_match(&mut wet, dry, rate, channels, false);
                let after = measure(&wet);
                println!("JOIN {id} {ratio} {before:.5} {after:.5}");
                count += 1;
            }
        }
        assert!(count > 0);
    }

    #[test]
    fn tonal_splices_hold_level_and_stereo_image() {
        let mut dips = Vec::new();
        for rate in [16000, 44100, 48000] {
            for hz in [62.0, 98.0, 147.0, 250.0, 330.0, 486.0, 880.0, 1319.0] {
                for ratio in [0.908, 0.963, 1.036, 1.079] {
                    for start in [false, true] {
                        let curve = Tempo {
                            drift: Default::default(),
                            ramp_offset: Some(0.0),
                            ratio: if start { 1.0 } else { ratio },
                            end_ratio: if start { ratio } else { 1.0 },
                            hold: 0.0,
                            release: 3.2,
                        };
                        let (input, output) = curve.frames(rate);
                        let pcm = (0..input + rate as usize / 6)
                            .flat_map(|i| {
                                let phase = i as f64 * std::f64::consts::TAU * hz / rate as f64;
                                [0.35 * phase.sin() as f32, 0.35 * phase.cos() as f32]
                            })
                            .collect::<Vec<_>>();
                        let mixed = render(curve, &pcm, rate, 2).unwrap();
                        let n = (rate as usize / 250).max(1);
                        let sample = if start {
                            &mixed[..2 * (rate as usize / 14)]
                        } else {
                            &mixed[2 * (output - rate as usize / 14)..]
                        };
                        let levels = sample
                            .chunks_exact(2 * n)
                            .map(|w| {
                                (w.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt() / 0.35
                            })
                            .collect::<Vec<_>>();
                        let level = levels.iter().copied().fold(1.0, f32::min);
                        println!("SPLICE {rate} {hz} {ratio} {level:.6} {start}");
                        dips.push(level);
                        if start {
                            assert_eq!(&mixed[..128], &pcm[..128]);
                        } else {
                            assert_eq!(
                                &mixed[output * 2 - 128..],
                                &pcm[input * 2 - 128..input * 2]
                            );
                        }
                    }
                }
            }
        }
        dips.sort_by(f32::total_cmp);
        println!(
            "TONES count={} min={} p10={} median={}",
            dips.len(),
            dips[0],
            dips[19],
            dips[96]
        );
        assert!(dips[0] > 0.75);
    }

    #[test]
    fn eased_tempo_keeps_stereo_pitch_click_positions_and_release() {
        for rate in [16000, 44100, 48000] {
            for ratio in [0.90, 1.10] {
                for (start, end) in [(1.0, ratio), (ratio, 1.0)] {
                    let curve = Tempo {
                        drift: Default::default(),
                        ramp_offset: Some(0.0),
                        ratio: start,
                        end_ratio: end,
                        hold: 0.0,
                        release: 5.0,
                    };
                    let (input, output) = curve.frames(rate);
                    let mut pcm = Vec::with_capacity(input * 2);
                    for i in 0..input {
                        let time = i as f32 / rate as f32;
                        let tone = 0.1 * (time * std::f32::consts::TAU * 330.0).sin();
                        let dt = time % 0.5;
                        let drum =
                            0.55 * (dt * std::f32::consts::TAU * 118.0).sin() * (-dt * 100.0).exp();
                        pcm.extend([tone + drum, -tone + drum]);
                    }
                    let mixed = render(curve, &pcm, rate, 2).unwrap();
                    assert_eq!(mixed.len(), output * 2);
                    if start == 1.0 {
                        assert_eq!(mixed[..180], pcm[..180]);
                    }
                    if end == 1.0 {
                        assert_eq!(mixed[mixed.len() - 180..], pcm[pcm.len() - 180..]);
                    }
                    let side = |i: usize| mixed[2 * i] - mixed[2 * i + 1];
                    let crossings = (rate as usize..rate as usize * 4)
                        .filter(|&i| side(i) < 0.0 && side(i + 1) >= 0.0)
                        .count();
                    assert!(crossings.abs_diff(990) <= 5, "pitch {crossings}");
                    for beat in 1..9 {
                        let at = curve.output_time(beat as f32 * 0.5);
                        let center = (at * rate as f32).round() as usize;
                        let radius = rate as usize / 12;
                        let power = |i: usize| (mixed[2 * i] + mixed[2 * i + 1]).abs();
                        let hit = (center - radius..center + radius)
                            .max_by(|&a, &b| power(a).total_cmp(&power(b)))
                            .unwrap();
                        let delta = hit.abs_diff(center) as f32 / rate as f32;
                        println!("attack {rate} {start} {end} {beat} {delta} {}", power(hit));
                        assert!(delta < 0.030 && power(hit) > 0.20);
                    }
                }
            }
        }
    }
}
