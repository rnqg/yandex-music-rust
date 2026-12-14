use super::{advanced::PEAK_CEILING, meter};

fn curve(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

struct Levels(Vec<f64>);

impl Levels {
    fn new(power: &[f32]) -> Self {
        let mut energy = Vec::with_capacity(power.len() + 1);
        energy.push(0.0);
        for &p in power {
            energy.push(energy.last().unwrap() + f64::from(p));
        }
        Self(energy)
    }
    fn at(&self, i: usize, j: usize) -> f32 {
        let power = ((self.0[j] - self.0[i]) / (j - i) as f64) as f32;
        -0.691 + 10.0 * power.max(1.0e-10).log10()
    }
    fn step(&self, i: usize, width: usize) -> f32 {
        self.at(i, i + width) - self.at(i - width, i)
    }
}

#[derive(Clone, Copy)]
struct Change {
    at: usize,
    sign: f32,
    amount: f32,
}

impl Change {
    fn detect(m: &Levels, end: usize) -> Option<Self> {
        let stop = end.min(m.0.len().saturating_sub(49));
        (48..stop)
            .filter_map(|i| {
                let delta = m.step(i, 16);
                let sign = delta.signum();
                if delta.abs() < 3.8 || sign * m.step(i, 5) < 1.9 {
                    return None;
                }
                let edge = |offset: usize| {
                    let left = m.at(i - offset - 16, i - offset);
                    let right = m.at(i + offset, i + 16 + offset);
                    if sign > 0.0 {
                        (left, right)
                    } else {
                        (right, left)
                    }
                };
                let (before, after) = edge(0);
                let (early, late) = edge(16);
                let quiet = before.max(early);
                let loud = after.min(late).min(edge(28).1);
                let rise = loud - quiet;
                if before < -39.0 || loud < -21.0 || rise < 3.0 {
                    return None;
                }
                let pause = (i - 10..i + 10).any(|j| m.at(j, j + 3) < -52.0);
                if pause {
                    return None;
                }
                let importance = curve((loud + 22.0) / 9.0);
                let amount =
                    ((rise - 2.5) * 0.45 + (delta.abs() - 3.0) * 0.16).min(3.2) * importance;
                (amount > 0.35).then_some(Self {
                    at: i,
                    sign,
                    amount,
                })
            })
            .max_by(|a, b| a.amount.total_cmp(&b.amount))
    }

    fn envelope(self, n: usize, lead: f32, depth: f32) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let time = (i as f32 - self.at as f32 + 0.5) * self.sign / 40.0;
                let support = curve((time + 1.6) / 1.0);
                let release = curve((2.3 - time) / 1.70);
                let cross = curve((time + 0.32) / 0.28);
                let bound = curve((i as f32 - 12.0) / 26.0) * curve(((n - i) as f32 - 12.0) / 26.0);
                depth * bound * support * release * (lead - cross)
            })
            .collect()
    }
}

fn evaluate(m: &Levels, goal: f32, event: Change) -> f32 {
    let mut worst = 0.0_f32;
    let mut loss = 0.0;
    for width in [8, 16, 30] {
        let start = event.at.saturating_sub(104).max(width);
        let stop = (event.at + 104).min(m.0.len() - width);
        let mut largest = 0.0_f32;
        for i in start..stop {
            let change = m.step(i, width);
            let salience = curve((m.at(i - width, i + width) + 37.0) / 17.0);
            if i.abs_diff(event.at) <= width {
                let excess = (event.sign * change - goal).max(0.0);
                largest = largest.max(salience * excess * excess);
            } else {
                let surprise = (change.abs() - 3.0).max(0.0);
                worst = worst.max(salience * surprise * surprise);
            }
        }
        loss += largest / 3.0;
    }
    loss + worst * 0.4
}

pub(super) fn support_opening(
    pcm: &mut Vec<f32>,
    incoming: &[f32],
    rate: u32,
    channels: usize,
    continuation: &mut impl Iterator<Item = f32>,
) -> Option<Vec<f32>> {
    let hop = (rate as usize / 10).max(1);
    let stride = hop * channels;
    let end = incoming.len() / stride;
    if end < 40 || pcm.len() / stride < end + 36 {
        return None;
    }
    let loudness = |src: &[f32]| {
        let p = meter::weighted(src, rate, channels, hop);
        -0.691 + 10.0 * (p.iter().sum::<f32>() / p.len() as f32).max(1e-10).log10()
    };
    let floor = loudness(&pcm[(end + 4) * stride..(end + 36) * stride]);
    if !(-32.0..-14.0).contains(&floor) {
        return None;
    }
    let start = loudness(&pcm[..20 * stride]);
    let drop = start - floor;
    if drop < 6.0 {
        return None;
    }
    let entry = loudness(&incoming[(end - 30) * stride..end * stride]);
    if (entry - floor).abs() > 3.5 {
        return None;
    }
    let sustain = &pcm[end * stride..(end + 36) * stride];
    let power = meter::weighted(sustain, rate, channels, hop);
    let levels = Levels::new(&power);
    if (0..=32).any(|i| (levels.at(i, i + 4) - floor).abs() > 6.0) {
        return None;
    }
    let contrast = power.iter().copied().fold(0.0, f32::max)
        / power
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min)
            .max(1e-10);
    if contrast < 1.65 {
        return None;
    }
    let original_len = pcm.len();
    pcm.extend(continuation.take(9 * rate as usize * channels));
    let n = pcm.len() / stride;
    let levels = Levels::new(&meter::weighted(pcm, rate, channels, hop));
    let peaks = meter::peaks(pcm, channels, stride);
    let lift = ((drop - 4.0) * 0.58).min(4.5);
    let mut gain = vec![0.0_f32; n];
    let mut finish = n - 3;
    for i in end + 30..n.saturating_sub(20) {
        let sustained = levels.at(i, i + 10) > floor + 2.2
            && levels.at(i + 10, i + 20) > floor + 1.6
            && levels.at(i + 5, i + 15) > floor + 1.6;
        if sustained || levels.at(i, i + 5) < floor - 10.0 {
            finish = i + 5;
            break;
        }
    }
    for i in end.saturating_sub(40).max(4)..finish {
        let local = levels.at(i.saturating_sub(7), (i + 7).min(n));
        let in_mix = curve((start - local - 1.0) / (drop - 1.0));
        let arrive = curve((i as f32 - end as f32 + 40.0) / 26.0);
        let release = curve((finish - i) as f32 / 35.0);
        let ceiling = peaks[i - 1..=i + 1].iter().copied().fold(0.00001, f32::max);
        let room = (20.0 * (PEAK_CEILING * 0.99 / ceiling).log10()).max(0.0);
        gain[i] = (lift * in_mix * arrive * release * curve((local + 40.0) / 7.0)).min(room);
    }
    for i in (0..n - 1).rev() {
        gain[i] = gain[i].min(gain[i + 1] + 0.22);
    }
    for i in 1..n {
        gain[i] = gain[i].min(gain[i - 1] + 0.18);
    }
    let mut chosen = 0.0_f32;
    let mut best = drop.max(0.0);
    for depth in [0.55, 0.8, 1.0] {
        let trial = Levels::new(
            &power
                .iter()
                .enumerate()
                .map(|(i, x)| x * 10.0_f32.powf(gain[end + i] * depth / 10.0))
                .collect::<Vec<_>>(),
        );
        let residual = (start - trial.at(0, 36)).abs();
        let mut worst = 0.0_f32;
        for i in end..finish {
            for span in [5, 14] {
                if i + span >= n {
                    continue;
                }
                let change = levels.step(i, span);
                let motion = depth * (gain[i + span / 2] - gain[i - span / 2]);
                let extra = ((change + motion).abs() - change.abs() - 0.7).max(0.0);
                worst = worst.max(extra);
            }
        }
        let cost = residual + worst * worst;
        if cost + 0.25 < best {
            best = cost;
            chosen = depth;
        }
    }
    if chosen > 0.0 {
        let before = pcm[..original_len].to_vec();
        #[cfg(test)]
        println!(
            "opening support {start:.2} -> {floor:.2}, lift {:.2} release {:.2}",
            gain[end + 8] * chosen,
            finish as f32 * 0.1
        );
        for (i, p) in pcm.chunks_exact_mut(stride).enumerate().take(n - 1) {
            if gain[i] == 0.0 && gain[i + 1] == 0.0 {
                continue;
            }
            let a = 10.0_f32.powf(gain[i] * chosen / 20.0);
            let b = 10.0_f32.powf(gain[i + 1] * chosen / 20.0);
            for (j, frame) in p.chunks_exact_mut(channels).enumerate() {
                let scale = a + (b - a) * j as f32 / hop as f32;
                for x in frame {
                    *x *= scale;
                }
            }
        }
        return Some(before);
    }
    None
}

pub(super) fn finish(
    a: &[f32],
    b: &[f32],
    pcm: &mut [f32],
    rate: u32,
    channels: usize,
    allow_tail: bool,
) {
    if allow_tail {
        super::listening::space::release(a, b, pcm, rate, channels);
    }
    shape(a, b, pcm, rate, channels);
}

fn shape(a: &[f32], b: &[f32], pcm: &mut [f32], rate: u32, channels: usize) {
    let hop = (rate as usize / 40).max(1);
    let stride = hop * channels;
    let end = a.len() / stride;
    if end < 84 || b.len() < a.len() || pcm.len() < a.len() {
        return;
    }
    let power = meter::weighted(pcm, rate, channels, hop);
    let levels = Levels::new(&power);
    let Some(event) = Change::detect(&levels, end.saturating_sub(17)) else {
        return;
    };
    let native = |src: &[f32]| {
        let start = event.at.saturating_sub(36) * stride;
        let analysis = Levels::new(&meter::weighted(
            &src[start..(event.at + 16) * stride],
            rate,
            channels,
            hop,
        ));
        event.sign * analysis.step(36, 16)
    };
    let jump = event.sign * levels.step(event.at, 16);
    let intrinsic = native(a).max(native(b)).clamp(0.0, jump);
    let goal = (intrinsic * 0.65).max(3.0);
    let room = (jump - goal).min(event.amount);
    if room < 0.35 {
        return;
    }
    let initial = evaluate(&levels, goal, event);
    let mut best = initial;
    let mut chosen = None;
    let first = event.at.saturating_sub(100);
    let last = (event.at + 100).min(power.len());
    let peaks = meter::peaks(&pcm[first * stride..last * stride], channels, stride);
    for lead in [0.0, 0.42, 0.80] {
        for depth in [0.55 * room, room] {
            let gain = event.envelope(power.len(), lead, depth);
            let safe = peaks.iter().enumerate().all(|(i, &peak)| {
                let j = first + i;
                let maximum = gain[j.saturating_sub(1)..=(j + 1).min(gain.len() - 1)]
                    .iter()
                    .copied()
                    .fold(0.0, f32::max);
                maximum == 0.0 || peak * 10.0_f32.powf(maximum / 20.0) < PEAK_CEILING * 0.995
            });
            if !safe {
                continue;
            }
            let trial: Vec<_> = power
                .iter()
                .zip(&gain)
                .map(|(x, g)| x * 10.0_f32.powf(g / 10.0))
                .collect();
            let rendered = Levels::new(&trial);
            let remaining = event.sign * rendered.step(event.at, 16);
            if remaining < goal - 0.1 {
                continue;
            }
            let deviation = gain.iter().map(|g| g * g).sum::<f32>() / 40.0;
            let cost = evaluate(&rendered, goal, event) + 0.10 * deviation;
            if cost + 0.06 < best {
                best = cost;
                chosen = Some(gain);
            }
        }
    }
    if let Some(gain) = chosen {
        let mut prior = 1.0;
        for (i, chunk) in pcm.chunks_exact_mut(stride).enumerate() {
            let next = 10.0_f32.powf(gain[i] / 20.0);
            if prior != 1.0 || next != 1.0 {
                for (j, frame) in chunk.chunks_exact_mut(channels).enumerate() {
                    let g = prior + (next - prior) * j as f32 / hop as f32;
                    for x in frame {
                        *x *= g;
                    }
                }
            }
            prior = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sustained_quiet_opening_returns_to_unmodified_audio_before_the_band_enters() {
        let rate = 8000usize;
        let stereo = |secs: usize, level: f32| {
            (0..secs * rate)
                .flat_map(move |i| {
                    let time = i as f32 / rate as f32;
                    let x = (time * 440.0 * std::f32::consts::TAU).sin()
                        * level
                        * (1.0 + 0.28 * (time * 13.0).sin());
                    [x, -x * 0.7]
                })
                .collect::<Vec<_>>()
        };
        let mut m = stereo(6, 0.31);
        m.extend(stereo(6, 0.06));
        let b = stereo(8, 0.06);
        let mut tail = stereo(5, 0.06);
        for v in &mut tail[rate..rate + rate / 4] {
            *v *= 3.2;
        }
        tail.extend(stereo(4, 0.29));
        let original = [m.clone(), tail.clone()].concat();
        let before = support_opening(&mut m, &b, rate as u32, 2, &mut tail.into_iter()).unwrap();
        assert_eq!(before, original[..12 * rate * 2]);
        let w = 2 * rate;
        assert_eq!(m.len(), original.len());
        assert_eq!(m[..4 * w], original[..4 * w]);
        assert_eq!(m[17 * w..], original[17 * w..]);
        let rms = |x: &[f32]| (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).sqrt();
        let lift = rms(&m[9 * w..12 * w]) / rms(&original[9 * w..12 * w]);
        assert!((1.15..1.70).contains(&lift), "{lift}");
        assert!(rms(&m[13 * w..14 * w]) > 1.10 * rms(&original[13 * w..14 * w]));
        assert!(m
            .as_chunks::<2>()
            .0
            .iter()
            .all(|[l, r]| (l * 0.7 + r).abs() < 1e-6));
        assert!(meter::peaks(&m, 2, rate / 10)
            .into_iter()
            .all(|x| x < PEAK_CEILING));
    }

    #[test]
    fn silence_a_rest_and_an_already_level_opening_remain_dry() {
        let rate = 8000usize;
        for amp in [0.0, 0.0001, 0.06, 0.29] {
            let mut opening: Vec<_> = (0..rate * 12)
                .map(|i| {
                    let t = i as f32 / rate as f32;
                    let level = if t < 6.0 {
                        0.32
                    } else if amp == 0.06 && (8.5..9.3).contains(&t) {
                        0.0
                    } else {
                        amp
                    };
                    level * (1.0 + 0.3 * (t * 20.0).sin()) * (t * 1734.0).sin()
                })
                .collect();
            let dry = opening.clone();
            let b = opening[6 * rate..].repeat(2);
            assert!(support_opening(
                &mut opening,
                &b[..8 * rate],
                rate as u32,
                1,
                &mut std::iter::repeat(0.0),
            )
            .is_none());
            assert_eq!(opening.len(), dry.len());
            assert!(opening == dry);
        }
    }

    fn passage(rate: usize, ch: usize, kind: usize) -> Vec<f32> {
        (0..rate * 11)
            .flat_map(|i| {
                let t = i as f32 / rate as f32;
                let amp = match kind {
                    0 => {
                        if t < 4.0 {
                            0.06
                        } else {
                            0.34
                        }
                    }
                    1 => {
                        if t < 4.0 {
                            0.34
                        } else {
                            0.06
                        }
                    }
                    2 => {
                        if (4.0..4.12).contains(&t) {
                            0.42
                        } else {
                            0.09
                        }
                    }
                    3 => {
                        if t < 4.0 {
                            0.0
                        } else {
                            0.32
                        }
                    }
                    4 => {
                        if t < 4.0 {
                            0.008
                        } else {
                            0.035
                        }
                    }
                    _ => 0.12,
                };
                let v = amp
                    * ((t * std::f32::consts::TAU * 330.0).sin()
                        + 0.16 * (t * std::f32::consts::TAU * 2430.0).sin());
                [v, -v].into_iter().take(ch)
            })
            .collect()
    }

    #[test]
    fn performs_one_linked_ride_preserving_the_drop_and_both_boundaries() {
        for (r, c) in [(16000, 1), (44100, 2), (48000, 2)] {
            for kind in [0, 1] {
                let recording = passage(r, c, kind);
                let mut output = recording.clone();
                let left = passage(r, c, 5);
                shape(&left[..7 * r * c], &recording, &mut output, r as u32, c);
                assert_eq!(&output[..r * c], &recording[..r * c]);
                assert_eq!(&output[7 * r * c..], &recording[7 * r * c..]);
                let contrast = |pcm: &[f32]| {
                    let energy = |t: usize| {
                        pcm[t * r * c / 2..(t + 1) * r * c / 2]
                            .iter()
                            .map(|x| x * x)
                            .sum::<f32>()
                    };
                    (10.0 * (energy(8) / energy(7)).log10()).abs()
                };
                let diff = contrast(&recording) - contrast(&output);
                assert!((0.7..3.5).contains(&diff), "{diff}");
                if c == 2 {
                    assert!(output.as_chunks::<2>().0.iter().all(|ch| ch[0] == -ch[1]));
                }
            }
        }
    }
    #[test]
    fn leaves_pauses_solitary_attacks_quiet_solos_and_steady_passages_untouched() {
        for kind in 2..6 {
            let original = passage(16000, 1, kind);
            let mut mix = original.clone();
            shape(&original[..112000], &original, &mut mix, 16000, 1);
            assert!(original == mix, "{kind}");
        }
    }
    #[test]
    #[ignore = "audition the final processor on identical local renders"]
    fn compare_prints() {
        use std::io::Write;
        use std::path::PathBuf;
        let input = PathBuf::from(std::env::var_os("MUSIC_AUDITION_DIR").unwrap());
        let out = PathBuf::from(std::env::var_os("MUSIC_RESULTS").unwrap());
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(input.canonicalize().unwrap().starts_with(&temp));
        assert!(out
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(&temp));
        std::fs::create_dir(&out).unwrap();
        let mut count = 0;
        for line in std::fs::read_to_string(input.with_extension("log"))
            .unwrap()
            .lines()
        {
            if !line.starts_with("PAIR ") {
                continue;
            }
            let fields: Vec<_> = line.split_whitespace().collect();
            let x = fields[1].parse::<usize>().unwrap();
            let y = fields[2].parse::<usize>().unwrap();
            let rate = fields[3].parse::<u32>().unwrap();
            let channels = fields[4].parse::<usize>().unwrap();
            let read = |extension: &str| {
                let bytes = std::fs::read(input.join(format!("{x}-{y}.{extension}"))).unwrap();
                assert!(bytes.len().is_multiple_of(4 * channels));
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect::<Vec<_>>()
            };
            let a = read("left");
            let b = read("right");
            let mut mix = read("mix");
            let output = read("pcm");
            assert_eq!(b.len(), mix.len());
            assert!(a.len() <= output.len() && output.len() <= mix.len());
            let saved = mix.clone();
            let then = std::time::Instant::now();
            let allow_tail = fields[12] == "false"
                && matches!(fields[11], "BeatFade" | "FilterReverb" | "BassSwap");
            finish(&a, &b, &mut mix, rate, channels, allow_tail);
            assert!(
                output == saved[..output.len()] || output == mix[..output.len()],
                "Unexpected capture {x}-{y}"
            );
            let ms = then.elapsed().as_secs_f32() * 1000.0;
            assert!(mix.iter().all(|x| x.is_finite()));
            let margin = rate as usize / 4 * channels;
            assert_eq!(mix[..margin], saved[..margin]);
            assert_eq!(mix[mix.len() - margin..], saved[saved.len() - margin..]);
            let mut file = std::io::BufWriter::new(
                std::fs::File::create_new(out.join(format!("{x}-{y}.pcm"))).unwrap(),
            );
            for v in &mix[..output.len()] {
                file.write_all(&v.to_le_bytes()).unwrap();
            }
            file.flush().unwrap();
            println!("processing {x} {y} {ms:.2} changed {}", mix != saved);
            println!("{line}");
            count += 1;
        }
        assert!(count > 0);
    }
}
