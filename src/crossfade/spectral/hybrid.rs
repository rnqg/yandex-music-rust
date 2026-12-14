use super::{reflect, Complex, Fft, BINS, HOP, SIZE};
use crate::crossfade::models;
const N: usize = 343980;
const T: usize = N.div_ceil(HOP);
const PAD: usize = HOP * 3 / 2;
const PLANE: usize = (BINS - 1) * T;

fn window() -> Vec<f32> {
    (0..SIZE)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos())
        .collect()
}

fn encode(mix: &[f32], fft: &Fft, win: &[f32]) -> Vec<f32> {
    let mut buffer = vec![Complex::default(); SIZE];
    let mut mag = vec![0.0; 4 * PLANE];
    for ch in 0..2 {
        for t in 0..T {
            for (i, z) in buffer.iter_mut().enumerate() {
                let j = reflect((t * HOP + i) as isize - PAD as isize, N);
                *z = Complex::new(mix[ch * N + j] * win[i] / 64.0, 0.0);
            }
            fft.fft_inplace(&mut buffer);
            for (k, z) in buffer[..SIZE / 2].iter().enumerate() {
                let idx = 2 * ch * PLANE + k * T + t;
                mag[idx] = z.re;
                mag[idx + PLANE] = z.im;
            }
        }
    }
    mag
}

fn decode(time: &[f32], mag: &[f32], fft: &Fft, win: &[f32]) -> Vec<f32> {
    let mut buffer = vec![Complex::default(); SIZE];
    let mut pcm = vec![0.0; 2 * N];
    static SCALE: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    let scale = SCALE.get_or_init(|| {
        let mut weight = vec![0.0_f32; N];
        for t in 0..T {
            let start = t * HOP;
            for i in PAD.saturating_sub(start)..SIZE.min(PAD + N - start) {
                weight[start + i - PAD] += win[i] * win[i];
            }
        }
        weight.into_iter().map(|w| 64.0 / w.max(1.0e-8)).collect()
    });
    for ch in 0..2 {
        for t in 0..T {
            for k in 0..SIZE / 2 {
                let idx = 2 * ch * PLANE + k * T + t;
                let z = Complex::new(mag[idx], mag[idx + PLANE]);
                buffer[k] = z;
                if k != 0 {
                    buffer[SIZE - k] = Complex::new(z.re, -z.im);
                }
            }
            buffer[SIZE / 2] = Complex::default();
            fft.ifft_inplace(&mut buffer);
            let start = t * HOP;
            for i in PAD.saturating_sub(start)..SIZE.min(PAD + N - start) {
                pcm[2 * (start + i - PAD) + ch] += buffer[i].re * win[i];
            }
        }
        for i in 0..N {
            let x = &mut pcm[2 * i + ch];
            *x = *x * scale[i] + time[ch * N + i];
        }
    }
    pcm
}

fn time_for_pass(
    remaining: Option<std::time::Duration>,
    cost: std::time::Duration,
    frames: usize,
    extra: usize,
) -> bool {
    let Some(left) = remaining else { return true };
    let windows = |n: usize| 1 + n.saturating_sub(N).div_ceil(3 * N / 4);
    let factor = 1.2 * windows(frames + extra) as f32 / windows(frames) as f32;
    left > cost.mul_f32(factor) + std::time::Duration::from_secs(2)
}

const RATE: u32 = 44_100;

fn shifted_length(frames: usize, rate: u32) -> usize {
    (frames * rate as usize + RATE as usize / 2) / RATE as usize
}

fn restore(
    target: &mut [f32],
    mut shifted: Vec<f32>,
    rate: u32,
    weight: f32,
) -> Result<(), String> {
    let source = super::resample(target, 2, RATE, rate);
    if source.len() != shifted.len() {
        return Err("Дорожки разной длины при разделении".into());
    }
    for (x, y) in shifted.iter_mut().zip(source) {
        *x -= y;
    }
    let correction = super::resample(&shifted, 2, rate, RATE);
    for (x, delta) in target.iter_mut().zip(correction) {
        *x += delta * weight;
    }
    Ok(())
}

fn can_refine(
    remaining: Option<std::time::Duration>,
    cost: std::time::Duration,
    frames: usize,
) -> bool {
    if frames < HOP {
        return false;
    }
    let Some(left) = remaining else { return true };
    let reserve = cost.mul_f32(3.0) + std::time::Duration::from_secs(2);
    let extra = shifted_length(frames, 46_305).saturating_sub(frames);
    time_for_pass(Some(left.saturating_sub(reserve)), cost, frames, extra)
}

fn consensus(
    base: &mut [Vec<f32>; 3],
    varied: &[Vec<f32>; 3],
    active: &impl Fn() -> bool,
) -> Result<(), String> {
    const STEP: usize = RATE as usize / 10;
    let frames = base[0].len() / 2;
    let mut power = Vec::with_capacity(frames.div_ceil(STEP));
    for first in (0..frames).step_by(STEP) {
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        let range = 2 * first..2 * (first + STEP).min(frames);
        let mut delta = 0.0;
        let mut level = 0.0;
        for (x, y) in base.iter().zip(varied) {
            for (&a, &b) in x[range.clone()].iter().zip(&y[range.clone()]) {
                delta += (b - a).powi(2);
                level += 0.5 * (a * a + b * b);
            }
        }
        power.push((delta, level));
    }
    let mut weights = Vec::with_capacity(power.len());
    for i in 0..power.len() {
        let mut change = 0.0;
        let mut support = 0.0001 * (STEP * 2) as f32;
        for (j, &(diff, signal)) in power
            .iter()
            .enumerate()
            .take(i + 3)
            .skip(i.saturating_sub(2))
        {
            let weight = (3 - i.abs_diff(j)) as f32;
            change += weight * diff;
            support += weight * signal;
        }
        let distance = change / (0.04 * support);
        weights.push(0.5 / (1.0 + distance * distance));
    }
    for (out, view) in base.iter_mut().zip(varied) {
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        for (i, (dst, src)) in out
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(view.as_chunks::<2>().0)
            .enumerate()
        {
            let frame = i.saturating_sub(STEP / 2);
            let k = frame / STEP;
            let a = weights[k];
            let b = weights[(k + 1).min(weights.len() - 1)];
            let w = a + (b - a) * ((frame % STEP) as f32 / STEP as f32);
            for (x, y) in dst.iter_mut().zip(src) {
                *x += w * (*y - *x);
            }
        }
    }
    Ok(())
}

pub(super) fn split(
    audio: &[f32],
    active: &impl Fn() -> bool,
    budget: super::Budget<'_>,
) -> Result<[Vec<f32>; 3], String> {
    let start = std::time::Instant::now();
    let mut estimate = pass(audio, active)?;
    let frames = audio.len() / 2;
    let left = || budget.and_then(|get| get());
    let mut cost = start.elapsed();
    if frames == 0 || !time_for_pass(left(), cost, frames, 11173) {
        return Ok(estimate);
    }
    if !active() {
        return Err("Подготовка сведения отменена".into());
    }
    let pad = 2 * 11173;
    let mut shifted = vec![0.0; audio.len() + pad];
    for (dst, src) in shifted[pad..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(audio.as_chunks::<2>().0)
    {
        dst.copy_from_slice(&[src[1], src[0]]);
    }
    let start = std::time::Instant::now();
    let mirrored = pass(&shifted, active)?;
    drop(shifted);
    cost = cost.max(start.elapsed());
    let extra = can_refine(left(), cost, frames).then(|| estimate.clone());
    for (target, source) in estimate.iter_mut().zip(mirrored) {
        for (i, x) in target.iter_mut().enumerate() {
            *x = (*x + source[pad + (i ^ 1)]) * 0.5;
        }
    }
    if !active() {
        return Err("Подготовка сведения отменена".into());
    }
    if !time_for_pass(left(), cost, frames, 6679) {
        return Ok(estimate);
    }
    let start = std::time::Instant::now();
    let mut reversed: Vec<_> = audio.iter().map(|x| -x).collect();
    reversed.resize(audio.len() + 2 * 6679, 0.0);
    let inverse = pass(&reversed, active)?;
    drop(reversed);
    for (layer, observed) in estimate.iter_mut().zip(inverse) {
        for (x, y) in layer.iter_mut().zip(observed) {
            *x = (2.0 * *x - y) / 3.0;
        }
    }
    cost = cost.max(start.elapsed());
    let Some(mut varied) = extra.filter(|_| can_refine(left(), cost, frames)) else {
        return Ok(estimate);
    };
    for (index, rate) in [42_000, 46_305].into_iter().enumerate() {
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        let extra = shifted_length(frames, rate).saturating_sub(frames);
        if !time_for_pass(left(), cost, frames, extra) {
            return Ok(estimate);
        }
        let start = std::time::Instant::now();
        let transform = |pcm: &mut [f32]| {
            if index == 0 {
                for frame in pcm.as_chunks_mut::<2>().0 {
                    frame.swap(0, 1);
                }
            } else {
                for x in pcm {
                    *x = -*x;
                }
            }
        };
        let mut shifted = super::resample(audio, 2, RATE, rate);
        transform(&mut shifted);
        let observed = pass(&shifted, active)?;
        drop(shifted);
        for (target, mut source) in varied.iter_mut().zip(observed) {
            if !active() {
                return Err("Подготовка сведения отменена".into());
            }
            transform(&mut source);
            restore(target, source, rate, 1.0 / (index + 2) as f32)?;
        }
        cost = cost.max(start.elapsed());
    }
    consensus(&mut estimate, &varied, active)?;
    Ok(estimate)
}

fn pass(audio: &[f32], active: &impl Fn() -> bool) -> Result<[Vec<f32>; 3], String> {
    let n = audio.len() / 2;
    let mut out = std::array::from_fn::<_, 3, _>(|_| vec![0.0; audio.len()]);
    if n == 0 {
        return Ok(out);
    }
    let fft = Fft::new(SIZE);
    let win = window();
    let steps = n.saturating_sub(N).div_ceil(3 * N / 4);
    let mut end = 0usize;
    for k in 0..=steps {
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        let at = n.saturating_sub(N) * k / steps.max(1);
        let len = n.min(N);
        let offset = (N - len) / 2;
        let segment = &audio[at * 2..(at + len) * 2];
        let avg = segment.iter().map(|&x| x as f64).sum::<f64>() as f32 / segment.len() as f32;
        let std = (segment
            .iter()
            .map(|x| (x - avg).powi(2) as f64)
            .sum::<f64>()
            / segment.len() as f64)
            .sqrt()
            .max(0.0001) as f32;
        let mut input = vec![0.0; N * 2];
        for i in 0..len {
            for ch in 0..2 {
                input[ch * N + offset + i] = (segment[i * 2 + ch] - avg) / std;
            }
        }
        let mag = encode(&input, &fft, &win);
        let (xt, xs) = models::hybrid(input, mag)?;
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        let stems: [Vec<f32>; 4] =
            std::array::from_fn(|s| decode(&xt[s * 2 * N..], &xs[s * 4 * PLANE..], &fft, &win));
        for i in 0..len {
            let phase = (i as f32 / end.saturating_sub(at).max(1) as f32).min(1.0);
            let blend = if at == 0 {
                1.0
            } else {
                0.5 - 0.5 * (std::f32::consts::PI * phase).cos()
            };
            for ch in 0..2 {
                let j = 2 * (offset + i) + ch;
                let idx = 2 * (at + i) + ch;
                let residual = audio[idx] - std * stems.iter().map(|s| s[j]).sum::<f32>();
                for (target, s) in out.iter_mut().zip([3, 1, 2]) {
                    let value = std * stems[s][j] + residual * 0.25;
                    target[idx] += blend * (value - target[idx]);
                }
            }
        }
        end = at + len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_estimates_require_time_for_every_extra_window() {
        use std::time::Duration;
        let cost = Duration::from_secs(5);
        let deadline = Some(Duration::from_secs(11));
        assert!(time_for_pass(None, cost, N, 1));
        assert!(time_for_pass(deadline, cost, N - 1, 1));
        assert!(!time_for_pass(deadline, cost, N, 1));
        assert!(!time_for_pass(Some(Duration::ZERO), cost, N, 0));
    }

    #[test]
    fn competing_assignments_do_not_erase_a_note_or_disturb_the_stereo_image() {
        let frames = RATE as usize * 2 + 37;
        let voice: Vec<_> = (0..frames * 2)
            .map(|i| {
                let x = (0.11 * (i / 2) as f32).sin();
                if i % 2 == 0 {
                    0.25 * x
                } else {
                    -0.14 * x
                }
            })
            .collect();
        let zero = vec![0.0; voice.len()];
        let mut base = [voice.clone(), zero.clone(), zero];
        let mut varied = base.clone();
        for (i, &sample) in voice.iter().enumerate() {
            let fraction = if (frames / 3..frames * 2 / 3).contains(&(i / 2)) {
                1.0
            } else {
                0.03
            };
            varied[0][i] -= sample * fraction;
            varied[2][i] += sample * fraction;
        }
        assert!(consensus(&mut base, &varied, &|| false).is_err());
        assert!(base[0] == voice);
        consensus(&mut base, &varied, &|| true).unwrap();
        for (i, &x) in voice.iter().enumerate() {
            assert!((base[0][i] + base[2][i] - x).abs() < 1e-6);
            if i < frames / 4 || i > frames * 7 / 4 {
                assert!((base[2][i] - 0.015 * x).abs() < 0.00001);
            } else if (frames * 9 / 10..frames * 11 / 10).contains(&i) {
                assert!(base[2][i].abs() < 0.0001);
            }
        }
        for v in base[0].as_chunks::<2>().0 {
            assert!((0.14 * v[0] + 0.25 * v[1]).abs() < 1e-6);
        }
    }

    #[test]
    fn extra_views_yield_to_the_next_plan_and_to_slow_hardware() {
        use std::time::Duration;
        let cost = Duration::from_secs(2);
        let budget = Some(Duration::from_secs(13));
        assert!(can_refine(budget, cost, N / 2));
        assert!(!can_refine(budget, cost, N));
        assert!(!can_refine(budget, cost * 2, N / 2));
        assert!(!can_refine(Some(Duration::ZERO), cost, N));
        assert!(!can_refine(None, cost, 0));
        assert!(can_refine(None, cost, N));
    }

    #[test]
    fn shifted_estimates_correct_only_the_difference_and_preserve_stereo_timing() {
        for rate in [42_000, 46_305] {
            for frames in [44_100, 44_111, 44_112] {
                let dry: Vec<_> = (0..frames * 2)
                    .map(|i| {
                        let t = (i / 2) as f32 * std::f32::consts::TAU / RATE as f32;
                        if i % 2 == 0 {
                            0.3 * (t * 523.25).sin()
                        } else {
                            0.4 * (t * 21_100.0).cos()
                        }
                    })
                    .collect();
                let mut target = dry.clone();
                let shifted = super::super::resample(&dry, 2, RATE, rate);
                assert_eq!(shifted.len(), 2 * shifted_length(frames, rate));
                restore(&mut target, shifted, rate, 0.5).unwrap();
                assert!(target == dry);
                let mut alt = dry.clone();
                let at = frames / 3;
                alt[2 * at] += 0.6;
                let estimated = super::super::resample(&alt, 2, RATE, rate);
                restore(&mut target, estimated, rate, 0.5).unwrap();
                let error: Vec<_> = target.iter().zip(&dry).map(|(x, y)| x - y).collect();
                let peak = error
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                    .unwrap();
                assert_eq!(peak.0, 2 * at);
                assert!((0.26..0.31).contains(peak.1));
                assert!(error.iter().skip(1).step_by(2).all(|x| *x == 0.0));
                assert!(error[..2 * at - 512]
                    .iter()
                    .chain(&error[2 * at + 512..])
                    .all(|x| x.abs() < 1e-6));
            }
        }
    }

    #[test]
    fn complex_channels_reconstruct_at_the_same_sample() {
        let fft = Fft::new(SIZE);
        let win = window();
        let input: Vec<_> = (0..2 * N)
            .map(|i| ((i % N) as f32 * if i < N { 0.035 } else { 0.079 }).sin())
            .collect();
        let output = decode(&vec![0.0; N * 2], &encode(&input, &fft, &win), &fft, &win);
        for i in 0..N {
            for ch in 0..2 {
                assert!((output[2 * i + ch] - input[ch * N + i]).abs() < 0.0001);
            }
        }
    }
}
