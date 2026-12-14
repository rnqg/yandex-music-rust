use super::*;
use std::io::{Read, Write};
use std::path::PathBuf;

#[test]
#[ignore = "prepare local catalog fixtures in an explicit temporary directory"]
fn mix_catalog_fixtures() {
    let dir = PathBuf::from(std::env::var_os("MUSIC_FIXTURES").unwrap());
    assert!(dir
        .canonicalize()
        .unwrap()
        .starts_with(std::env::temp_dir().canonicalize().unwrap()));
    let mut cfg = crate::config::Config::load_settings();
    cfg.resolve_login();
    let api = Api::new(cfg.token.as_deref().unwrap_or_default());
    for (i, line) in std::fs::read_to_string(dir.join("tracks.tsv"))
        .unwrap()
        .lines()
        .enumerate()
    {
        let path = dir.join(format!("{i}.audio"));
        if path.exists() {
            continue;
        }
        let (artist, title) = line.split_once('\t').unwrap();
        let norm = |s: &str| s.to_lowercase().replace('ё', "е");
        let matches = |t: &crate::api::Track| {
            norm(&t.title) == norm(title)
                && t.artist_list.iter().any(|a| norm(&a.name) == norm(artist))
        };
        let Some(t) = [format!("{artist} {title}"), format!("{title} {artist}"), title.to_owned()]
            .into_iter()
            .find_map(|query| api.search(&query, "track").ok()?.tracks.into_iter().find(matches))
        else {
            println!("missing {i}");
            continue;
        };
        let Ok((buf, decoder)) = load_track(&api, &t, true, Duration::from_secs(2)) else {
            println!("unavailable {i}");
            continue;
        };
        let deadline = Instant::now() + Duration::from_secs(50);
        while !buf.complete() && !buf.failed() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        if !buf.complete() || buf.failed() {
            continue;
        }
        let duration = decoder
            .total_duration()
            .map_or(t.duration_ms as f32 / 1000.0, |t| t.as_secs_f32());
        if !(60.0..=700.0).contains(&duration) {
            continue;
        }
        let mut bytes = Vec::new();
        buf.reader().read_to_end(&mut bytes).unwrap();
        std::fs::write(dir.join(format!("{i}.seconds")), duration.to_string()).unwrap();
        std::fs::write(path, bytes).unwrap();
        println!("fixture {i} {} {} {} {duration}", t.id, t.artists, t.title);
    }
}

#[test]
#[ignore = "compare identical local fixtures using MUSIC_PAIRS"]
fn mix_pair_benchmark() {
    let dir = PathBuf::from(std::env::var_os("MUSIC_FIXTURES").unwrap());
    let out = PathBuf::from(std::env::var_os("MUSIC_RESULTS").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let pairs = std::fs::read_to_string(std::env::var_os("MUSIC_PAIRS").unwrap()).unwrap();
    enable_studio();
    let seconds = std::env::var("MUSIC_MIX_SECONDS").map_or(12,|value|value.parse::<u8>().unwrap());
    assert!((1..=24).contains(&seconds));
    let mut failures = 0;
    let load = |id| load_mix_fixture(&dir, id);
    for line in pairs.lines() {
        let (x, y) = line.split_once('\t').unwrap();
        let (a, duration) = load(x);
        let (b, next) = load(y);
        let started = Instant::now();
        let prep = crate::crossfade::advanced::prepare(&a, &b, duration, next, 0.0, seconds, || true);
        let Ok(mut mix) = prep else {
            failures += 1;
            println!("FAIL {x} {y} {}", prep.err().unwrap());
            continue;
        };
        assert!(crate::crossfade::models::hybrid_ready(),"{}",crate::crossfade::models::status());
        let elapsed = started.elapsed().as_secs_f32();
        if let Some(inputs) = mix.audition.take() {
            assert!(out.canonicalize().unwrap().starts_with(std::env::temp_dir().canonicalize().unwrap()));
            for (name, samples) in ["left", "right", "mix"].into_iter().zip(inputs) {
                let mut file = std::io::BufWriter::new(
                    std::fs::File::create_new(out.join(format!("{x}-{y}.{name}"))).unwrap(),
                );
                for value in samples {
                    file.write_all(&value.to_le_bytes()).unwrap();
                }
                file.flush().unwrap();
            }
        }
        let p = mix.plan;
        let rate = mix.intro.sample_rate();
        let channels = usize::from(mix.intro.channels());
        let length = p.end - p.start;
        let count = (length * rate as f32).round() as usize * channels;
        let tail = if std::env::var_os("MUSIC_MIX_TAIL").is_some() { 14 } else { 2 };
        let audio: Vec<_> = mix
            .intro
            .by_ref()
            .take(count + rate as usize * channels * tail)
            .collect();
        assert_eq!(audio.len(), count + rate as usize * channels * tail);
        if tail > 2 {
            let mut reference = Decoder::new(b.reader()).unwrap();
            if p.cue > 0.0 {
                reference.try_seek(Duration::from_secs_f32(p.cue)).unwrap();
            }
            if let Some(tempo) = p.tempo {
                reference = reference.match_tempo(tempo).unwrap();
            }
            let check = audio.len() - rate as usize * channels / 2;
            assert_eq!(reference.by_ref().take(check).count(), check);
            assert!(audio[check..].iter().all(|&s| Some(s) == reference.next()), "dry return {x} {y}");
            let guard = rate as usize * channels;
            assert!(mix.intro.by_ref().take(guard).eq(reference.by_ref().take(guard)), "continuity {x} {y}");
        }
        let peak = audio.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
        assert!(audio.iter().all(|x| x.is_finite()));
        let mut file = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(out.join(format!("{x}-{y}.pcm")))
                .unwrap(),
        );
        for v in audio {
            file.write_all(&v.to_le_bytes()).unwrap();
        }
        file.flush().unwrap();
        let skip = duration
            - p.start
            - p.outgoing_tempo
                .map_or(length, |curve| curve.media_time(length));
        let ratio = p.tempo.map_or(1.0, |t| t.ratio);
        println!(
            "PAIR {x} {y} {rate} {channels} {length} {} {skip} {ratio} {peak} {elapsed} {:?} {} {}",
            p.cue, mix.style, p.key_clash, p.tempo_mismatch
        );
    }
    assert_eq!(failures, 0);
}

fn load_mix_fixture(dir: &std::path::Path, id: &str) -> (Arc<Buf>, f32) {
    let id: usize = id.parse().unwrap();
    let bytes = std::fs::read(dir.join(format!("{id}.audio"))).unwrap();
    let duration = std::fs::read_to_string(dir.join(format!("{id}.seconds")))
        .unwrap().parse::<f32>().unwrap();
    (Buf::completed_bytes(bytes), duration)
}

#[test]
#[ignore = "exercise Studio on local fixture pairs with a paused or advancing playback clock"]
fn studio_playback_clock() {
    let dir = PathBuf::from(std::env::var_os("MUSIC_FIXTURES").unwrap());
    let pairs = std::fs::read_to_string(std::env::var_os("MUSIC_PAIRS").unwrap()).unwrap();
    let advance = std::env::var_os("MUSIC_ADVANCE_CLOCK").is_some();
    enable_studio();
    let mut failures = Vec::new();
    assert!(!pairs.trim().is_empty());
    for line in pairs.lines() {
        let (x, y) = line.split_once('\t').unwrap();
        let (a, duration) = load_mix_fixture(&dir, x);
        let (b, next_duration) = load_mix_fixture(&dir, y);
        let position = duration - if advance { 90.0 } else { 20.0 };
        assert!(position > 0.0);
        let mut engine = Engine::new(mpsc::channel().0, Default::default(), Default::default(), Arc::new(|| {}), Default::default());
        super::tests::attach_mixer(&mut engine);
        engine.volume = 0.0;
        engine.paused = false;
        engine.source = Source::List { kind: ListKind::Tracks, id: String::new(), title: String::new() };
        let track = |id, time: f32| crate::api::parse_track(&serde_json::json!({
            "id": id, "title": "Test", "durationMs": (time * 1000.0) as u64
        })).unwrap();
        engine.current = Some(track(1, duration));
        engine.queue.push_back(track(2, next_duration));
        engine.start_current();
        engine.play_loaded((a.clone(), Decoder::new(a.reader()).unwrap()));
        engine.prefetch = Some(("2".into(), (b.clone(), Decoder::new(b.reader()).unwrap())));
        engine.cmd(Cmd::Crossfade(12));
        engine.cmd(Cmd::Seek(position));
        engine.tick();
        if !advance { engine.cmd(Cmd::PlayPause); }
        let started = Instant::now();
        let mut first = None;
        let mut reserve = None;
        loop {
            engine.tick();
            let time = started.elapsed().as_secs_f32();
            assert!(time < 300.0);
            let Some(probe) = &engine.mix_probe else { break };
            if let Some(mix) = &probe.prepared {
                if mix.style.is_some() { first.get_or_insert(time); }
                else { reserve.get_or_insert(time); }
            }
            if probe.pending.is_none() { break; }
            thread::sleep(Duration::from_millis(20));
        }
        let mix = engine.mix_probe.as_ref().and_then(|p| p.prepared.as_ref());
        println!("playback {x} {y} elapsed {:.2} reserve {reserve:?} studio {first:?} selected {:?}",
            started.elapsed().as_secs_f32(), mix.map(|m| (m.style, m.plan.start-position, m.plan.cue)));
        if let Some(mix) = mix.filter(|m| m.style.is_some()) {
            let plan = mix.plan;
            assert!(plan.start >= position);
            if let Some(dir) = std::env::var_os("MUSIC_RESULTS") {
                let dir = PathBuf::from(dir).canonicalize().unwrap();
                assert!(dir.starts_with(std::env::temp_dir().canonicalize().unwrap()));
                let mut preview = Decoder::new(b.reader()).unwrap();
                preview.preview_intro(mix.intro.as_ref().unwrap());
                let rate = preview.sample_rate();
                let channels = preview.channels();
                let frames = ((plan.end - plan.start + 2.0) * rate as f32).round() as usize;
                let path = dir.join(format!("{x}-{y}.{rate}.{channels}.pcm"));
                let mut file = std::io::BufWriter::new(std::fs::File::create_new(path).unwrap());
                for _ in 0..frames * usize::from(channels) {
                    let sample = preview.next().unwrap();
                    assert!(sample.is_finite());
                    file.write_all(&sample.to_le_bytes()).unwrap();
                }
                file.flush().unwrap();
            }
            if !advance {
                assert!(engine.paused && (engine.pos() - position).abs() < 0.1);
                engine.cmd(Cmd::Seek(plan.start - 0.4));
                assert!(engine.mix_probe.as_ref().is_some_and(|p| p.prepared.is_some()));
                engine.cmd(Cmd::PlayPause);
            } else if engine.pos() < plan.start - 0.6 {
                engine.cmd(Cmd::Seek(plan.start - 0.6));
            }
            let deadline = Instant::now() + Duration::from_secs(22);
            let mut observed = false;
            while engine.current.as_ref().is_some_and(|t| t.id == "1") {
                assert!(Instant::now() < deadline, "Studio handoff timeout");
                engine.tick();
                if let Some(active) = &engine.overlap {
                    assert!(active.rendered && (active.cue - plan.cue).abs() < 0.10);
                    observed = true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(observed && engine.current.as_ref().is_some_and(|t| t.id == "2"));
            let span = plan.end - plan.start;
            let expected = plan.cue + plan.tempo.map_or(span, |tempo| tempo.media_time(span));
            println!("handoff {x} {y} expected {expected:.3} actual {:.3}", engine.pos());
            assert!((engine.pos() - expected).abs() < 0.15);
        } else if !engine.overlap.as_ref().is_some_and(|o| o.rendered) {
            failures.push(line);
        }
        assert!(crate::crossfade::models::hybrid_ready(), "{}", crate::crossfade::models::status());
    }
    assert!(failures.is_empty(), "Studio missed {failures:?}");
}

fn enable_studio() {
    crate::crossfade::models::set_enabled(true);
    let deadline = Instant::now() + Duration::from_secs(300);
    while !crate::crossfade::models::ready() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        crate::crossfade::models::ready(),
        "{}",
        crate::crossfade::models::status()
    );
}
