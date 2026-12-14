use symphonia::core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 1024;
const BINS: usize = 225;
const HOP: usize = 320;
const HISTORY: usize = 5;

pub(super) struct Articulation {
    fft: Fft,
    taper: [f32; SIZE],
}

impl Articulation {
    pub(super) fn new() -> Self {
        Self {
            fft: Fft::new(SIZE),
            taper: std::array::from_fn(|i| {
                let phase = i as f32 * std::f32::consts::TAU / (SIZE - 1) as f32;
                (1.0 - phase.cos()) / SIZE as f32
            }),
        }
    }

    pub(super) fn measure(&self, pcm: &[f32]) -> [f32; 5] {
        let mut history = [[0.0_f32; BINS]; HISTORY];
        let mut frame = [Complex::default(); SIZE];
        let mut attacks = [0.0_f32; 5];
        for (index, window) in pcm.windows(SIZE).step_by(HOP).enumerate() {
            for ((z, x), weight) in frame.iter_mut().zip(window).zip(&self.taper) {
                *z = Complex::new(x * weight, 0.0);
            }
            self.fft.fft_inplace(&mut frame);
            let band: [f32; BINS] = std::array::from_fn(|i| frame[i].re.hypot(frame[i].im));
            let slot = index % HISTORY;
            if index >= HISTORY {
                let previous = |k: usize| history[slot][k].max(history[(slot + 1) % HISTORY][k]);
                let mut fresh = 0.0;
                let mut total = 0.00001;
                for k in 5..BINS - 2 {
                    let before = previous(k).max(0.8 * previous(k - 1).max(previous(k + 1)));
                    let background = band[k - 2].max(band[k + 2]);
                    let growth = (band[k] - (1.35 * before).max(1.6 * background)).max(0.0);
                    fresh += growth * growth;
                    total += band[k] * band[k];
                }
                let time = index * HOP + SIZE / 2;
                let at = time.saturating_sub(HISTORY * HOP + SIZE / 2) / 7680;
                if at >= attacks.len() {
                    break;
                }
                attacks[at] = attacks[at].max(fresh / total);
            }
            history[slot] = band;
        }
        attacks
    }
}

pub(super) struct Coda {
    notes: Vec<(f32, f32)>,
}

impl Coda {
    pub(super) fn read(map: &super::song_map::Map) -> Self {
        let mut notes = Vec::new();
        for (i, w) in map.windows.iter().enumerate().rev() {
            if w.attack < 0.045 || w.energy < 0.003 {
                continue;
            }
            let start = i.saturating_sub(6);
            let stop = (i + 7).min(map.windows.len());
            let neighbors = &map.windows[start..stop];
            if neighbors
                .iter()
                .filter(|x| x.energy > 0.003 && x.attack > 0.045)
                .count()
                < 3
            {
                continue;
            }
            let weight = ((w.attack - 0.035) / 0.10).clamp(0.0, 1.0)
                * ((w.energy - 0.003) / 0.009).clamp(0.0, 1.0);
            if weight > 0.05 {
                notes.push((w.at + 0.36, weight));
            }
        }
        Self { notes }
    }

    pub(super) fn exit(&self, duration: f32) -> Option<f32> {
        let &(last, _) = self.notes.first()?;
        Some((last + 0.48).min(duration - 0.25))
    }

    pub(super) fn lost(&self, end: f32, bar: f32) -> f32 {
        let mut notes = 0.0;
        let mut span = 0.0_f32;
        for &(t, confidence) in &self.notes {
            if t <= end {
                break;
            }
            notes += confidence;
            span = span.max(t - end);
        }
        let bars = (span / bar.clamp(1.0, 4.0)).min(notes * 0.50);
        (0.50 * (bars - 1.0).max(0.0).ln_1p()).min(1.75)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_repeated_quiet_notes_without_chasing_a_single_late_noise() {
        use super::super::song_map::{Map, Window};
        let mut map = Map {
            windows: (0..100)
                .map(|i| Window {
                    at: i as f32 * 0.48,
                    energy: 0.013,
                    ..Default::default()
                })
                .collect(),
        };
        map.windows[97].attack = 0.35;
        assert!(Coda::read(&map).exit(48.0).is_none());
        for i in (52..85).step_by(2) {
            map.windows[i].attack = 0.17;
        }
        let coda = Coda::read(&map);
        assert!(coda.exit(48.0).is_some_and(|x| (40.0..42.0).contains(&x)));
        assert!(coda.lost(28.0, 2.0) > coda.lost(34.0, 2.0));
        assert_eq!(coda.lost(39.0, 2.0), 0.0);
        for w in &mut map.windows {
            w.energy = 0.0007;
        }
        assert_eq!(Coda::read(&map).lost(28.0, 2.0), 0.0);
    }

    #[test]
    fn hears_fading_notes_but_not_a_sustained_chord_or_a_click() {
        let detector = Articulation::new();
        let music = |changing: bool| {
            (0..48000)
                .map(|i| {
                    let t = i as f32 / 16000.0;
                    let note = if changing && (i / 3840) % 2 == 0 {
                        330.0
                    } else {
                        493.88
                    };
                    (std::f32::consts::TAU * note * t).sin() * 0.035 * (-0.55 * t).exp()
                })
                .collect::<Vec<_>>()
        };
        let held = detector.measure(&music(false));
        let played = detector.measure(&music(true));
        assert!(held.iter().all(|&x| x < 0.01), "{held:?}");
        assert!(played.iter().all(|&x| x > 0.1), "{played:?}");
        let mut click = vec![0.0; 48000];
        click[12500] = 0.8;
        assert!(detector.measure(&click).iter().all(|&x| x < 0.01));
        assert_eq!(detector.measure(&[]), [0.0; 5]);
    }
}
