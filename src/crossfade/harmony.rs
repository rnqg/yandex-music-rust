use symphonia::core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 1024;

pub(super) struct Tonal {
    stride: usize,
    taps: Vec<f32>,
    input: Vec<[f32; 2]>,
    filtered: Vec<[f32; 2]>,
}

impl Tonal {
    pub(super) fn new(stride: usize) -> Self {
        let radius = 8 * stride;
        let mut taps: Vec<_> = (0..=2 * radius).map(|i| {
            let x = std::f64::consts::PI * (i as f64 - radius as f64);
            let phase = x * 0.9 / stride as f64;
            let response = if i == radius { 1.0 } else { phase.sin() / phase };
            let theta = x / radius as f64;
            (response * (0.42 + 0.5 * theta.cos() + 0.08 * (2.0 * theta).cos())) as f32
        }).collect();
        let sum: f32 = taps.iter().sum();
        for v in &mut taps { *v /= sum; }
        Self {
            stride,
            taps,
            input: vec![[0.0; 2]; radius - stride / 2],
            filtered: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, frame: [f32; 2]) {
        self.input.push(frame);
        if self.input.len() >= 272 * self.stride { self.flush(); }
    }

    fn flush(&mut self) {
        let mut used = 0;
        for window in self.input.windows(self.taps.len()).step_by(self.stride) {
            let mut bands = [[0.0; 2]; 4];
            for (p, t) in window.as_chunks::<4>().0.iter().zip(self.taps.as_chunks::<4>().0) {
                for j in 0..4 {
                    bands[j][0] += p[j][0] * t[j];
                    bands[j][1] += p[j][1] * t[j];
                }
            }
            let last = self.taps.len() - 1;
            self.filtered.push(std::array::from_fn(|c| {
                bands.iter().map(|b| b[c]).sum::<f32>() + window[last][c] * self.taps[last]
            }));
            used += self.stride;
        }
        self.input.drain(..used);
    }

    pub(super) fn finish(mut self) -> Vec<[f32; 2]> {
        self.input.resize(self.input.len() + 7 * self.stride + 1 + self.stride / 2, [0.0; 2]);
        self.flush();
        self.filtered
    }

    fn reduce(signal: &[f32], channels: usize, stride: usize) -> Vec<[f32; 2]> {
        let mut filter = Self::new(stride);
        for x in signal.chunks_exact(channels) {
            filter.push([x[0], x[channels - 1]]);
        }
        filter.finish()
    }
}

fn stereo_power(spectrum: &[Complex], k: usize) -> f32 {
    let a = spectrum[k];
    let b = spectrum[(spectrum.len() - k) % spectrum.len()];
    0.25 * (a.re * a.re + a.im * a.im + b.re * b.re + b.im * b.im)
}

pub(crate) struct Harmony {
    frames: Vec<[f32; 12]>,
    bass: Vec<[f32; 12]>,
    hop: f32,
}

fn bass_profile(samples: &[[f32; 2]], rate: f32) -> Vec<[f32; 12]> {
    const N: usize = SIZE * 2;
    let fft = Fft::new(N);
    let window: Vec<_> = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
    let mut bins = vec![Complex::default(); N];
    let mut levels = vec![0.0; N / 2];
    let scale = rate / N as f32;
    let first = (36.0 / scale).ceil() as usize;
    let last = (196.0 / scale).floor() as usize;
    samples.windows(N).step_by(SIZE).map(|block| {
        let mut chroma = [0.0; 12];
        for ((bin, x), w) in bins.iter_mut().zip(block).zip(&window) {
            *bin = Complex::new(x[0] * w, x[1] * w);
        }
        fft.fft_inplace(&mut bins);
        for (k, m) in levels.iter_mut().enumerate().take(last+2) {
            *m = stereo_power(&bins, k).max(1e-12).ln();
        }
        let floor = levels[first..=last].iter().sum::<f32>() / (last-first+1) as f32;
        for k in first..=last {
            let (a,b,c) = (levels[k-1],levels[k],levels[k+1]);
            if b <= a || b <= c || b < floor + 2.4 || b < -4.0 { continue; }
            let hz = scale * (k as f32 + 0.5*(a-c)/(a-2.0*b+c));
            let pitch = 69.0 + 12.0*(hz/440.0).log2();
            let weight = (b*0.4).exp() * (1.0 - (pitch - pitch.round()).abs());
            chroma[pitch.round() as usize % 12] += weight;
        }
        chroma
    }).collect()
}

impl Harmony {
    pub fn read(samples: &[[f32; 2]], rate: f32) -> Self {
        Self::analyze(samples,rate,true)
    }

    pub(super) fn from_pcm(pcm: &[f32], rate: u32, channels: usize) -> Self {
        let stride = (rate as usize / 5000).max(1);
        Self::read(&Tonal::reduce(pcm, channels, stride), rate as f32 / stride as f32)
    }

    pub(super) fn analyze(samples: &[[f32; 2]], rate: f32, studio: bool) -> Self {
        let fft = Fft::new(SIZE);
        let window: Vec<_> = (0..SIZE).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).collect();
        let mut spectrum = vec![Complex::default(); SIZE];
        let mut magnitudes = vec![0.0; SIZE / 2];
        let mut frames = Vec::new();
        for block in samples.windows(SIZE).step_by(SIZE / 2) {
            if studio {
                for ((z, v), w) in spectrum.iter_mut().zip(block).zip(&window) {
                    *z = Complex::new(v[0] * w, v[1] * w);
                }
                fft.fft_inplace(&mut spectrum);
                for (k, m) in magnitudes.iter_mut().enumerate() {
                    *m = stereo_power(&spectrum, k).sqrt();
                }
            } else {
                let balance: f32 = block.iter().map(|p| p[1] * p[1] - p[0] * p[0]).sum();
                let ch = usize::from(balance > 0.0);
                for ((z, v), w) in spectrum.iter_mut().zip(block).zip(&window) {
                    *z = Complex::new(v[ch] * w, 0.0);
                }
                fft.fft_inplace(&mut spectrum);
                for (m, z) in magnitudes.iter_mut().zip(&spectrum) { *m = (z.re * z.re + z.im * z.im).sqrt(); }
            }
            let mut chroma = [0.0; 12];
            let first = (120.0 * SIZE as f32 / rate).ceil() as usize;
            let last = (1600.0 * SIZE as f32 / rate) as usize;
            let bins = &magnitudes[first..=last];
            let average = bins.iter().sum::<f32>() / bins.len() as f32;
            for k in first..=last {
                let (a,b,c) = (magnitudes[k-1], magnitudes[k], magnitudes[k+1]);
                if b < 0.05 || b < average * 4.0 || b <= a || b <= c { continue; }
                let offset = (0.5 * (a - c) / (a - 2.0 * b + c)).clamp(-0.5, 0.5);
                let hz = (k as f32 + offset) * rate / SIZE as f32;
                let note = (69.0 + 12.0 * (hz / 440.0).log2()).round() as usize;
                chroma[note % 12] += b;
            }
            frames.push(chroma);
        }
        Self { frames, bass: if studio { bass_profile(samples,rate) } else { Vec::new() }, hop: SIZE as f32 * 0.5 / rate }
    }

    fn profile(&self, from: f32, to: f32) -> Option<[f32; 12]> {
        let first = (from / self.hop - 1.0).round().max(0.0) as usize;
        let count = ((to - from) / self.hop).ceil().max(1.0) as usize;
        let mut chroma = [0.0; 12];
        let mut tonal = 0;
        let frames = self.frames.get(first..(first + count).min(self.frames.len()))?;
        for frame in frames {
            let sum: f32 = frame.iter().sum();
            if sum < 0.1 { continue; }
            tonal += 1;
            for (acc, v) in chroma.iter_mut().zip(frame) { *acc += v / sum; }
        }
        if tonal < 3 || tonal * 3 < frames.len() { return None; }
        for x in &mut chroma { *x /= tonal as f32; }
        (chroma.iter().copied().fold(0.0, f32::max) > 0.20).then_some(chroma)
    }

    pub(super) fn low_conflicts(
        chords: &[f32],
        bass: &[f32],
        rate: u32,
        channels: usize,
    ) -> Vec<(f32, f32)> {
        let step = (rate as usize / 5000).max(1);
        let reduced = rate as f32 / step as f32;
        let reduce = |signal: &[f32]| Tonal::reduce(signal, channels, step);
        let upper = Self::read(&reduce(chords), reduced);
        bass_profile(&reduce(bass), reduced).iter().enumerate().filter_map(|(i, low)| {
            let at = (i+1) as f32 * SIZE as f32 / reduced;
            let high = upper.profile((at - 0.21).max(0.0), at + 0.21)?;
            let sum = low.iter().sum::<f32>();
            if sum < 0.10 { return None; }
            let conflict = (0..12).map(|j| low[j] / sum *
                (high[(j+1)%12] + high[(j+11)%12] + 0.55*high[(j+6)%12] -
                 0.52*high[j] - 0.25*(high[(j+5)%12] + high[(j+7)%12]))
            ).sum::<f32>();
            Some((at, ((conflict-0.11)*2.1).clamp(0.0,1.0)))
        }).collect()
    }

    pub(super) fn dissonance(&self,right:&Self,length:f32,beat:f32)->Vec<(f32,f32)>{
        let hop=(beat*0.5).clamp(0.18,0.4);
        (1..(length/hop) as usize).filter_map(|i|{
            let t=i as f32*hop;
            let start=(t-hop).max(0.0);
            let stop=(t+hop).min(length);
            let a=self.profile(start,stop)?;
            let b=right.profile(start,stop)?;
            let tension:f32=(0..12).map(|k|{
                a[k]*(b[(k+1)%12]+b[(k+11)%12]+0.62*b[(k+6)%12]-0.6*b[k]
                    -0.3*(b[(k+5)%12]+b[(k+7)%12]))
            }).sum();
            Some((t,((tension-0.09)*3.2).clamp(0.0,1.0)))
        }).collect()
    }
    pub fn clashes(&self, from: f32, to: f32, other: &Self, intro: f32, until: f32) -> Option<bool> {
        let left = self.profile(from, to)?;
        let right = other.profile(intro, until)?;
        let mut tension = 0.0;
        let mut consonance = 0.0;
        for i in 0..12 {
            tension += left[i] * (right[(i+1)%12] + right[(i+11)%12] + 0.65 * right[(i+6)%12]);
            consonance += left[i] * (right[i] + 0.65 * (right[(i+5)%12] + right[(i+7)%12]));
        }
        Some(tension > 0.17 && tension > consonance * 1.45)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Key {
    pub tonic: usize,
    pub minor: bool,
    pub confidence: f32,
}

fn studio_key(upper: [f32; 12], bass: [f32; 12]) -> Option<Key> {
    const WEIGHTS: [[f32; 24]; 2] = [
        [1.916812, -1.268496, 0.286866, -0.841821, 1.252086, -0.679236, -1.513538, 1.954683, -0.932839, -0.310198, -0.040370, 0.176052, 1.477332, -0.996214, 0.240509, -0.009384, 0.446182, 0.616415, -0.864970, 0.491240, -0.119787, -0.024411, -1.007396, -0.249516],
        [1.946158, -0.772465, -0.133253, 1.433903, -0.726988, -0.834776, -0.774625, 2.072818, -0.483553, -1.295422, 0.426909, -0.858704, 1.814666, -0.213676, -0.492684, 0.166061, -0.197875, -0.201137, -0.511026, 0.221576, -0.095924, -0.592575, 0.005595, 0.097000],
    ];
    if upper.iter().filter(|&&v| v > 0.045).count() < 3 {
        return key(&upper);
    }
    let normalize = |x: [f32; 12]| {
        let mean = x.iter().sum::<f32>() / 12.0;
        let size = x.iter().map(|v| (v - mean).powi(2)).sum::<f32>().sqrt().max(0.13);
        x.map(|v| (v - mean) / size)
    };
    let (a, b) = (normalize(upper), normalize(bass));
    let mut scores = [0.0; 24];
    for (i, score) in scores.iter_mut().enumerate() {
        let w = &WEIGHTS[i / 12];
        for j in 0..12 {
            let k = (j + i) % 12;
            *score += w[j] * a[k] + w[j + 12] * b[k];
        }
    }
    let (id, &best) = scores.iter().enumerate().max_by(|a,b| a.1.total_cmp(b.1))?;
    let mass = scores.iter().map(|v| (v - best).exp()).sum::<f32>();
    let runner = scores.iter().enumerate().filter(|&(i,_)| i != id)
        .map(|(_,v)| *v).fold(f32::NEG_INFINITY, f32::max);
    let confidence = (1.0 - (runner - best).exp()) / mass;
    if confidence < 0.10 {
        if let Some(mut fallback) = key(&upper).filter(|k| k.confidence > 0.5) {
            fallback.confidence *= 0.35;
            return Some(fallback);
        }
    }
    (confidence > 0.035).then_some(Key { tonic: id % 12, minor: id >= 12, confidence })
}

impl Key {
    fn wheel(self) -> usize {
        let major = if self.minor { self.tonic+3 } else { self.tonic };
        (major*7+7)%12+1
    }

    pub fn affinity(self, other: Self) -> f32 {
        let d = self.wheel().abs_diff(other.wheel());
        let delta = d.min(12-d);
        let score = match (delta, self.minor == other.minor) {
            (0,true) => 1.0,
            (0,false) => 0.85,
            (1,true) => 0.74,
            (1,false) => 0.32,
            (2,_) => 0.0,
            _ => -0.5,
        };
        score * self.confidence.min(other.confidence)
    }
}

pub(super) fn key(chroma: &[f32;12]) -> Option<Key> {
    let major = [6.35,2.23,3.48,2.33,4.38,4.09,2.52,5.19,2.39,3.66,2.29,2.88];
    let minor = [6.33,2.68,3.52,5.38,2.60,3.53,2.54,4.75,3.98,2.69,3.34,3.17];
    let mean = chroma.iter().sum::<f32>() / 12.0;
    let norm = chroma.iter().map(|x| (x-mean).powi(2)).sum::<f32>().sqrt();
    if norm < 1e-5 || chroma.iter().filter(|&&x| x>mean*0.8).count()<3 { return None; }
    let mut best = (0.0_f32,0,false);
    let mut second = 0.0_f32;
    for (mode, profile) in [(false,major),(true,minor)] {
        let center = profile.iter().sum::<f32>()/12.0;
        let size = profile.iter().map(|v| (v-center).powi(2)).sum::<f32>().sqrt();
        for tonic in 0..12 {
            let fit = (0..12).map(|i| (chroma[(i+tonic)%12]-mean)*(profile[i]-center)).sum::<f32>()/(size*norm);
            if fit > best.0 { second=best.0; best=(fit,tonic,mode); } else { second=second.max(fit); }
        }
    }
    let confidence = best.0 * ((best.0-second)*6.0).clamp(0.0,1.0);
    (best.0>0.48 && confidence>0.08).then_some(Key { tonic:best.1,minor:best.2,confidence })
}

impl Harmony {
    pub(super) fn distribution(&self, from: f32, to: f32) -> [f32;12] {
        Self::pool(&self.frames,self.hop,from,to)
    }

    fn tonality(&self, from: f32, to: f32) -> Option<Key> {
        let upper = self.distribution(from, to);
        if to - from < 3.0 || self.bass.is_empty() {
            return key(&upper);
        }
        let bass = Self::pool(&self.bass, self.hop * 2.0, from, to);
        studio_key(upper, bass)
    }

    fn pool(frames: &[[f32;12]],hop:f32,from:f32,to:f32)->[f32;12] {
        let start = ((from / hop).floor() as usize).min(frames.len());
        let stop = ((to / hop).ceil() as usize).min(frames.len()).max(start);
        let mut sum = [0.0;12];
        for frame in &frames[start..stop] {
            let weight = frame.iter().sum::<f32>();
            if weight < 0.1 { continue; }
            for (s,x) in sum.iter_mut().zip(frame) { *s += x / weight; }
        }
        let total = sum.iter().sum::<f32>().max(1.0);
        sum.map(|x| x/total)
    }

    fn chord(&self, start: f32, duration: f32) -> Option<Key> {
        let chroma = self.distribution(start, start+duration);
        let mut top = None;
        let mut best = 0.0;
        for tonic in 0..12 {
            for third in [3,4] {
                let t = chroma[tonic];
                let m = chroma[(tonic+third)%12];
                let f = chroma[(tonic+7)%12];
                let score = t + m + f;
                if score > best && t>0.12 && m>0.075 && f>0.075 && score>0.49 {
                    best = score;
                    top = Some(Key { tonic, minor: third==3, confidence: score });
                }
            }
        }
        top
    }

    pub(super) fn resolve_tail(&self,right:&Self,start:f32,end:f32)->Option<i8> {
        let span=end-start;
        if span<1.4 { return None; }
        let mut votes=[0;3];
        let mut total=[0.0;3];
        for i in 0..4 {
            let at=start+span*i as f32/4.0;
            let until=at+span*0.25;
            let (Some(a),Some(b))=(self.profile(at,until),right.profile(at,until)) else { continue };
            let mut score=[0.0;3];
            for (j,delta) in [-1,0,1].into_iter().enumerate() {
                for (n,x) in a.iter().enumerate() {
                    let k=(n as i32+delta+12) as usize%12;
                    score[j]+=x*(b[k]+0.55*(b[(k+5)%12]+b[(k+7)%12])
                        -b[(k+1)%12]-b[(k+11)%12]-0.6*b[(k+6)%12]);
                }
                total[j]+=score[j];
            }
            if score[1]<0.0 {
                let j=if score[2]>score[0] { 2 } else { 0 };
                if score[j]>0.12 { votes[j]+=1; }
            }
        }
        let j=if total[2]>total[0] { 2 } else { 0 };
        (votes[j]>=3 && total[j]-total[1]>0.8).then_some(j as i8-1)
    }

    pub(super) fn compatibility(&self, start: f32, right: &Self, cue: f32, span: f32, speed: f32, beat: f32) -> f32 {
        let local = self.tonality(start,start+span).zip(right.tonality(cue,cue+span*speed));
        let base = local.map_or(0.0, |(x,y)| x.affinity(y));
        let step = beat*2.0;
        let mut matched = 0.0;
        let mut previous: Option<(Key,Key)> = None;
        let count = (span/step).floor() as usize;
        for i in 0..count {
            let t = i as f32 * step;
            let pair = self.chord(start+t,step).zip(right.chord(cue+t*speed,step*speed));
            if let Some((a,b)) = pair {
                matched += a.affinity(b);
                if let Some((p,q)) = previous {
                    if (a.tonic+12-p.tonic)%12 == (b.tonic+12-q.tonic)%12 && a.tonic!=p.tonic {
                        matched += 0.25;
                    }
                }
            }
            previous = pair;
        }
        0.42*base + 0.36*matched/count.max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tone_filter_keeps_timing_and_both_channels_across_buffer_edges() {
        for stride in [1, 3, 8, 9, 19, 38] {
            for length in [0, 1, 31, 255, 256, 257, 513, 1057] {
                let input = vec![0.25; length * stride + stride - 1];
                let out = Tonal::reduce(&input, 1, stride);
                assert_eq!(out.len(), length);
                for frame in out.iter().skip(8).take(length.saturating_sub(16)) {
                    assert!((frame[0] - 0.25).abs() < 0.00001 && frame[0] == frame[1]);
                }
            }
            let mut input = vec![0.0; 1024 * stride * 2];
            for index in [254, 513, 773] {
                let at = (index * stride + stride / 2) * 2;
                input[at] = 1.0;
                input[at + 1] = -1.0;
            }
            let out = Tonal::reduce(&input, 2, stride);
            for index in [254, 513, 773] {
                assert!(out[index][0] > 0.8 / stride as f32);
                assert!(out[index][0] > out[index - 1][0].abs().max(out[index + 1][0].abs()));
            }
            assert!(out.iter().all(|f| f[0] == -f[1]));
        }
    }

    #[test]
    fn stereo_chords_and_opposing_bass_survive_panning_and_channel_exchange() {
        let signal = |swap: bool| (0..16000).map(|i| {
            let time = std::f32::consts::TAU * i as f32 / 8000.0;
            let bass = 0.1 * (time * 110.0).sin();
            let x = bass + 0.14 * (time * 440.0).sin();
            let y = -bass + 0.10 * (time * 523.25).sin();
            if swap { [y, x] } else { [x, y] }
        }).collect::<Vec<_>>();
        let left = Harmony::read(&signal(false), 8000.0);
        let right = Harmony::read(&signal(true), 8000.0);
        let notes = left.profile(0.0, 1.8).unwrap();
        assert!(notes[0] > 0.28 && notes[9] > 0.38, "{notes:?}");
        let other = right.profile(0.0, 1.8).unwrap();
        assert!(notes.iter().zip(other).all(|(a, b)| (a-b).abs() < 0.001));
        let bass = Harmony::pool(&left.bass, left.hop * 2.0, 0.0, 1.8);
        assert!(bass[9] > 0.90, "{bass:?}");
    }

    #[test]
    fn high_percussion_cannot_fold_to_a_conflicting_note_in_studio() {
        for rate in [32000, 44100, 48000, 96000] {
            let signal = |hz: f32| (0..rate * 2).map(|i| {
                (0.18 * (std::f64::consts::TAU * i as f64 * hz as f64 / rate as f64).sin()) as f32
            }).collect::<Vec<_>>();
            let bass = signal(110.0);
            let alias = rate as f32 / (rate / 5000) as f32 - 466.16;
            let risk = |hz| Harmony::low_conflicts(&signal(hz), &bass, rate, 1)
                .iter().map(|x| x.1).fold(0.0_f32, f32::max);
            assert!(risk(alias) < 0.05, "{rate} Hz alias {}", risk(alias));
            assert!(risk(466.16) > 0.80);
        }
    }

    #[test]
    fn bass_lead_checks_the_fundamental_against_the_current_chord() {
        let tone = |hz: f32| (0..16000)
            .map(|i| 0.1 * (std::f32::consts::TAU * hz * i as f32 / 8000.0).sin())
            .collect::<Vec<_>>();
        let bass = tone(110.0);
        let risk = |hz| Harmony::low_conflicts(&tone(hz), &bass, 8000, 1)
            .iter().map(|x| x.1).fold(0.0_f32, f32::max);
        assert!(risk(466.16) > 0.80);
        assert!(risk(440.0) < 0.05);
        assert!(risk(330.0) < 0.05);
    }

    #[test]
    #[ignore = "MUSIC_KEYS contains paired 5 kHz stereo s16le .pcm and integer .key files"]
    fn labelled_keys() {
        let dir = std::env::var_os("MUSIC_KEYS").unwrap();
        let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().map(|p| p.unwrap().path())
            .filter(|p| p.extension().is_some_and(|s| s == "pcm")).collect();
        paths.sort();
        assert!(!paths.is_empty());
        for path in paths {
            let id = path.file_stem().unwrap().to_str().unwrap();
            let target = std::fs::read_to_string(path.with_extension("key")).unwrap().trim().parse::<usize>().unwrap();
            assert!(target < 24);
            let samples: Vec<_> = std::fs::read(&path).unwrap().as_chunks::<4>().0.iter().map(|s| {
                [i16::from_le_bytes([s[0],s[1]]) as f32 / 32768.0, i16::from_le_bytes([s[2],s[3]]) as f32 / 32768.0]
            }).collect();
            let h = Harmony::read(&samples, 5000.0);
            let length = samples.len() as f32 / 5000.0;
            let classify = |key: Option<Key>| key.map_or(24, |k| k.tonic + usize::from(k.minor)*12);
            for section in 0..=length as usize/12 {
                let (from,to) = if section == 0 { (0.0,length) } else { ((section-1) as f32*12.0,section as f32*12.0) };
                let treble = h.distribution(from,to);
                let bass = Harmony::pool(&h.bass,h.hop*2.0,from,to);
                let features = treble.iter().chain(&bass).map(|x| x.to_string()).collect::<Vec<_>>().join(" ");
                println!("KEY {id} {target} {section} {} {} {features}",classify(key(&treble)),classify(h.tonality(from,to)));
            }
        }
    }

    #[test]
    fn stable_local_semitone_clash_can_resolve_but_a_unison_cannot_improve() {
        let pitch=|i:usize| {
            let mut v=[0.0;12];
            v[i]=1.0;
            Harmony { bass:vec![], frames:vec![v;80],hop:0.05 }
        };
        assert_eq!(pitch(0).resolve_tail(&pitch(1),0.0,4.0),Some(1));
        assert_eq!(pitch(0).resolve_tail(&pitch(11),0.0,4.0),Some(-1));
        assert_eq!(pitch(0).resolve_tail(&pitch(0),0.0,4.0),None);
    }

    #[test]
    fn studio_key_requires_evidence_and_respects_rotations() {
        assert!(studio_key([0.0;12],[0.0;12]).is_none());
        assert!(studio_key([1.0/12.0;12],[0.0;12]).is_none());
        for shift in 0..12 {
            let mut chord = [0.0;12];
            let mut bass = [0.0;12];
            bass[shift] = 1.0;
            chord[shift] = 0.36;
            chord[(shift+7)%12] = 0.32;
            for third in [3,4] {
                chord[(shift+third)%12] = 0.32;
                let k = studio_key(chord,bass).unwrap();
                assert_eq!((k.tonic,k.minor),(shift,third==3));
                chord[(shift+third)%12] = 0.0;
            }
        }
    }

    #[test]
    fn distinguishes_modes_transpositions_and_relative_keys() {
        for root in 0..12 {
            let triad = |n:usize, third:usize| {
                let mut v = [0.0;12];
                v[n%12]=0.42;
                v[(n+third)%12]=0.31;
                v[(n+7)%12]=0.27;
                key(&v).unwrap()
            };
            let a = triad(root,4);
            let b = triad(root+9,3);
            assert_eq!((a.tonic,a.minor),(root,false));
            assert_eq!((b.tonic,b.minor),((root+9)%12,true));
            assert_eq!(a.wheel(),b.wheel());
            assert!(a.affinity(b)>a.affinity(triad(root+1,4)));
        }
        assert!(key(&[1.0;12]).is_none());
    }
}
