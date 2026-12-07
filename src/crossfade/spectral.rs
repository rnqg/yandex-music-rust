use symphonia::core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 4096;
const HOP: usize = 1024;
const BINS: usize = SIZE / 2 + 1;

pub(super) fn resample(pcm: &[f32], channels: usize, from: u32, to: u32) -> Vec<f32> {
    if from == to { return pcm.to_vec(); }
    let frames = pcm.len() / channels;
    if frames == 0 { return Vec::new(); }
    let count = (frames as f64 * f64::from(to) / f64::from(from)).round() as usize;
    let cutoff = (to as f64 / from as f64).min(1.0) * 0.94;
    let mut output = vec![0.0; count * channels];
    for i in 0..count {
        let at = i as f64 * from as f64 / to as f64;
        let base = at.floor() as isize;
        let mut weights = [0.0_f32; 32];
        let mut sum = 0.0;
        for (j, weight) in weights.iter_mut().enumerate() {
            let distance = at - (base + j as isize - 15) as f64;
            let x = std::f64::consts::PI * distance * cutoff;
            let sinc = if x.abs() < 1e-8 { 1.0 } else { x.sin() / x };
            *weight = (sinc * (0.5 + 0.5 * (std::f64::consts::PI * distance / 16.0).cos()).max(0.0)) as f32;
            sum += *weight;
        }
        for (j, weight) in weights.iter().enumerate() {
            let source = (base + j as isize - 15).clamp(0, frames as isize - 1) as usize;
            for ch in 0..channels { output[i * channels + ch] += pcm[source * channels + ch] * weight / sum; }
        }
    }
    output
}

fn reflect(index: isize, length: usize) -> usize {
    if length <= 1 { return 0; }
    let period = 2 * (length - 1) as isize;
    let index = index.rem_euclid(period) as usize;
    index.min(period as usize - index)
}

fn separate(pcm: &[f32], estimate: impl FnOnce(Vec<f32>, usize) -> Result<Vec<f32>, String>) -> Result<Vec<f32>, String> {
    let length = pcm.len() / 2;
    if length == 0 { return Ok(Vec::new()); }
    let frames = length / HOP + 1;
    let fft = Fft::new(SIZE);
    let window: Vec<_> = (0..SIZE).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).collect();
    let mut spectrum = vec![Complex::default(); SIZE];
    let mut magnitude = vec![0.0; 2 * BINS * frames];
    let transform = |channel: usize, frame: usize, spectrum: &mut [Complex]| {
        for (i, (z, w)) in spectrum.iter_mut().zip(&window).enumerate() {
            let source = reflect((frame * HOP + i) as isize - (SIZE / 2) as isize, length);
            *z = Complex::new(pcm[source * 2 + channel] * w, 0.0);
        }
        fft.fft_inplace(spectrum);
    };
    for ch in 0..2 {
        for t in 0..frames {
            transform(ch, t, &mut spectrum);
            for k in 0..BINS { magnitude[(ch * BINS + k) * frames + t] = spectrum[k].re.hypot(spectrum[k].im); }
        }
    }
    let predicted = estimate(magnitude.clone(), frames)?;
    if predicted.len() != magnitude.len() || predicted.iter().any(|v| !v.is_finite()) { return Err("Неверная спектрограмма вокала".into()); }
    let padded = frames * HOP + SIZE;
    let mut output = vec![0.0; padded * 2];
    let mut norm = vec![0.0; padded];
    for ch in 0..2 {
        for t in 0..frames {
            transform(ch, t, &mut spectrum);
            for k in 0..BINS {
                let index = (ch * BINS + k) * frames + t;
                let mask = (predicted[index].max(0.0) / magnitude[index].max(1e-10)).clamp(0.0, 1.0);
                spectrum[k].re *= mask;
                spectrum[k].im *= mask;
                if k > 0 && k < SIZE / 2 { spectrum[SIZE-k] = Complex::new(spectrum[k].re, -spectrum[k].im); }
            }
            fft.ifft_inplace(&mut spectrum);
            for i in 0..SIZE {
                output[(t * HOP + i) * 2 + ch] += spectrum[i].re * window[i];
                if ch == 0 { norm[t * HOP + i] += window[i] * window[i]; }
            }
        }
    }
    let mut result = vec![0.0; pcm.len()];
    for i in 0..length {
        for ch in 0..2 { result[i*2+ch] = output[(i+SIZE/2)*2+ch] / norm[i+SIZE/2].max(1e-10); }
    }
    Ok(result)
}

pub(super) fn vocals(pcm: &[f32], rate: u32, channels: usize, active: &impl Fn() -> bool) -> Result<Vec<f32>, String> {
    if !(1..=2).contains(&channels) || !(8_000..=96_000).contains(&rate) { return Err("Неподдерживаемый формат для разделения вокала".into()); }
    let stereo: Vec<_> = if channels == 1 { pcm.iter().flat_map(|&x| [x,x]).collect() } else { pcm.to_vec() };
    let audio = resample(&stereo, 2, rate, 44_100);
    let length = audio.len() / 2;
    let chunk = 6 * 44_100;
    let context = 2 * 44_100;
    let mut vocal = vec![0.0; audio.len()];
    for first in (0..length).step_by(chunk) {
        if !super::models::ready() || !active() { return Err("Расширенный автомикс выключен".into()); }
        let last = (first+chunk).min(length);
        let begin = first.saturating_sub(context);
        let end = (last+context).min(length);
        let part = separate(&audio[begin*2..end*2], super::models::vocals)?;
        vocal[first*2..last*2].copy_from_slice(&part[(first-begin)*2..(last-begin)*2]);
        if first > 0 {
            let blend = (44_100 / 20).min(first-begin);
            for i in 0..blend {
                let t = i as f32 / blend as f32;
                for ch in 0..2 {
                    let at = (first-blend+i)*2+ch;
                    vocal[at] += t * (part[(first-begin-blend+i)*2+ch] - vocal[at]);
                }
            }
        }
    }
    let result = resample(&vocal, 2, 44_100, rate);
    Ok((0..pcm.len()).map(|i| {
        if channels == 1 { (result.get(i*2).copied().unwrap_or(0.0) + result.get(i*2+1).copied().unwrap_or(0.0)) * 0.5 }
        else { result.get(i).copied().unwrap_or(0.0) }
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_spectral_mask_reconstructs_both_channels_and_boundaries() {
        for length in [1, 2000, 25_001] {
            let input: Vec<_> = (0..length).flat_map(|i| [(i as f32 * 0.04).sin() * 0.7, (i as f32 * 0.081).cos() * 0.4]).collect();
            let result = separate(&input, |magnitudes, _| Ok(magnitudes)).unwrap();
            assert_eq!(result.len(), input.len());
            let error = input.iter().zip(result).map(|(a,b)| (a-b).abs()).fold(0.0_f32, f32::max);
            assert!(error < 0.00001, "length {length}, error {error}");
        }
    }

    #[test]
    fn resampling_preserves_timing_channels_and_rejects_high_frequencies() {
        let input: Vec<_> = (0..48_000).flat_map(|i| {
            let t = i as f32 / 48_000.0;
            [(std::f32::consts::TAU * 440.0 * t).sin(), (std::f32::consts::TAU * 12_000.0 * t).sin()]
        }).collect();
        let result = resample(&input, 2, 48_000, 16_000);
        assert_eq!(result.len(), 32_000);
        let power = |ch| result.as_chunks::<2>().0.iter().skip(30).take(15_940).map(|p| p[ch] * p[ch]).sum::<f32>() / 15_940.0;
        assert!((power(0)-0.5).abs() < 0.01);
        assert!(power(1) < 0.001);
        let back = resample(&result, 2, 16_000, 48_000);
        assert_eq!(back.len(), input.len());
    }
}
