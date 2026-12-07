use super::{models, spectral};
use crate::{audio_decoder::Decoder, stream::Buf};
use rodio::Source;
use std::{collections::VecDeque, sync::{Arc, Mutex, OnceLock, Weak}};

#[derive(Clone, Default)]
pub(super) struct Window {
    pub at: f32,
    pub energy: f32,
    pub change: f32,
    pub tags: models::Tags,
}

pub(super) struct Map {
    pub windows: Vec<Window>,
}

type Cache = VecDeque<(Weak<Buf>, Arc<Map>)>;

pub(super) fn read(buffer: &Arc<Buf>, duration: f32, active: &impl Fn() -> bool) -> Result<Arc<Map>, String> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    {
        let mut cache = cache.lock().unwrap();
        if let Some(i) = cache.iter().position(|(key, _)| key.ptr_eq(&Arc::downgrade(buffer))) {
            let item = cache.remove(i).unwrap();
            let result = item.1.clone();
            cache.push_back(item);
            return Ok(result);
        }
    }
    if !(10.0..=720.0).contains(&duration) { return Err("Трек вне диапазона длительности расширенного режима".into()); }
    let mut decoder = Decoder::new(buffer.reader()).map_err(|error| error.to_string())?;
    let channels = usize::from(decoder.channels());
    let rate = decoder.sample_rate();
    if !(1..=2).contains(&channels) { return Err("Не поддерживается многоканальный трек".into()); }
    let step = (rate as f32 * 2.4).round() as usize * channels;
    let chunk = rate as usize * 3 * channels;
    let mut samples: Vec<_> = decoder.by_ref().take(chunk).collect();
    let mut at = 0.0;
    let mut windows = Vec::new();
    loop {
        if !models::ready() || !active() { return Err("Расширенный автомикс выключен".into()); }
        if samples.len() < channels * rate as usize / 2 { break; }
        let mut energies = [0.0; 2];
        for frame in samples.chunks_exact(channels) {
            for (ch, sample) in frame.iter().enumerate() { energies[ch] += sample * sample; }
        }
        let ch = usize::from(channels == 2 && energies[1] > energies[0]);
        let mono: Vec<_> = samples.chunks_exact(channels).map(|p| p[ch]).collect();
        let mono = spectral::resample(&mono, 1, rate, 16_000);
        let tags = models::events(&mono)?;
        let valid = ((mono.len() as f32 / 16_000.0 / 0.48).ceil() as usize).min(5);
        for (i, tags) in tags.into_iter().take(valid).enumerate() {
            let first = (i * 7680).min(mono.len());
            let last = (first + 15360).min(mono.len());
            if last == first { continue; }
            let energy = (mono[first..last].iter().map(|x| x*x).sum::<f32>() / (last-first) as f32).sqrt();
            windows.push(Window { at: at + i as f32 * 0.48, energy, change: 0.0, tags });
        }
        if samples.len() < chunk { break; }
        samples.drain(..step);
        samples.extend(decoder.by_ref().take(step));
        at += 2.4;
        if at > duration + 1.0 { break; }
    }
    for i in 1..windows.len().saturating_sub(1) {
        let before = &windows[i-1];
        let after = &windows[i+1];
        windows[i].change = ((after.energy - before.energy).abs() / before.energy.max(0.03)
            + (after.tags.voice - before.tags.voice).abs()
            + 0.5 * (after.tags.drums - before.tags.drums).abs()).min(3.0);
    }
    if windows.is_empty() { return Err("Не удалось построить карту трека".into()); }
    let result = Arc::new(Map { windows });
    let mut cache = cache.lock().unwrap();
    cache.retain(|(key, _)| key.strong_count() > 0);
    cache.push_back((Arc::downgrade(buffer), result.clone()));
    while cache.len() > 4 { cache.pop_front(); }
    Ok(result)
}

impl Map {
    pub fn window(&self, at: f32) -> &Window {
        let i = self.windows.partition_point(|w| w.at < at);
        &self.windows[i.min(self.windows.len()-1)]
    }

    pub fn candidates(&self, from: f32, until: f32) -> Vec<f32> {
        let peak = self.windows.iter().map(|w| w.energy).fold(0.0_f32, f32::max);
        let mut ranked: Vec<_> = self.windows.iter().filter(|w| w.at >= from && w.at <= until && w.energy > (peak * 0.15).max(0.008))
            .map(|w| (w.at, w.change + 0.25 * w.tags.drums - 0.2 * w.tags.voice)).collect();
        ranked.sort_by(|a,b| b.1.total_cmp(&a.1));
        let mut result = Vec::new();
        for (at, _) in ranked {
            if result.iter().all(|other: &f32| (at-other).abs() >= 3.8) { result.push(at); }
            if result.len() >= 12 { break; }
        }
        result
    }
}

pub(super) fn similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x,y)| x*y).sum();
    let norm = (a.iter().map(|x| x*x).sum::<f32>() * b.iter().map(|x| x*x).sum::<f32>()).sqrt();
    if norm > 1e-8 { dot / norm } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_candidates_keep_late_entries_and_early_exits_but_avoid_silence() {
        let map = Map { windows: (0..400).map(|i| Window {
            at: i as f32 * 0.48, energy: if i > 380 { 0.00001 } else { 0.15 },
            change: if i % 32 == 0 { 2.0 } else { 0.0 }, ..Default::default()
        }).collect() };
        let exits = map.candidates(130.0, 189.0);
        assert!(exits.iter().any(|at| *at < 160.0));
        assert!(exits.iter().all(|at| *at < 183.0));
        assert!(map.candidates(0.0, 70.0).iter().any(|at| *at > 30.0));
        assert_eq!(map.window(1000.0).at, map.windows.last().unwrap().at);
        assert!((similarity(&[0.0,1.0], &[0.0,2.0])-1.0).abs() < 1e-6);
    }
}
