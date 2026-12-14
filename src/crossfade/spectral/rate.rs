pub(in crate::crossfade) fn resample(pcm: &[f32], channels: usize, from: u32, to: u32) -> Vec<f32> {
    if from == 0 || to == 0 || !(1..=2).contains(&channels) {
        return Vec::new();
    }
    if from == to {
        return pcm.to_vec();
    }
    let frames = pcm.len() / channels;
    if frames == 0 {
        return Vec::new();
    }
    let count = (frames as f64 * f64::from(to) / f64::from(from)).round() as usize;
    let (mut a, mut b) = (from, to);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let phases = (to / a).min(2048) as usize;
    let bandwidth = (f64::from(to) / f64::from(from)).min(1.0);
    let radius = ((64.0 / bandwidth).ceil() as usize)
        .min(1024)
        .next_multiple_of(4);
    let taps = 2 * radius;
    let mut table = vec![0.0; taps * phases];
    for (phase, filter) in table.chunks_exact_mut(taps).enumerate() {
        let fraction = phase as f64 / phases as f64;
        let mut sum = 0.0;
        for (i, v) in filter.iter_mut().enumerate() {
            let at = i as f64 + 1.0 - radius as f64 - fraction;
            let x = std::f64::consts::PI * at;
            let angle = x / radius as f64;
            let z = x * bandwidth * 0.955;
            let sinc = if z.abs() < 1e-8 { 1.0 } else { z.sin() / z };
            let weight = sinc * (0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos());
            *v = weight as f32;
            sum += weight;
        }
        for v in filter {
            *v /= sum as f32;
        }
    }
    let mut source = Vec::with_capacity(pcm.len() + 2 * radius * channels);
    for _ in 1..radius {
        source.extend_from_slice(&pcm[..channels]);
    }
    source.extend_from_slice(pcm);
    for _ in 0..=radius {
        source.extend_from_slice(&pcm[pcm.len() - channels..]);
    }
    let mut output = vec![0.0; count * channels];
    let mut index = 0_u64;
    let scale = u64::from(to);
    for pair in output.chunks_exact_mut(channels) {
        let mut phase = ((index % scale * phases as u64 + scale / 2) / scale) as usize;
        let mut start = (index / scale) as usize;
        if phase == phases {
            start += 1;
            phase = 0;
        }
        let filter = &table[phase * taps..(phase + 1) * taps];
        let signal = &source[start * channels..(start + taps) * channels];
        index += u64::from(from);
        let mut sums = [[0.0_f32; 8]; 2];
        if channels == 1 {
            for (x, w) in signal
                .as_chunks::<8>()
                .0
                .iter()
                .zip(filter.as_chunks::<8>().0)
            {
                for j in 0..8 {
                    sums[0][j] += x[j] * w[j];
                }
            }
        } else {
            for (x, w) in signal
                .as_chunks::<16>()
                .0
                .iter()
                .zip(filter.as_chunks::<8>().0)
            {
                for j in 0..8 {
                    sums[0][j] += x[j * 2] * w[j];
                    sums[1][j] += x[j * 2 + 1] * w[j];
                }
            }
        }
        for (x, sum) in pair.iter_mut().zip(sums) {
            *x = sum.into_iter().sum();
        }
    }
    output
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steep_transition_band_keeps_the_highs_and_rejects_foldover() {
        for (rate, out) in [(44100, 16000), (48000, 44100), (96000, 44100)] {
            let tone =
                |i: u32, f: f64| (std::f64::consts::TAU * f * i as f64 / rate as f64).sin() as f32;
            let source: Vec<_> = (0..rate)
                .flat_map(|i| {
                    [
                        tone(i, 0.455 * f64::from(out)),
                        tone(i, 0.51 * f64::from(out)),
                    ]
                })
                .collect();
            let audio = resample(&source, 2, rate, out);
            let pow = |ch: usize| {
                audio.as_chunks::<2>().0[256..out as usize - 256]
                    .iter()
                    .map(|x| x[ch].powi(2))
                    .sum::<f32>()
                    / (out - 512) as f32
            };
            assert!((pow(0) - 0.5).abs() < 0.001);
            assert!(pow(1) < 1e-6);
        }
    }

    #[test]
    fn keeps_positions_and_dc_for_short_irregular_and_stereo_inputs() {
        for rate in [8000, 22050, 44100, 47999, 48000, 96000] {
            for out in [16000, 22050, 44100, 48000] {
                let mut signal = vec![0.0; rate as usize * 2];
                signal[(rate / 2 * 2) as usize] = 1.0;
                let x = resample(&signal, 2, rate, out);
                let peak = x
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                    .unwrap()
                    .0;
                assert!(peak.abs_diff(out as usize) <= 2);
                assert!(x.iter().skip(1).step_by(2).all(|&x| x == 0.0));
                for len in [1, 3, 111] {
                    let y = resample(&vec![0.25; len], 1, rate, out);
                    assert_eq!(
                        y.len(),
                        (len as f64 * out as f64 / rate as f64).round() as usize
                    );
                    assert!(y.iter().all(|v| (*v - 0.25).abs() < 2e-6));
                }
            }
        }
    }
}
