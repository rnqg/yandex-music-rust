use super::*;
use crate::crossfade::{Control, Mix};
use rodio::dynamic_mixer::mixer;

fn tone() -> (Arc<Buf>, Vec<f32>) {
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
    let buf = Buf::completed_bytes(frame.repeat(160));
    let samples = (0..88_200)
        .flat_map(|i| {
            let t = i as f32 * std::f32::consts::TAU / 44100.0;
            [
                (t * 1000.0).sin() * 0.32 + (t * 173.0).cos() * 0.12,
                (t * 713.0).sin() * 0.28 - 0.09,
            ]
        })
        .collect();
    (buf, samples)
}

#[test]
fn first_stereo_frames_reach_both_output_channels() {
    let (buf, samples) = tone();
    for rate in [48000, 44100, 96000] {
        let (input, mut mixer) = mixer::<f32>(2, rate);
        let output = PlaybackOutput::Mixer(input);
        let mut decoder = Decoder::new(buf.reader()).unwrap();
        decoder.replace_intro(samples.clone());
        let sink = output.connect(&decoder).unwrap();
        sink.append(Eq::new(decoder, Default::default(), Control::default()));
        let played: Vec<_> = mixer.by_ref().take(4096).collect();
        let start = played
            .as_chunks::<2>()
            .0
            .iter()
            .position(|s| s[0].abs() + s[1].abs() > 0.05)
            .unwrap();
        let split = played[start * 2..][..400]
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|s| (s[0] - s[1]).abs() > 0.03)
            .count();
        println!("output {rate}, first nonzero frame {start}, stereo {split}/200");
        assert!(split > 150);
    }
}

#[test]
fn studio_replacing_a_track_with_itself_keeps_the_waveform() {
    let (buf, samples) = tone();
    for rate in [48000, 44100, 96000] {
        for gap in [0, 61, 243, 997] {
            let (input, mut mixer) = mixer::<f32>(2, rate);
            let output = PlaybackOutput::Mixer(input);
            let a = Control::default();
            let b = Control::default();
            let mut first = Decoder::new(buf.reader()).unwrap();
            first.replace_intro(samples.clone());
            let sink = output.connect(&first).unwrap();
            sink.append(Eq::new(first, Default::default(), a.clone()));
            let frames = rate as usize / 3 + 33;
            for _ in 0..frames * 2 {
                mixer.next().unwrap();
            }
            let at = sink.get_pos().as_secs_f32();
            let mut next = Decoder::new(buf.reader()).unwrap();
            next.replace_intro(samples.clone());
            assert!(next.skip_intro(
                at,
                crate::crossfade::Alignment {
                    previous: a.clone(),
                    next: b.clone(),
                    cue: 0.0,
                    tempo: None,
                    start: 0.0,
                    outgoing: None,
                }
            ));
            b.start(
                10,
                0,
                Mix {
                    dense: true,
                    ..Mix::default()
                },
            );
            let mut source = Eq::new(next, Default::default(), b.clone());
            source.handoff(a);
            for _ in 0..gap * 2 {
                mixer.next().unwrap();
            }
            let join = output.connect(&source).unwrap();
            join.append(source);
            let played: Vec<_> = mixer.by_ref().take(4000).collect();
            let start = (frames + gap) as f64;
            let mut worst = 0.0_f32;
            for (i, pair) in played.as_chunks::<2>().0.iter().enumerate() {
                let t = (start + i as f64) * 44100.0 / rate as f64 - 2.0;
                let k = t.floor() as usize * 2;
                for ch in 0..2 {
                    let expected = samples[k + ch]
                        + (samples[k + 2 + ch] - samples[k + ch]) * t.fract() as f32;
                    worst = worst.max((pair[ch] - expected).abs());
                }
            }
            println!("output {rate}, delayed {gap}, peak error {worst}");
            assert!(worst < 0.05);
            let aligned = (at + b.correction()) as f64;
            assert!((aligned - start / rate as f64).abs() < 1.1 / 44100.0);
        }
    }
}

#[test]
#[ignore = "requires local audio fixtures"]
fn studio_cues_match_continuous_decoding() {
    let dir = std::path::PathBuf::from(std::env::var_os("MUSIC_FIXTURES").unwrap());
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "audio"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    let mut failed = 0;
    for path in files {
        let buf = Buf::completed_bytes(std::fs::read(&path).unwrap());
        let mut dry = Decoder::new(buf.reader()).unwrap();
        let hz = dry.sample_rate() as usize;
        let channels = dry.channels() as usize;
        let seconds = dry.total_duration().unwrap().as_secs() as usize;
        assert!(seconds > 20);
        let mut start = 0;
        let mut peak = 0.0_f32;
        let mut points = vec![
            1,
            2,
            5,
            11,
            seconds / 2,
            seconds - 9,
            seconds - 8,
            seconds - 7,
            seconds - 6,
            seconds - 5,
            seconds - 4,
        ];
        points.sort_unstable();
        points.dedup();
        for at in points {
            let frame = at * hz * channels;
            assert_eq!(dry.by_ref().take(frame - start).count(), frame - start);
            let mut cue = Decoder::new(buf.reader()).unwrap();
            cue.try_seek(Duration::from_secs(at as u64)).unwrap();
            let width = (hz / 20) * channels;
            for _ in 0..width {
                let error = (dry.next().unwrap() - cue.next().unwrap()).abs();
                assert!(error.is_finite());
                peak = peak.max(error);
            }
            start = frame + width;
        }
        println!(
            "cue {:?} worst sample error {peak:.7}",
            path.file_name().unwrap()
        );
        failed += usize::from(peak > 0.00001);
    }
    assert_eq!(failed, 0);
}
