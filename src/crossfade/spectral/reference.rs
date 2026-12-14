use super::stems;
use super::Stems;
use crate::crossfade::{advanced::Style, arrangement::Deck, bridge::Bridge, harmony::Harmony};

pub(super) fn capture_key(pcm: &[f32], rate: u32, channels: usize) -> Option<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let root = std::path::PathBuf::from(std::env::var_os("MUSIC_TEST_STEM_REPLAY")?)
        .canonicalize()
        .unwrap();
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    assert!(root != tmp && root.starts_with(tmp));
    let mut hash = Sha256::new();
    hash.update(include_bytes!("../spectral.rs"));
    hash.update(include_bytes!("hybrid.rs"));
    hash.update(include_bytes!("rate.rs"));
    hash.update(include_bytes!("../models.rs"));
    hash.update(rate.to_le_bytes());
    hash.update(channels.to_le_bytes());
    for x in pcm {
        hash.update(x.to_le_bytes());
    }
    let path = root.join(format!("{:x}.pcm", hash.finalize()));
    assert!(!path.is_symlink());
    println!(
        "stem {} {rate} {channels} {}",
        path.file_stem().unwrap().to_string_lossy(),
        pcm.len()
    );
    Some(path)
}

pub(super) fn save(path: &std::path::Path, tracks: [&[f32]; 4]) -> Result<(), String> {
    use std::io::Write;
    let mut file =
        std::io::BufWriter::new(std::fs::File::create_new(path).map_err(|e| e.to_string())?);
    for x in tracks.into_iter().flatten() {
        file.write_all(&x.to_le_bytes())
            .map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())
}

pub(super) fn replay(path: &std::path::Path, len: usize) -> Result<Stems, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() != 16 * len || len == 0 {
        return Err("Повреждён тестовый набор дорожек".into());
    }
    let track = |k: usize| {
        bytes[4 * k * len..4 * (k + 1) * len]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&x| f32::from_le_bytes(x))
            .collect()
    };
    Ok(Stems {
        voice: track(1),
        bass: track(2),
        other: track(3),
    })
}

struct Recording {
    mixture: Vec<f32>,
    split: Stems,
    truth: [Vec<f32>; 4],
}

impl Recording {
    fn deck(&self) -> Deck<'_> {
        Deck {
            pcm: &self.mixture,
            vocals: &self.split.voice,
            harmonic: &self.split.other,
            bass: Some(&self.split.bass),
        }
    }

    fn harmony(&self) -> Harmony {
        let frames: Vec<_> = self
            .split
            .other
            .as_chunks::<16>()
            .0
            .iter()
            .map(|p| {
                let mut s = [0.0; 2];
                for v in p.as_chunks::<2>().0.iter() {
                    s[0] += v[0] / 8.0;
                    s[1] += v[1] / 8.0;
                }
                s
            })
            .collect();
        Harmony::read(&frames, 44100.0 / 8.0)
    }
}

fn projection(tracks: [&[f32]; 8], audio: &[f32]) -> [f64; 8] {
    let cross = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| f64::from(x) * f64::from(y))
            .sum::<f64>()
    };
    let mut system = [[0.0; 9]; 8];
    let mut trace = 0.0;
    for i in 0..8 {
        for j in 0..=i {
            system[i][j] = cross(tracks[i], tracks[j]);
            system[j][i] = system[i][j];
        }
        trace += system[i][i];
        system[i][8] = cross(tracks[i], audio);
    }
    for (i, row) in system.iter_mut().enumerate() {
        row[i] += 1e-5 * trace + 1e-10;
    }
    for i in 0..8 {
        let pivot = system[i].map(|v| v / system[i][i]);
        for (j, row) in system.iter_mut().enumerate() {
            if i == j {
                continue;
            }
            let scale = row[i];
            for (v, w) in row.iter_mut().zip(pivot) {
                *v -= scale * w;
            }
        }
        system[i] = pivot;
    }
    system.map(|r| r[8])
}

fn measure_duet(index: usize, a: &Recording, b: &Recording) {
    let frames = a.mixture.len() / 2;
    assert_eq!(frames * 2, b.mixture.len());
    let length = frames as f32 / 44100.0;
    let left = a.harmony();
    let right = b.harmony();
    let clash = left
        .clashes(0.0, length, &right, 0.0, length)
        .unwrap_or_default();
    let bridge = Bridge {
        length,
        cut: length * 0.5,
        width: length * 0.6,
        period: 0.5,
        locked: false,
        clash,
        tempo: None,
        style: Style::FilterReverb,
    };
    let (render, _, _) = bridge
        .select(
            a.deck(),
            b.deck(),
            44100,
            2,
            crate::crossfade::bridge::Audition {
                tension: &left.dissonance(&right, length, 0.5),
                ..Default::default()
            },
            &|| true,
        )
        .unwrap();
    if let Some(folder) = std::env::var_os("MUSIC_DUET_OUTPUT") {
        use std::{io::Write, path::PathBuf};
        let root = PathBuf::from(folder).canonicalize().unwrap();
        assert!(root.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        let mut file = std::io::BufWriter::new(
            std::fs::File::create_new(root.join(format!("{index}.pcm"))).unwrap(),
        );
        assert_eq!(render.len(), a.mixture.len());
        for sample in &render {
            assert!(sample.is_finite());
            file.write_all(&sample.to_le_bytes()).unwrap();
        }
        file.flush().unwrap();
    }
    let baseline: Vec<_> = a
        .mixture
        .iter()
        .zip(&b.mixture)
        .enumerate()
        .map(|(i, (x, y))| {
            let (enter, leave) =
                (std::f32::consts::FRAC_PI_2 * (i / 2) as f32 / frames as f32).sin_cos();
            x * leave + y * enter
        })
        .collect();
    for (name, output) in [("blend", baseline), ("studio", render)] {
        let mut overlap = 0;
        let mut available = 0;
        let mut lost = 0;
        let mut present = 0;
        let mut foreground = [Vec::new(), Vec::new()];
        let mut loudest = 0.0_f64;
        for (i, block) in output.as_chunks::<8820>().0.iter().enumerate() {
            let tracks = std::array::from_fn(|j| {
                let p = if j < 4 { a } else { b };
                &p.truth[j % 4][i * 8820..(i + 1) * 8820]
            });
            let gains = projection(tracks, block);
            let rms = |x: &[f32]| {
                (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
            };
            let voices = [0, 4].map(|j| rms(tracks[j]));
            let [x, y] = [0, 4].map(|j| gains[j].abs() * voices[j / 4]);
            let minimum = (0.1 * rms(block)).max(0.003);
            let level = |v: f64| 20.0 * (v / minimum).max(0.00001).log10();
            for (record, voice) in foreground.iter_mut().zip([x, y]) {
                record.push(level(voice));
            }
            loudest = loudest.max(level(x.min(y)));
            if voices[0].min(voices[1]) >= 0.005 {
                available += 1;
                overlap += usize::from(x.min(y) > minimum);
            }
            if voices[0].max(voices[1]) >= 0.005 {
                present += 1;
                lost += usize::from(x.max(y) < minimum);
            }
        }
        let interruptions = foreground
            .iter()
            .map(|levels| {
                levels
                    .windows(3)
                    .filter(|v| v[0] > 4.0 && v[1] < -4.0 && v[2] > 4.0)
                    .count()
            })
            .sum::<usize>();
        println!("PRESENCE {index} {name} {loudest:.2} {interruptions}");
        println!("DUET {index} {name} {overlap} {available} {lost} {present}");
    }
}

#[test]
fn independent_projection_accounts_for_correlated_instruments() {
    let tracks: [Vec<f32>; 8] = std::array::from_fn(|j| {
        (0..4410)
            .map(|i| (i as f32 * (0.01 + j as f32 * 0.013)).sin())
            .collect()
    });
    let mut tracks = tracks;
    for i in 0..4410 {
        tracks[2][i] += tracks[0][i] * 0.7;
    }
    let audio: Vec<_> = (0..4410)
        .map(|i| 0.08 * tracks[0][i] + 0.62 * tracks[2][i] - 0.29 * tracks[4][i])
        .collect();
    let v = projection(tracks.each_ref().map(Vec::as_slice), &audio);
    assert!(
        (v[0] - 0.08).abs() < 0.001 && (v[4] + 0.29).abs() < 0.001 && (v[2] - 0.62).abs() < 0.001
    );
}

use crate::crossfade::models;
use std::time::{Duration, Instant};

fn quality(reference: &[f32], prediction: &[f32]) -> Option<(f64, f64)> {
    assert_eq!(reference.len(), prediction.len());
    let mut xy = 0.0;
    let mut xx = 0.0;
    let mut yy = 0.0;
    for (&x, &y) in reference.iter().zip(prediction) {
        let (x, y) = (f64::from(x), f64::from(y));
        xx += x * x;
        xy += x * y;
        yy += y * y;
    }
    if xx < 1e-8 * reference.len() as f64 {
        return None;
    }
    let aligned = xy * xy / xx;
    let db = |signal: f64, noise: f64| 10.0 * (signal.max(1e-15) / noise.max(1e-15)).log10();
    Some((db(aligned, yy - aligned), db(xx, xx + yy - 2.0 * xy)))
}

fn read_stems(path: &std::path::Path) -> [Vec<f32>; 4] {
    ["vocals", "bass", "other", "drums"].map(|name| {
        let bytes = std::fs::read(path.join(format!("{name}.pcm"))).unwrap();
        assert!(bytes.len().is_multiple_of(8));
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&x| f32::from_le_bytes(x))
            .collect()
    })
}

fn read_reference(path: &std::path::Path) -> ([Vec<f32>; 4], Vec<f32>) {
    let reference = read_stems(path);
    let mut mixture = vec![0.0; reference[0].len()];
    assert!(!mixture.is_empty());
    for track in &reference {
        assert_eq!(track.len(), mixture.len());
        for (x, y) in mixture.iter_mut().zip(track) {
            *x += y;
        }
    }

    (reference, mixture)
}

#[test]
#[ignore = "replays aligned studio estimates against labeled recordings"]
fn cached_vocal_transitions() {
    let root = std::path::PathBuf::from(std::env::var_os("MUSIC_REFERENCE_STEMS").unwrap());
    let saved = std::path::PathBuf::from(std::env::var_os("MUSIC_REPLAY_STEMS").unwrap());
    let prefix = std::env::var("MUSIC_REFERENCE_PREFIX").unwrap_or_default();
    let mut items: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|x| x.unwrap())
        .filter(|x| x.path().is_dir() && x.file_name().to_string_lossy().starts_with(&prefix))
        .collect();
    items.sort_by_key(|x| x.file_name());
    assert!(items.len() >= 2);
    let mut previous = None;
    let mut counts = [0usize; 4];
    for (i, path) in items.iter().enumerate() {
        let (truth, mixture) = read_reference(&path.path());
        let [voice, bass, other, _] = read_stems(&saved.join(path.file_name()));
        for track in [&voice, &bass, &other] {
            assert_eq!(track.len(), mixture.len());
        }
        let current = Recording {
            mixture,
            truth,
            split: Stems { voice, bass, other },
        };
        let confidence = crate::crossfade::bridge::activity::detect(current.deck(), 44100, 2);
        let power =
            |pcm: &[f32]| pcm.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / pcm.len() as f64;
        for ((lead, mix), score) in current.truth[0]
            .chunks(3528)
            .zip(current.mixture.chunks(3528))
            .zip(confidence)
        {
            let expected = power(lead) >= (0.01 * power(mix)).max(0.003_f64.powi(2));
            assert!((0.0..=1.0).contains(&score));
            counts[2 * usize::from(expected) + usize::from(score >= 0.5)] += 1;
        }
        if let Some(first) = &previous {
            measure_duet(i, first, &current);
        }
        previous = Some(current);
    }
    println!("ACTIVITY {counts:?}");
}

#[test]
#[ignore = "reads four aligned stereo 44.1 kHz f32le stems per reference directory"]
fn reference_separation() {
    let dir = std::env::var_os("MUSIC_REFERENCE_STEMS").unwrap();
    let mut items: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|x| x.unwrap().path())
        .filter(|x| x.is_dir())
        .collect();
    items.sort();
    assert!(!items.is_empty());
    models::set_enabled(true);
    let deadline = Instant::now() + Duration::from_secs(180);
    while !models::ready() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(models::ready(), "{}", models::status());
    let labels = ["vocals", "bass", "other", "drums"];
    let mut previous = None;
    for (i, path) in items.iter().enumerate() {
        let (reference, mixture) = read_reference(path);
        let split = match std::env::var("MUSIC_REFERENCE_ENGINE").as_deref() {
            Ok("unmix") => {
                let [voice, bass, other] = super::unmix(&mixture, &|| true).unwrap();
                Stems { voice, bass, other }
            }
            Ok("hybrid") => {
                let [voice, bass, other] = super::hybrid::split(&mixture, &|| true, None).unwrap();
                Stems { voice, bass, other }
            }
            Err(_) => stems(&mixture, 44100, 2, &|| true, None).unwrap(),
            Ok(mode) => panic!("Unknown separation engine {mode}"),
        };
        assert!(models::hybrid_ready(), "{}", models::status());
        let drums: Vec<_> = mixture
            .iter()
            .enumerate()
            .map(|(i, x)| x - split.voice[i] - split.bass[i] - split.other[i])
            .collect();
        let estimates = [&split.voice, &split.bass, &split.other, &drums];
        if let Some(folder) = std::env::var_os("MUSIC_ESTIMATED_STEMS") {
            use std::{io::Write, path::PathBuf};
            let root = PathBuf::from(folder).canonicalize().unwrap();
            assert!(root.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            let target = root.join(path.file_name().unwrap());
            std::fs::create_dir(&target).unwrap();
            for (name, data) in labels.iter().zip(estimates) {
                let mut file = std::io::BufWriter::new(
                    std::fs::File::create_new(target.join(format!("{name}.pcm"))).unwrap(),
                );
                for sample in data {
                    file.write_all(&sample.to_le_bytes()).unwrap();
                }
                file.flush().unwrap();
            }
        }
        for (k, name) in labels.iter().enumerate() {
            if let Some((si, sdr)) = quality(&reference[k], estimates[k]) {
                let (base, _) = quality(&reference[k], &mixture).unwrap();
                assert!(si.is_finite() && sdr.is_finite());
                println!("STEM {i} {name} {si:.5} {sdr:.5} {:.5}", si - base);
            } else {
                println!("SILENT {i} {name}");
            }
        }
        let current = Recording {
            mixture,
            split,
            truth: reference,
        };
        if let Some(first) = previous.as_ref() {
            measure_duet(i, first, &current);
        }
        previous = Some(current);
    }
}

#[test]
fn scale_invariance_does_not_hide_gain_error_in_sdr() {
    let a = [1.0, -1.0, 1.0, -1.0];
    let (si, sdr) = quality(&a, &[0.5, -0.5, 0.5, -0.5]).unwrap();
    assert!(si > 100.0 && (sdr - 6.02).abs() < 0.01);
    assert!(quality(&[0.0; 4], &a).is_none());
}
