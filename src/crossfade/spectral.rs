use symphonia::core::dsp::{complex::Complex, fft::Fft};

mod hybrid;
mod rescue;

const SIZE: usize = 4096;
const HOP: usize = 1024;
const BINS: usize = SIZE / 2 + 1;

mod rate;
pub(super) use rate::resample;

fn reflect(index: isize, length: usize) -> usize {
    if length <= 1 { return 0; }
    let period = 2 * (length - 1) as isize;
    let index = index.rem_euclid(period) as usize;
    index.min(period as usize - index)
}

#[cfg(test)]
fn separate(
    pcm: &[f32],
    estimate: impl FnOnce(Vec<f32>, usize) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let [single] = reconstruct(pcm, |m, f| Ok([estimate(m.to_vec(), f)?]))?;
    Ok(single)
}

fn reconstruct<const N: usize>(
    pcm: &[f32],
    estimate: impl FnOnce(&[f32], usize) -> Result<[Vec<f32>; N], String>,
) -> Result<[Vec<f32>; N], String> {
    let length = pcm.len() / 2;
    if length == 0 {
        return Ok(std::array::from_fn(|_| Vec::new()));
    }
    let frames = length / HOP + 1;
    let fft = Fft::new(SIZE);
    let window: Vec<_> = (0..SIZE)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos())
        .collect();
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
            for k in 0..BINS {
                magnitude[(ch * BINS + k) * frames + t] = spectrum[k].re.hypot(spectrum[k].im);
            }
        }
    }
    let predicted = estimate(&magnitude, frames)?;
    if predicted
        .iter()
        .any(|v| v.len() != magnitude.len() || v.iter().any(|x| !x.is_finite()))
    {
        return Err("Неверная спектрограмма источника".into());
    }
    let padded = frames * HOP + SIZE;
    let mut output = std::array::from_fn::<_, N, _>(|_| vec![0.0; padded * 2]);
    let mut norm = vec![0.0; padded];
    let mut spectra = [vec![Complex::default(); SIZE], vec![Complex::default(); SIZE]];
    let mut covariance = vec![[[0.0_f32; 3]; 4]; BINS];
    let weights = |i: usize| {
        let mut v = [0.0; 4];
        for (j, source) in predicted.iter().enumerate() {
            v[j] = (source[i] / magnitude[i].max(1e-10)).clamp(0.0, 1.0);
        }
        v[3] = (1.0 - v[0] - v[1] - v[2]).max(0.0);
        v
    };
    if N == 3 {
        for t in 0..frames {
            for (ch, s) in spectra.iter_mut().enumerate() {
                transform(ch, t, s);
            }
            for (k, stats) in covariance.iter_mut().enumerate() {
                let i = k * frames + t;
                let l = weights(i);
                let r = weights(i + BINS * frames);
                let (x, y) = (spectra[0][k], spectra[1][k]);
                for j in 0..4 {
                    stats[j][0] += magnitude[i].powi(2) * l[j] * l[j];
                    stats[j][1] += magnitude[i + BINS * frames].powi(2) * r[j] * r[j];
                    stats[j][2] += (x.re * y.re + x.im * y.im) * l[j] * r[j];
                }
            }
        }
        for band in &mut covariance {
            for v in band {
                let power = (v[0] + v[1]) * 0.5;
                *v = if power > 1e-9 {
                    [
                        0.85 * v[0] / power + 0.15,
                        0.85 * v[1] / power + 0.15,
                        0.85 * v[2] / power,
                    ]
                } else {
                    [1.0, 1.0, 0.0]
                };
            }
        }
    }
    let mut bins = vec![[[[0.0; 2]; 2]; N]; covariance.len()];
    for t in 0..frames {
        for (ch, s) in spectra.iter_mut().enumerate() {
            transform(ch, t, s);
        }
        for (k, coeff) in bins.iter_mut().enumerate() {
            let i = k * frames + t;
            let (l, r) = (weights(i), weights(i + BINS * frames));
            let mut sum = [0.0; 3];
            let mut spatial = covariance[k];
            for j in 0..4 {
                for (element, total) in spatial[j].iter_mut().zip(&mut sum) {
                    *element *= 0.5 * (l[j] + r[j]);
                    *total += *element;
                }
            }
            let [a, b, c] = sum;
            let det = a * b - c * c;
            for (j, pair) in coeff.iter_mut().enumerate() {
                *pair = [[l[j], 0.0], [r[j], 0.0]];
                if N == 3 && det > 1e-6 {
                    let [x, y, z] = spatial[j];
                    let left = (x * b - z * c) / det;
                    let right = (y * a - z * c) / det;
                    pair[0] = [0.28 * l[j] + 0.72 * left, 0.72 * (z * a - x * c) / det];
                    pair[1] = [0.28 * r[j] + 0.72 * right, 0.72 * (z * b - y * c) / det];
                }
            }
        }
        for i in 0..SIZE {
            norm[t * HOP + i] += window[i] * window[i];
        }
        for (j, out) in output.iter_mut().enumerate() {
            for ch in 0..2 {
                for k in 0..BINS {
                    let [own, cross] = bins[k][j][ch];
                    let x = spectra[ch][k];
                    let y = spectra[1 - ch][k];
                    spectrum[k] = Complex::new(x.re * own + y.re * cross, x.im * own + y.im * cross);
                    if k > 0 && k < SIZE / 2 {
                        spectrum[SIZE - k] = Complex::new(spectrum[k].re, -spectrum[k].im);
                    }
                }
                fft.ifft_inplace(&mut spectrum);
                for i in 0..SIZE {
                    out[(t * HOP + i) * 2 + ch] += spectrum[i].re * window[i];
                }
            }
        }
    }
    for out in &mut output {
        for i in 0..length {
            for ch in 0..2 {
                out[i * 2 + ch] = out[(i + SIZE / 2) * 2 + ch] / norm[i + SIZE / 2].max(1e-10);
            }
        }
        out.truncate(pcm.len());
    }
    Ok(output)
}

pub(super) struct Stems {
    pub voice: Vec<f32>,
    pub bass: Vec<f32>,
    pub other: Vec<f32>,
}

fn masks([mut v, mut b, mut h, d]: [Vec<f32>; 4], magnitude: &[f32]) -> [Vec<f32>; 3] {
    let half = magnitude.len() / 2;
    for i in 0..half {
        let powers = |k: usize| [v[k], b[k], h[k], d[k]].map(|x| x.max(0.0).powi(2));
        let l = powers(i);
        let r = powers(i + half);
        let total = l.iter().chain(&r).sum::<f32>();
        for (k, local) in [(i, l), (i + half, r)] {
            let den = local.iter().sum::<f32>();
            let share = |j: usize| {
                if total < 1e-16 {
                    if j == 2 {
                        magnitude[k]
                    } else {
                        0.0
                    }
                } else {
                    magnitude[k] * (local[j] + 0.5 * (l[j] + r[j])) / (den + 0.5 * total)
                }
            };
            v[k] = share(0);
            b[k] = share(1);
            h[k] = share(2);
        }
    }
    [v, b, h]
}

pub(super) type Budget<'a> = Option<&'a dyn Fn() -> Option<std::time::Duration>>;

pub(super) fn stems(pcm: &[f32], rate: u32, channels: usize, active: &impl Fn() -> bool, budget: Budget<'_>) -> Result<Stems, String> {
    if !(1..=2).contains(&channels) || !(8_000..=96_000).contains(&rate) {
        return Err("Неподдерживаемый формат для разделения".into());
    }
    #[cfg(test)]
    let replay = if budget.and_then(|get| get()).is_none() && active() && super::models::hybrid_ready() {
        reference::capture_key(pcm, rate, channels)
    } else {
        None
    };
    #[cfg(test)]
    if let Some(path) = replay.as_ref().filter(|p| p.exists()) {
        return reference::replay(path, pcm.len());
    }
    let stereo: Vec<_> = if channels == 1 {
        pcm.iter().flat_map(|&x| [x, x]).collect()
    } else {
        pcm.to_vec()
    };
    let audio = resample(&stereo, 2, rate, 44_100);
    let started = std::time::Instant::now();
    let layers=if super::models::hybrid_ready(){
        hybrid::split(&audio,active,budget).or_else(|error|{
            if !active() || super::models::hybrid_ready(){return Err(error);}
            unmix(&audio,active)
        })
    }else{
        unmix(&audio,active)
    };
    let mut layers=layers?;
    let energy=|pcm:&[f32]|pcm.iter().map(|x|x*x).sum::<f32>();
    let power=energy(&audio);
    let missing=[0,1].map(|i|energy(&layers[i])<0.003*power);
    if super::models::hybrid_ready() && active() {
        let reserve = started.elapsed() + std::time::Duration::from_secs(2);
        let enough = || budget.and_then(|get| get()).is_none_or(|left| left > reserve);
        let passage = if !missing[0] && enough() {
            rescue::Passage::find(&layers[0], &layers[2])
        } else {
            None
        };
        if missing.contains(&true) || passage.is_some() {
            let needed = missing.contains(&true);
            let remaining = || active() && (needed || enough());
            match unmix(&audio, &remaining) {
                Ok(backup) => {
                    if let Some(line) = passage {
                        let [voice, _, bed] = &mut layers;
                        line.restore(voice, bed, &backup[0]);
                    }
                    if needed {
                        recover(&mut layers, backup, missing);
                    }
                }
                Err(error) if needed || !active() => return Err(error),
                Err(_) => {}
            }
        }
    }
    let [voice,bass,other]=layers.map(|track| {
        let mut result = resample(&track, 2, 44_100, rate);
        result.resize(pcm.len() * 2 / channels, 0.0);
        if channels == 1 {
            result.as_chunks::<2>().0.iter().map(|p| (p[0] + p[1]) * 0.5).collect()
        } else {
            result
        }
    });
    #[cfg(test)]
    if let Some(path) = replay.filter(|_| active() && super::models::hybrid_ready()) {
        reference::save(&path, [pcm, &voice, &bass, &other])?;
    }
    Ok(Stems { voice, bass, other })
}

fn recover(layers:&mut [Vec<f32>;3],backup:[Vec<f32>;3],missing:[bool;2]){
    let [lead,low,music]=layers;
    for (j,track) in [lead,low].into_iter().enumerate(){
        if !missing[j]{continue;}
        let delta=&backup[j];
        let energy=|pcm:&[f32]|pcm.iter().map(|x|x*x).sum::<f32>();
        let hop=4410;
        let sustained = if j == 0 && delta.len() >= 12*hop {
            let reliable = delta.chunks(hop).zip(music.chunks(hop)).filter(|&(x,y)| {
                let source = energy(x);
                let bed = energy(y);
                let shared = x.iter().zip(y).map(|(a,b)| a*b).sum::<f32>();
                source > 0.09*bed && shared > 0.5*(source*bed+1e-10).sqrt()
            }).count();
            reliable*3 >= 2*delta.len().div_ceil(hop)
        } else {
            false
        };
        let mut gains=vec![0.0];
        for ((x,y),original) in delta.chunks(hop).zip(music.chunks(hop)).zip(track.chunks(hop)) {
            let source=energy(x);
            let bed=energy(y);
            let shared=x.iter().zip(y).map(|(x,y)|x*y).sum::<f32>();
            let corr=shared/(source*bed+1e-10).sqrt();
            let occupied=(source/(bed+0.001)).sqrt();
            let confidence=((corr-0.15)/0.42).clamp(0.0,1.0)*((occupied-0.08)/0.35).clamp(0.0,1.0);
            let (support, ceiling) = if sustained {
                (confidence, 0.25)
            } else if j == 0 {
                let common = x.iter().zip(original).map(|(a,b)| a*b).sum::<f32>();
                let agreement = (common / (source*energy(original)+1e-10).sqrt()).clamp(0.0,1.0);
                (confidence, 0.10 + 0.15*agreement)
            } else {
                let sparse = ((0.65-occupied)/0.45).clamp(0.0,1.0);
                (confidence + sparse*(confidence.sqrt()-confidence), 0.70 + 0.20*sparse)
            };
            gains.push(support*(shared/(source+0.001)).clamp(0.0,ceiling));
        }
        gains.push(0.0);
        let gain=|k:usize|0.25*gains[k.saturating_sub(1)]+0.5*gains[k]+0.25*gains[(k+1).min(gains.len()-1)];
        for i in 0..track.len(){
            let k=i/hop;
            let t=(i%hop/2) as f32/(hop/2) as f32;
            let part=(gain(k)*(1.0-t)+t*gain(k+1))*(delta[i]-track[i]);
            music[i]-=part;
            track[i]+=part;
        }
    }
}

fn unmix(audio:&[f32],active:&impl Fn()->bool)->Result<[Vec<f32>;3],String>{
    let length = audio.len() / 2;
    let chunk = 10 * 44_100;
    let context = 2 * 44_100;
    let mut tracks = std::array::from_fn::<_, 3, _>(|_| vec![0.0; audio.len()]);
    for first in (0..length).step_by(chunk) {
        let last = (first + chunk).min(length);
        let begin = first.saturating_sub(context);
        let end = (last + context).min(length);
        let segment = &audio[begin * 2..end * 2];
        let estimate = |samples: &[f32]| reconstruct(samples, |mag, frames| {
            Ok(masks(super::models::sources(mag, frames, active)?, mag))
        });
        let mut estimates = estimate(segment)?;
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        let offset = HOP * 12 + HOP / 2;
        let shifted: Vec<_> = (0..segment.len() / 2 + offset * 2)
            .flat_map(|i| {
                let j = 2 * reflect(i as isize - offset as isize, segment.len() / 2);
                [segment[j + 1], segment[j]]
            })
            .collect();
        let other = estimate(&shifted)?;
        for (track, extra) in estimates.iter_mut().zip(other) {
            for (i, sample) in track.iter_mut().enumerate() {
                *sample = 0.5 * (*sample + extra[2 * offset + (i ^ 1)]);
            }
        }
        for (track, part) in tracks.iter_mut().zip(estimates) {
            if !active() {
                return Err("Подготовка сведения отменена".into());
            }
            let blend = (44_100 / 4).min(first - begin);
            for i in 0..blend {
                let t = 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / blend as f32).cos();
                for ch in 0..2 {
                    let at = (first - blend + i) * 2 + ch;
                    track[at] += t * (part[at - begin * 2] - track[at]);
                }
            }
            track[first * 2..last * 2].copy_from_slice(&part[(first - begin) * 2..(last - begin) * 2]);
        }
    }
    Ok(tracks)
}

#[cfg(test)]
pub(super) fn harmonic(pcm: &[f32], rate: u32, channels: usize, active: &impl Fn() -> bool) -> Result<Vec<f32>,String> {
    if !(1..=2).contains(&channels) || rate == 0 { return Err("Неподдерживаемый формат гармонического слоя".into()); }
    let stereo: Vec<_> = if channels == 1 { pcm.iter().flat_map(|&x| [x,x]).collect() } else { pcm.to_vec() };
    let audio = separate(&stereo, |magnitude,frames| {
        let time_radius = (0.18*rate as f32/HOP as f32).round().clamp(2.0,32.0) as usize;
        let bin_radius = (90.0*SIZE as f32/rate as f32).round().clamp(2.0,32.0) as usize;
        let mut result = vec![0.0;magnitude.len()];
        let mut window = [0.0_f32;65];
        for ch in 0..2 {
            for k in 0..BINS {
                if !active() { return Err("Расчёт перехода отменён".into()); }
                for t in 0..frames {
                    let count = time_radius*2+1;
                    for (n,v) in window[..count].iter_mut().enumerate() {
                        let at = (t as isize+n as isize-time_radius as isize).clamp(0,frames as isize-1) as usize;
                        *v = magnitude[(ch*BINS+k)*frames+at];
                    }
                    let h = *window[..count].select_nth_unstable_by(time_radius,f32::total_cmp).1;
                    let count = bin_radius*2+1;
                    for (n,v) in window[..count].iter_mut().enumerate() {
                        let bin = (k as isize+n as isize-bin_radius as isize).clamp(0,BINS as isize-1) as usize;
                        *v = magnitude[(ch*BINS+bin)*frames+t];
                    }
                    let p = *window[..count].select_nth_unstable_by(bin_radius,f32::total_cmp).1;
                    let i = (ch*BINS+k)*frames+t;
                    result[i] = magnitude[i]*h*h/(h*h+4.0*p*p+1e-20);
                }
            }
        }
        Ok(result)
    })?;
    Ok(if channels == 1 { audio.as_chunks::<2>().0.iter().map(|p| (p[0]+p[1])*0.5).collect() } else { audio })
}

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_limits_disputed_vocals_and_keeps_the_sum() {
        let n = 4410 * 20;
        let signal: Vec<_> = (0..n).map(|i| 0.2 * (i as f32 * 0.016).sin()).collect();
        let other: Vec<_> = (0..n).map(|i| 0.2 * (i as f32 * 0.071).sin()).collect();
        let run = |guide: &[f32], sustained: bool| {
            let voice: Vec<_> = guide.iter().map(|x| x * 0.01).collect();
            let mut layers = [voice.clone(), vec![0.0; n], signal.clone()];
            let mut isolated = signal.clone();
            if !sustained {
                isolated[n/2..].fill(0.0);
            }
            recover(&mut layers, [isolated, vec![0.0; n], vec![0.0; n]], [true, false]);
            let [lead, low, bed] = layers;
            assert!(low.iter().all(|&x| x == 0.0));
            for i in 0..n {
                assert!((voice[i] + signal[i] - lead[i] - bed[i]).abs() < 1e-6);
            }
            lead.iter().map(|x| x*x).sum::<f32>()
        };
        assert!(run(&signal, false) > 3.0 * run(&other, false));
        assert!(run(&other, true) > 5.0 * run(&other, false));
    }

    #[test]
    fn recovery_leaves_an_unrelated_bass_estimate_out_of_the_mix() {
        let n = 4410 * 20;
        let signal: Vec<_> = (0..n).map(|i| 0.2 * (i as f32 * 0.016).sin()).collect();
        let other: Vec<_> = (0..n).map(|i| 0.05 * (i as f32 * 0.071).sin()).collect();
        let mut layers = [vec![0.0; n], vec![0.0; n], signal.clone()];
        recover(&mut layers, [vec![0.0; n], other, vec![0.0; n]], [false, true]);
        assert_eq!(layers[2], signal);
    }

    #[test]
    fn linked_masks_keep_stereo_energy_and_leave_unclaimed_bins_in_music() {
        let mag=[1.0,0.5,2.0,1.0];
        let [v,b,h]=masks([vec![1.0,0.0,2.0,0.0],vec![1.0,0.0,2.0,0.0],vec![0.0;4],vec![1.0,0.0,2.0,0.0]],&mag);
        assert_eq!(v,b);
        assert!((v[0]-1.0/3.0).abs()<1e-6 && (v[2]-2.0*v[0]).abs()<1e-6);
        assert_eq!(h,[0.0,0.5,0.0,1.0]);
    }

    #[test]
    fn harmonic_layer_keeps_tonal_music_and_suppresses_percussive_attacks() {
        let rate = 16_000;
        let mut state = 17_u32;
        let input: Vec<_> = (0..rate*4).flat_map(|i| {
            let t = i as f32/rate as f32;
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (state as f32/u32::MAX as f32-0.5)*1.2;
            let transient = noise*(-t.rem_euclid(0.5)*100.0).exp();
            let tone = 0.2*(std::f32::consts::TAU*440.0*t).sin();
            [tone+transient,-tone+transient]
        }).collect();
        let output = harmonic(&input,rate,2,&|| true).unwrap();
        assert_eq!(output.len(),input.len());
        let mut tone_error = 0.0;
        let mut original_noise = 0.0;
        let mut remaining_noise = 0.0;
        for (i,(a,b)) in input.as_chunks::<2>().0.iter().zip(output.as_chunks::<2>().0).enumerate().skip(8000).take(48_000) {
            let t = i as f32/rate as f32;
            let expected = 0.2*(std::f32::consts::TAU*440.0*t).sin();
            tone_error += ((b[0]-b[1])*0.5-expected).powi(2);
            original_noise += ((a[0]+a[1])*0.5).powi(2);
            remaining_noise += ((b[0]+b[1])*0.5).powi(2);
        }
        assert!(tone_error/48_000.0<0.0002,"tonal distortion {}",tone_error/48_000.0);
        assert!(remaining_noise<original_noise*0.12,"percussion ratio {}",remaining_noise/original_noise);
        assert!(harmonic(&input,rate,2,&|| false).is_err());
    }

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
