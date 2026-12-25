use super::{analysis::{self, Edge, EDGE_SECONDS}, song_map::{self, Map}, spectral, bridge::{self, Bridge}, Plan};
use crate::{audio_decoder::Decoder, stream::Buf};
use rodio::Source;
use std::{collections::HashMap, sync::Arc, time::Duration};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Style { BassSwap, FilterReverb, BeatFade, VocalA, VocalB, BreakCut }

impl Style {
    pub fn title(self) -> &'static str {
        match self {
            Self::BassSwap => "Обмен басом",
            Self::FilterReverb => "Фильтр и реверберация",
            Self::BeatFade => "Уход в такт",
            Self::BreakCut => "Смена на сильной доле",
            Self::VocalA => "Голос текущего трека на бите следующего",
            Self::VocalB => "Голос следующего трека на текущем бите",
        }
    }
}

pub(crate) struct Prepared {
    pub plan: Plan,
    pub intro: Decoder,
    pub style: Style,
    #[cfg(test)]
    pub audition: Option<[Vec<f32>; 3]>,
}

struct Candidate {
    end: f32,
    cue: f32,
    style: Style,
    score: f32,
}

fn quiet_exits(map: &Map, earliest: f32, duration: f32) -> Vec<f32> {
    let peak = map.windows.iter().map(|w| w.energy).fold(0.0_f32, f32::max);
    let loud = (peak * 0.15).max(0.008);
    let last = map.windows.iter().rev().find(|w| w.energy > loud).map_or(earliest, |w| w.at.max(earliest));
    if duration - last < 10.0 {
        return Vec::new();
    }
    let floor = (peak * 0.024).clamp(0.008, 0.016);
    let mut exits = Vec::new();
    for span in map.windows.windows(9).rev() {
        let w = &span[8];
        if w.at < last + 5.0 {
            break;
        }
        if w.at > duration - 0.8 || span.iter().filter(|x| x.energy > floor).count() < 7 {
            continue;
        }
        if exits.last().is_none_or(|&t: &f32| t - w.at >= 4.0) {
            exits.push(w.at);
        }
        if exits.len() == 5 {
            break;
        }
    }
    exits
}

fn choose(a: &Map, b: &Map, duration: f32, next_duration: f32, position: f32, seconds: u8) -> Vec<Candidate> {
    let earliest = (duration * 0.65).max(duration-90.0).max(position + f32::from(seconds) + 1.0);
    let mut exits = a.candidates(earliest, duration-0.8);
    let coda = super::articulation::Coda::read(a);
    let release = coda.exit(duration).filter(|&t| t > earliest && t < duration - 0.8);
    if let Some(at) = release {
        exits.push(at);
    }
    exits.extend(a.candidates(earliest.max(duration-24.0), duration-0.8));
    exits.extend(quiet_exits(a, earliest, duration));
    exits.sort_by(f32::total_cmp);
    exits.dedup();
    if exits.is_empty() && duration-position > f32::from(seconds)+1.0 { exits.push(duration-0.5); }
    let mut entries=vec![0.0];
    let quiet=b.windows.iter().take_while(|w| w.at<8.0 && w.energy<0.00001
        && w.tags.voice<0.06 && w.tags.drums<0.025).last().map_or(0.0,|w|w.at);
    if quiet>0.4 { entries.push(quiet); }
    let first=b.windows.iter().find(|w| w.energy>0.01 || w.tags.voice>0.18).map_or(0.0,|w|w.at);
    if earliest<duration-0.25 { exits.push(duration-0.25); }
    let last_content=a.windows.iter().rev().find(|w|w.energy>0.012 || (w.tags.voice>0.18 && w.energy>0.003)).map_or(duration,|w|w.at);
    let mut candidates = Vec::new();
    for end in exits {
        let span = f32::from(seconds);
        let lost=(last_content-end-span).max(0.0);
        let outgoing = a.passage(end-span, |t| span*t);
        let left = a.window(end-span*0.5);
        for &cue in &entries {
            if cue+f32::from(seconds)*1.3 > next_duration { continue; }
            let right = b.window((cue+f32::from(seconds)*0.5).max(first.min(cue+span)));
            let level = if release == Some(end) { 0.004 } else { 0.008 };
            if left.energy < level || right.energy < 0.001 { continue; }
            let tempo_section = a.window(end);
            let compatibility = song_map::similarity(&left.tags.genre, &right.tags.genre)
                + 0.4 * song_map::similarity(&left.tags.moods, &right.tags.moods);
            use song_map::Section;
            let continuity = match (left.section,right.section) {
                (Section::Refrain,Section::Refrain|Section::Verse) => -0.45,
                (Section::Breakdown|Section::Outro,Section::Breakdown|Section::Intro) => -0.36,
                (Section::Instrumental|Section::Outro,Section::Verse|Section::Drop) => 0.20,
                (Section::Breakdown|Section::Bridge,Section::Drop) => 0.32,
                (_,Section::Intro) => 0.10,
                _ => 0.0,
            };
            let timbre = song_map::similarity(&left.tags.embedding,&right.tags.embedding);
            let energy = (left.energy / right.energy).ln().abs();
            let fit = outgoing.compare(&b.passage(cue, |t| span*t));
            let score = -coda.lost(end, 2.0) - 0.024*lost*lost + compatibility * 0.55 + 0.22 * tempo_section.change + 0.18 * b.window(cue).change
                + 0.65 * fit + continuity + 0.30 * timbre
                - 0.12 * energy
                - 0.030 * (duration-end-14.0).max(0.0) - 0.65 * (duration-end)/duration - 1.3 * cue/next_duration - 0.026 * (cue - 12.0).max(0.0);
            let style = if left.tags.voice > 0.25 && right.tags.drums > 0.005 && right.tags.voice < left.tags.voice * 0.85 {
                Style::VocalA
            } else if right.tags.voice > 0.25 && left.tags.drums > 0.005 && left.tags.voice < right.tags.voice * 0.85 {
                Style::VocalB
            } else if compatibility < 0.45 || energy > 0.65 {
                Style::FilterReverb
            } else if left.tags.drums.max(right.tags.drums) < 0.005 {
                Style::BeatFade
            } else { Style::BassSwap };
            candidates.push(Candidate { end, cue, style, score });
        }
    }
    candidates.sort_by(|a,b| b.score.total_cmp(&a.score));
    let mut per_exit = HashMap::<u32,usize>::new();
    candidates.retain(|candidate| {
        let count = per_exit.entry(candidate.end.to_bits()).or_default();
        *count += 1;
        *count <= 3
    });
    candidates.truncate(30);
    candidates
}

fn available_phrases(a: &Map, b: &Map, duration: f32, next: f32, position: f32, seconds: u8) -> (u8, Vec<Candidate>) {
    let choices = choose(a, b, duration, next, position, seconds);
    if !choices.is_empty() || position <= 0.0 { return (seconds, choices); }
    let Some(last) = a.windows.iter().rfind(|w| w.energy >= 0.008 || (w.tags.voice > 0.18 && w.energy > 0.003)) else {
        return (seconds, choices);
    };
    let end = (last.at + 0.48).min(duration);
    let limit = seconds.min((end - position - 1.25).floor() as u8);
    if limit < 4 || end < duration * 0.65 || (limit == seconds && end >= duration) {
        return (seconds, choices);
    }
    let mut late = choose(a, b, end, next, position, limit);
    late.retain(|c| c.end >= (duration * 0.65).max(duration - 90.0));
    (limit, late)
}

fn decoder(buffer: &Arc<Buf>, at: f32) -> Result<Decoder> {
    let mut source = Decoder::new(buffer.reader()).map_err(|error| error.to_string())?;
    if at > 0.0 { source.try_seek(Duration::from_secs_f32(at)).map_err(|error| error.to_string())?; }
    Ok(source)
}

fn track_grid(buffer:&Arc<Buf>,from:f32)->Result<Arc<super::beats::Beats>>{
    let source=decoder(buffer,from)?;
    if !(1..=2).contains(&source.channels()){return Err("Неподдерживаемое число каналов".into());}
    let rate=source.sample_rate();
    let channels=usize::from(source.channels());
    let pcm:Vec<_>=source.take(rate as usize*30*channels).collect();
    let mono:Vec<_>=pcm.chunks_exact(channels).map(|p|p.iter().sum::<f32>()/channels as f32).collect();
    let samples=spectral::resample(&mono,1,rate,22050);
    super::beats::Beats::analyse(&samples).map(Arc::new)
}

fn phrase_budget(plan:Plan, seconds:u8, drop:Option<f32>) -> Option<u8> {
    let bar=plan.beat?*plan.meter as f32;
    let intro_bar=plan.incoming_beat?*plan.meter as f32;
    if !(0.9..=4.0).contains(&bar) || !(0.9..=4.0).contains(&intro_bar) {return None;}
    let extent=f32::from(seconds);
    let primary=drop.filter(|t|*t<extent*0.36 && *t>intro_bar*0.55);
    let duration=[4.0,8.0].into_iter().map(|n|n*bar)
        .filter(|&n|n>=6.0 && n<=extent*0.81 && n>plan.lead_in+bar)
        .min_by(|a,b|{
            let target=primary.map_or(extent*0.70, |d|d+3.0*bar);
            (a-target).abs().total_cmp(&(b-target).abs())
        })?;
    Some((duration+0.28*bar).ceil().min(extent) as u8)
}

fn final_phrase(out: &Map, incoming: &Map, duration: f32, next: f32, seconds: u8, pickup: Option<f32>) -> Option<Plan> {
    let opening = pickup.or_else(||incoming.windows.iter().take_while(|w|w.at<1.6)
        .find(|w|w.tags.voice > 0.12 && w.energy > 0.003).map(|w|w.at))?;
    let closing = out.windows.partition_point(|w|w.at < duration - 18.0);
    let tail = &out.windows[closing..];
    let peak = tail.iter().map(|w|w.energy).fold(0.0_f32,f32::max);
    let gate = (peak * 0.23).max(0.009);
    let last = tail.iter().rposition(|w|w.energy>=gate)?;
    let line = &tail[last.saturating_sub(8)..=last];
    if pickup.is_none() && (line.iter().filter(|w|w.tags.voice>0.10 && w.energy>=gate).count()<3
        || !line.iter().rev().take(4).any(|w|w.tags.voice>0.10))
        || tail.len()-last<6 || !tail[last+1..].iter().take(3).any(|w|w.energy>gate*0.12)
    {return None;}
    let start = tail[last].at + 0.48 - opening;
    let length = (duration-start-0.25).min(f32::from(seconds)).min(next*0.5);
    if length < 3.8 || start < duration*0.65 {return None;}
    let mut plan = Plan::basic(seconds,duration,next);
    plan.start=start;
    plan.end=start+length;
    plan.vocal_entry=Some(opening);
    plan.mix.swap=0.42;
    plan.mix.width=0.20;
    Some(plan)
}

fn reply_window(from: &[f32], to: &[f32]) -> Option<(f32, f32)> {
    let enter = to.windows(8).take(80).position(|w| w.iter().filter(|&&x| x > 0.60).count() >= 6)?;
    let (_, end) = bridge::activity::last_line(from)?;
    let tail = from.get((end * 25.0).round() as usize..)?;
    if tail.len() < 15 || tail.windows(6).any(|w| w.iter().filter(|&&x| x > 0.55).count() >= 4) {
        return None;
    }
    Some((end, enter as f32 * 0.04))
}

fn vocal_reply(first: Plan, (end, entry): (f32, f32), duration: f32, next: f32, seconds: u8) -> Option<Plan> {
    if first.vocal_entry.is_some() || first.cue > 0.05 || seconds < 6 {
        return None;
    }
    let close = first.outgoing_tempo.map_or(end, |c| c.media_time(end));
    let pickup = first.tempo.map_or(entry, |c| c.media_time(entry));
    let shift = (close - 0.48 * entry).max(close - entry + 0.21);
    if shift < 0.8 { return None; }
    let mut plan = first;
    let locked = first.beat.zip(first.incoming_beat).filter(|_| !first.tempo_mismatch);
    let offset = if let Some((beat, _)) = locked {
        let bar = beat * first.meter as f32;
        let aligned = (shift / bar).ceil() * bar;
        if aligned > close + beat && (shift / beat).ceil() * beat < aligned {
            (shift / beat).ceil() * beat
        } else {
            aligned
        }
    } else { shift };
    plan.start = first.start + offset;
    let length = (duration - plan.start - 0.25).min(next * 0.5).min(f32::from(seconds));
    if length < 4.0 || length < pickup + 1.8 || plan.start < 0.65 * duration {
        return None;
    }
    plan.end = plan.start + length;
    plan.lead_in = 0.0;
    plan.cue = 0.0;
    plan.mix.swap = 0.52;
    plan.outgoing_tempo = None;
    if locked.is_some() && plan.tempo.is_some() {
        shared_tempo(&mut plan, seconds);
    } else {
        plan.tempo = None;
    }
    let at = plan.tempo.map_or(pickup, |c| c.output_time(pickup));
    plan.vocal_entry = Some(at);
    Some(plan)
}

fn wait_for_release(mut plan: Plan, shift: f32) -> Option<Plan> {
    let entry = plan.vocal_entry?;
    if shift <= 0.5 || plan.tempo.is_some() || plan.outgoing_tempo.is_some() {
        return None;
    }
    let room = plan.end - plan.start - (entry + 1.8).max(2.6);
    let aligned = if let Some((beat, _)) = plan.beat.zip(plan.incoming_beat).filter(|_| !plan.tempo_mismatch) {
        let bar = beat * plan.meter.max(1) as f32;
        let downbeat = (shift / bar).ceil() * bar;
        if downbeat <= room && downbeat - shift <= beat {
            downbeat
        } else {
            (shift / beat).ceil() * beat
        }
    } else {
        shift
    };
    plan.start += aligned;
    (aligned <= room).then_some(plan)
}

#[derive(Default)]
struct VocalContext {
    solo: Option<f32>,
    lead: Option<(f32, Option<f32>)>,
    wait: Option<f32>,
    decay: Option<f32>,
    soft: Option<(f32, Option<f32>)>,
    reply: Option<(f32, f32)>,
    pickup: Option<f32>,
    space: Option<f32>,
    last_line: Option<(f32, f32)>,
}

fn lost_bars(plan: Plan, map: &Map) -> f32 {
    let length = plan.end - plan.start;
    let end = plan.start + plan.outgoing_tempo.map_or(length, |t| t.media_time(length));
    let bar = (plan.beat.unwrap_or(0.5) * plan.meter as f32).clamp(1.0, 4.0);
    let at = map.windows.partition_point(|w| w.at < end);
    let tail = &map.windows[at..];
    if tail.len() < 3 { return 0.0; }
    let peak = map.windows[at.saturating_sub(24)..].iter().map(|w| w.energy).fold(0.0, f32::max);
    let floor = (0.20 * peak).max(0.008);
    let mut music = 0.0;
    let mut singing = 0.0;
    for windows in tail.windows(2) {
        let dt = (windows[1].at - windows[0].at).clamp(0.0, 0.6);
        let level = windows[0].energy.min(windows[1].energy);
        let voice = windows[0].tags.voice.min(windows[1].tags.voice);
        let audible = ((level - floor) / floor).clamp(0.0, 1.0);
        music += dt * audible;
        singing += dt * audible * (voice * 4.0).clamp(0.0, 1.0);
    }
    let extra = (music / bar - 1.0).max(0.0);
    (0.22 * extra.ln_1p() + 0.27 * (singing / bar).ln_1p()).min(1.2)
}

fn solo_response(a: &Map, duration: f32, next: f32, seconds: u8, first: Plan, context: &VocalContext) -> Option<Plan> {
    let entry = context.solo?;
    if seconds < 5 || first.cue > 0.05 || first.vocal_entry.is_some() { return None; }
    let tail = &a.windows[a.windows.partition_point(|w| w.at < duration - 14.0)..];
    let peak = tail.iter().map(|w| w.energy).fold(0.0_f32, f32::max);
    if peak < 0.035 { return None; }
    let loud = tail.iter().rposition(|w| w.energy > peak * 0.50)?;
    let decay = &tail[loud + 1..];
    if decay.len() < 5 || decay[0].energy < peak * 0.06
        || decay.last()?.energy > peak * 0.18 || decay.iter().skip(3).any(|w| w.energy > peak * 0.35) {
        return None;
    }
    let mut at = tail[loud].at + 0.48;
    if let Some((_, finish)) = context.last_line {
        at = at.max(finish);
    }
    let start = at - entry;
    let length = (duration - start - 0.12).min(next * 0.5).min(f32::from(seconds));
    if start < first.start + 1.0 || length < (entry + 2.2).max(2.6) { return None; }
    let mut plan = Plan::basic(seconds, duration, next);
    plan.start = start;
    plan.end = start + length;
    plan.vocal_entry = Some(entry);
    Some(plan)
}

fn missed_line(plan: Plan, line: Option<(f32, f32)>) -> f32 {
    let Some((start, stop)) = line else { return 0.0 };
    let length = plan.end - plan.start;
    let end = plan.start + plan.outgoing_tempo.map_or(length, |t| t.media_time(length));
    let lost = (stop - end.max(start)).max(0.0);
    (lost / plan.beat.unwrap_or(0.5).clamp(0.35, 0.75)).ln_1p()
}

fn closing_line(a: &Map, b: &Map, duration: f32, next: f32, seconds: u8, first: Plan, room: Option<f32>) -> Option<Plan> {
    let end = first.start + first.outgoing_tempo.map_or(first.end - first.start, |t| t.media_time(first.end - first.start));
    if duration - end < 4.0 || seconds < 6 { return None; }
    let tail = &a.windows[a.windows.partition_point(|w| w.at < duration - 18.0)..];
    let peak = tail.iter().map(|w| w.energy).fold(0.0, f32::max);
    let floor = (peak * 0.18).max(0.006);
    let last = tail.iter().rposition(|w| w.energy > floor && (room.is_some() || w.tags.voice > 0.10))?;
    let finish = tail[last].at + 0.72;
    let rest = duration - finish;
    if finish < end + 0.9 || !(1.6..=9.0).contains(&rest) { return None; }
    let sung = tail[..=last].iter().rev().take(7)
        .filter(|w| w.energy > floor && w.tags.voice > 0.10).count();
    let fade = &tail[last + 1..];
    if (sung < 3 && room.is_none()) || !fade.iter().take(3).any(|w| w.energy > floor * 0.10)
        || fade.iter().skip(2).any(|w| w.energy > peak * 0.55) { return None; }
    instrumental_entry(b, duration, next, seconds, first, room, finish)
}

fn acoustic_release(a: &Map, duration: f32, next: f32, seconds: u8, first: Plan, context: &VocalContext) -> Option<Plan> {
    let (loss, _) = context.lead?;
    if loss < 0.32 || seconds < 6 || first.cue > 0.05 || first.tempo.is_some()
        || first.outgoing_tempo.is_some() || first.incoming_beat.is_some() || context.last_line.is_some()
        || first.end - first.start < 6.0 { return None; }
    let tail = &a.windows[a.windows.partition_point(|w| w.at < duration - 18.0)..];
    let peak = tail.iter().map(|w| w.energy).fold(0.0, f32::max);
    if !(0.009..=0.105).contains(&peak) { return None; }
    let floor = (peak * 0.17).max(0.006);
    let last = tail.iter().rposition(|w| w.energy >= floor)?;
    let start = tail[last].at;
    let end = (duration - 0.25).min(start + f32::from(seconds)).min(start + next * 0.5);
    if end - start < 4.5 || start < first.start + 1.8 || start < duration * 0.65
        || tail[..=last].iter().rev().take(6).filter(|w| w.energy >= floor).count() < 3
        || tail[last+1..].iter().take(4).all(|w| w.energy < floor * 0.18)
        || tail.iter().rev().take_while(|w| w.at >= start-3.0).any(|w| w.energy >= floor && w.tags.voice > 0.24) {
        return None;
    }
    let mut plan = Plan::basic(seconds, duration, next);
    plan.start = start;
    plan.end = end;
    Some(plan)
}

fn masked_entry(b: &Map, duration: f32, next: f32, seconds: u8, first: Plan, context: &VocalContext) -> Option<Plan> {
    let (loss, _) = context.lead?;
    let (start, finish) = context.last_line?;
    let length = first.end - first.start;
    if loss <= 0.35 || seconds < 6 || first.cue > 0.05 || first.tempo.is_some() || first.outgoing_tempo.is_some()
        || finish < first.start + length * 0.65 || finish - start < 0.8 || duration - first.end >= 4.0
        || !(0.3..=6.0).contains(&(duration - finish)) {
        return None;
    }
    instrumental_entry(b, duration, next, seconds, first, context.space, finish)
}

fn instrumental_entry(b: &Map, duration: f32, next: f32, seconds: u8, first: Plan, room: Option<f32>, finish: f32) -> Option<Plan> {
    let space = b.windows.iter().take_while(|w| w.at < 5.0 && (w.tags.voice < 0.12 || w.energy < 0.003))
        .last().map_or(0.0, |w| w.at);
    let space = room.map_or(space, |available| available.min(space));
    if space < 1.4 || !b.windows.iter().take_while(|w| w.at <= space).any(|w| w.energy > 0.006) {
        return None;
    }
    let bar = first.beat.map_or(2.0, |t| t * first.meter as f32).clamp(1.3, 3.2);
    let lead = (space - 0.32).min(bar * 1.5).min(f32::from(seconds) * 0.48);
    let start = finish - lead;
    let length = f32::from(seconds).min(duration - start - 0.25).min(next * 0.5);
    if length < 3.8 || start < duration * 0.65 || start <= first.start + 1.5 { return None; }
    let mut plan = Plan::basic(seconds, duration, next);
    plan.start = start;
    plan.end = start + length;
    plan.mix.swap = (lead / length).clamp(0.35, 0.65);
    Some(plan)
}

fn shared_tempo(plan: &mut Plan, seconds: u8) {
    if let Some(tempo) = plan.tempo {
        let native_length = plan.end-plan.start;
        let scale = (1.0+1.0/tempo.ratio)*0.5;
        let length = (native_length/scale).min(f32::from(seconds));
        let leaving = super::tempo::Tempo { drift: Default::default(), ramp_offset: Some(0.0), ratio: 1.0, end_ratio: 1.0/tempo.ratio, hold: 0.0, release: length };
        let entering = super::tempo::Tempo { drift: Default::default(), ramp_offset: Some(0.0), ratio: tempo.ratio, end_ratio: 1.0, hold: 0.0, release: length };
        let cut = leaving.output_time(plan.lead_in+(native_length-plan.lead_in)*plan.mix.swap);
        plan.end = plan.start+length;
        plan.lead_in = entering.output_time((plan.lead_in*tempo.ratio).max(0.0));
        plan.mix.swap = ((cut-plan.lead_in)/(length-plan.lead_in).max(0.1)).clamp(0.15,0.85);
        plan.tempo = Some(entering);
        plan.outgoing_tempo = Some(leaving);
    }
}

fn next_cost(end_of_intro:f32,style:Style,seconds:f32,future:&[Candidate])->f32{
    let Some(top)=future.first() else{return 0.0};
    future.iter().map(|next|{
        let rest=next.end-seconds-end_of_intro;
        let spacing=((2.0*seconds-rest)/(seconds+1.0)).clamp(0.0,3.0);
        let same=if style==next.style && matches!(style,Style::VocalA|Style::VocalB|Style::FilterReverb){0.24}else{0.0};
        (top.score-next.score)*0.45+spacing*0.9+same
    }).fold(f32::INFINITY,f32::min)
}

pub(crate) type Following = Arc<std::sync::OnceLock<(Arc<Buf>,f32)>>;

pub(crate) struct Route<'a>{
    pub current:&'a Arc<Buf>,
    pub next:&'a Arc<Buf>,
    pub following:Option<Following>,
}

#[cfg(test)]
pub(crate) fn prepare(
    current:&Arc<Buf>,next:&Arc<Buf>,duration:f32,next_duration:f32,position:f32,seconds:u8,active:impl Fn()->bool,
)->Result<Prepared>{
    prepare_route(Route{current,next,following:None},duration,next_duration,position,seconds,active)
}

#[cfg(test)]
fn prepare_route(
    route: Route<'_>, duration: f32, next_duration: f32, position: f32,
    seconds: u8, active: impl Fn() -> bool,
) -> Result<Prepared> {
    let mut best = None;
    let clock = || Some(Playback { position, paused: position == 0.0, ready_at: 0.0 });
    render_route(route, duration, next_duration, clock, seconds, active, |mix| best = Some(mix))?;
    best.ok_or_else(|| "Нет готового перехода".into())
}

pub(crate) struct Playback {
    pub position: f32,
    pub paused: bool,
    pub ready_at: f32,
}

impl Playback {
    fn remaining(&self, start: f32) -> Option<Duration> {
        if self.paused { return None; }
        let stop = if self.ready_at > 0.0 { start.min(self.ready_at) } else { start };
        Some(Duration::from_secs_f32((stop - self.position - 0.2).max(0.0)))
    }
}

pub(crate) fn render_route(
    route:Route<'_>,
    duration: f32,
    next_duration: f32,
    clock: impl Fn() -> Option<Playback>,
    seconds: u8,
    active: impl Fn() -> bool,
    mut publish: impl FnMut(Prepared),
) -> Result<()> {
    let Route{current,next,following}=route;
    let a = song_map::read(current, duration, &active)?;
    let b = song_map::read(next, next_duration, &active)?;
    let from=(duration-30.0).max(0.0);
    let tail_grid=track_grid(current,from).map_err(|e|crate::config::log(format!("Ритм финала: {e}"))).ok();
    if !active(){return Err("Подготовка сведения отменена".into());}
    let start_grid=track_grid(next,0.0).map_err(|e|crate::config::log(format!("Ритм вступления: {e}"))).ok();
    #[cfg(test)]
    println!("grids {} {}",tail_grid.as_ref().map_or(0,|x|x.marks.len()),start_grid.as_ref().map_or(0,|x|x.marks.len()));
    let mut outgoing = HashMap::new();
    let mut incoming = HashMap::new();
    let mut plans = Vec::new();
    let coda = super::articulation::Coda::read(&a);
    let missed_notes = |plan: Plan| {
        let span = plan.end - plan.start;
        let end = plan.start + plan.outgoing_tempo.map_or(span, |t| t.media_time(span));
        coda.lost(end, plan.beat.unwrap_or(0.5) * plan.meter as f32)
    };
    let position = clock().ok_or("Подготовка сведения отменена")?.position;
    let requested = seconds;
    let (seconds, choices) = available_phrases(&a, &b, duration, next_duration, position, requested);
    for candidate in choices {
        if !super::models::ready() || !active() {
            return Err("Расширенный автомикс выключен".into());
        }
        let end = candidate.end;
        let base_cue = candidate.cue;
        let out = outgoing.entry(end.to_bits()).or_insert_with(|| {
            let first = (end - EDGE_SECONDS).max(0.0);
            let source = decoder(current, first).ok()?;
            let (rate, channels) = (source.sample_rate(), source.channels());
            let take = ((end - first) * rate as f32).round() as usize * usize::from(channels);
            let mut edge=Edge::analyze(source.take(take), rate, channels, first, true)?;
            edge.form=Some((a.clone(),0.0));
            edge.beats=tail_grid.clone().map(|b|(b,from));
            Some(edge)
        });
        let entering = incoming.entry(base_cue.to_bits()).or_insert_with(|| {
            let source = decoder(next, base_cue).ok()?;
            let (rate, channels) = (source.sample_rate(), source.channels());
            let mut edge=Edge::analyze(source, rate, channels, 0.0, true)?;
            edge.form=Some((b.clone(),base_cue));
            edge.beats=start_grid.clone().map(|b|(b,-base_cue));
            Some(edge)
        });
        let (Some(out), Some(entering)) = (out.as_ref(), entering.as_ref()) else {
            continue;
        };
        let Some(plan) = analysis::plan_advanced(out, entering, end, next_duration - base_cue, seconds) else {
            continue;
        };
        let short=phrase_budget(plan,seconds,entering.intro_hit());
        let long=phrase_budget(plan,seconds,None).filter(|v|Some(*v)!=short);
        for (plan,budget) in std::iter::once((plan,seconds)).chain(short.into_iter().chain(long).filter_map(|limit|{
            analysis::plan_advanced(out,entering,end,next_duration-base_cue,limit).map(|p|(p,limit))
        })) {
            let mut peak=0.0_f32;
            let mut exposure=0.0;
            for k in 0..16 {
                let u=(k as f32+0.5)/16.0;
                let t=(plan.end-plan.start)*u;
                let v=a.window(plan.start+t).tags.voice;
                let w=b.window(base_cue+t).tags.voice;
                let shift=u*u*(3.0-2.0*u);
                peak=peak.max(v.max(w));
                exposure+=(v*shift).max(w*(1.0-shift));
            }
            let vocal=(0.24*peak+0.76*exposure/8.0).min(1.0);
            let prior=plan.tempo.map_or(0.0,|t|super::listening::affinity(t.ratio));
            let max_change=(0.145-0.065*vocal.clamp(0.0,1.0)+0.018*prior).clamp(0.065,0.155);
            let change=plan.tempo.map_or(0.0,|t|t.ratio.ln().abs());
            let original_speed = if change > max_change.min(0.05) || (change > 0.025 && vocal > 0.25) {
                analysis::plan_native(out,entering,end,next_duration-base_cue,budget)
            } else {None};
            for mut plan in (change<=max_change).then_some(plan).into_iter().chain(original_speed) {
                let prior=plan.tempo.map_or(0.0,|t|super::listening::affinity(t.ratio));
                let rhythm = analysis::refine(out, entering, &mut plan);
                shared_tempo(&mut plan, budget);
                super::tempo::drift::refine(&mut plan,out,entering);
                let continuity = analysis::continuity(out, entering, &plan);
                plan.cue += base_cue;
                let length = plan.end - plan.start;
                if plan.start <= position || length < 0.5 {
                    continue;
                }
                let leaving = |t: f32| {
                    plan.outgoing_tempo
                        .map_or(t * length, |tempo| tempo.media_time(t * length))
                };
                let entering = |t: f32| plan.tempo.map_or(t * length, |tempo| tempo.media_time(t * length));
                let fit = a.passage(plan.start, leaving).compare(&b.passage(plan.cue, entering));
                let locked = plan.beat.is_some() && plan.incoming_beat.is_some() && !plan.tempo_mismatch;
                let phrase = if locked {
                    a.phrase_fit(plan.start + leaving(1.0), plan.beat.unwrap(), plan.meter)
                        + b.phrase_fit(plan.cue, plan.incoming_beat.unwrap(), plan.meter)
                } else {
                    0.0
                };
                let tail = duration - plan.start - leaving(1.0);
                let cut_voice = a
                    .window(plan.start + leaving(1.0) - 0.48)
                    .tags
                    .voice
                    .min(a.window(plan.start + leaving(1.0) + 0.48).tags.voice);
                let fade_end = a.window(plan.start + leaving(0.8)).energy;
                let fade_in = b.window(plan.cue + entering(0.85)).energy;
                let silence = ((0.04 - fade_end.max(fade_in)) / 0.04).clamp(0.0, 1.0);
                let gap=|t:f32| {
                    let x=a.window(plan.start+leaving(t)).energy;
                    let y=b.window(plan.cue+entering(t)).energy;
                    ((0.006+x)/(0.006+y)).ln().abs()
                };
                let mismatch=0.25*gap(0.28)+0.50*gap(0.58)+0.25*gap(0.82);
                let discarded=a.windows.iter().filter(|w|w.at>duration-tail && w.energy>0.008)
                    .map(|w|0.48*(0.05+0.23*w.tags.voice)).sum::<f32>();
                let score = -discarded-0.5*mismatch-1.6 * silence - continuity + phrase * 0.46 - 0.55 * cut_voice - 0.06 * (tail - 6.0).max(0.0)
                    + candidate.score * 0.65
                    + fit
                    + rhythm
                    + length / f32::from(budget) + 0.30 * length / f32::from(seconds)
                    + if locked { 0.55+0.17*prior } else { 0.0 }
                    - if plan.key_clash { 0.75 } else { 0.0 }
                    - plan.tempo.map_or(0.0, |tempo| tempo.ratio.ln().abs() * 1.25)
                    - 0.032 * (plan.cue - 12.0).max(0.0)
                    - 0.016 * (duration - plan.start - leaving(1.0) - 14.0).max(0.0);
                if !score.is_finite() {
                    continue;
                }
                let left = a.window(plan.start + leaving(0.5));
                let right = b.window(plan.cue + entering(0.5));
                let mut style = candidate.style;
                if plan.beat.is_some() && length >= 3.0 {
                    if left.tags.voice > 0.15 && right.tags.voice > 0.15 {
                        style = if left.tags.voice * left.energy > right.tags.voice * right.energy {
                            Style::VocalA
                        } else {
                            Style::VocalB
                        };
                    } else if matches!(style, Style::BeatFade) && plan.mix.bass {
                        style = Style::BassSwap;
                    }
                } else if matches!(style, Style::VocalA | Style::VocalB) {
                    style = Style::FilterReverb;
                }
                plans.push((score, plan, style));
            }
        }
    }
    if let Some((buf, len)) = following.and_then(|slot| slot.get().cloned())
        .filter(|(buf, _)| !plans.is_empty() && buf.complete() && clock().is_some_and(|p| p.paused || duration - p.position > 45.0))
    {
        if let Ok(c) = song_map::read(&buf, len, &active) {
            let future = choose(&b, &c, next_duration, len, 0.0, requested);
            for (score, plan, style) in &mut plans {
                let length = plan.end - plan.start;
                let end = plan.cue + plan.tempo.map_or(length, |t| t.media_time(length));
                *score -= next_cost(end, *style, f32::from(requested), &future);
            }
        }
    }
    for (score, plan, _) in &mut plans {
        *score -= missed_notes(*plan);
    }
    plans.sort_by(|x, y| y.0.total_cmp(&x.0));
    let mut selected: Option<Plan> = None;
    let mut closing = None;
    let mut check_closing = None;
    let mut loss = f32::INFINITY;
    let mut last_input = Opening::new(seconds);
    let mut tried: Vec<Plan> = Vec::new();
    let mut failure = "Нет подходящих участков для сведения".to_string();
    if let Some((_, first, _)) = plans.first().copied() {
        let shifted=|p:Plan| p.tempo.is_some_and(|t|t.ratio.ln().abs()>0.024);
        let alternate = plans.iter().position(|(_,p,_)| {
            (p.cue-first.cue).abs()>0.30 || (shifted(*p)!=shifted(first) && (p.start-first.start).abs()<2.0)
        });
        if let Some(i)=alternate {
            plans.swap(1,i);
        }
        let next=if alternate.is_some() {2} else {1};
        for slot in next..3 {
            let Some(i)=(slot..plans.len()).find(|&i|{
                let (_,p,_)=plans[i];
                plans[..slot].iter().all(|(_,q,_)| ((q.end-q.start)-(p.end-p.start)).abs()>0.22*f32::from(seconds))
            }) else {break};
            plans.swap(slot,i);
        }
    }
    if plans.len() > 2 && missed_notes(plans[0].1) > 0.20 {
        if let Some(index) = plans.iter().position(|&(_, p, _)| missed_notes(p) < 0.08) {
            plans.swap(1, index);
        }
    }
    let top = plans.first().map_or(0.0, |x| x.0);
    let mut plans=std::collections::VecDeque::from(plans);
    while let Some((score, plan, style))=plans.pop_front() {
        let playback = clock().ok_or("Подготовка сведения отменена")?;
        let at = playback.position + if playback.paused { 0.0 } else { 2.0 };
        if selected.is_some_and(|p| at >= p.start) { break; }
        if at >= plan.start { continue; }
        if tried.len() >= 4 || (tried.len() >= 3 && loss < 1.25) || (tried.len() >= 2 && loss < 0.58) {
            break;
        }
        if tried
            .iter()
            .any(|p| (p.start - plan.start).abs() < 0.45 && (p.end - plan.end).abs() < 0.55 && (p.cue - plan.cue).abs() < 0.1
                && (p.tempo.map_or(1.0,|t|t.ratio)-plan.tempo.map_or(1.0,|t|t.ratio)).abs()<0.015)
        {
            continue;
        }
        if !active() {
            return Err("Подготовка сведения отменена".into());
        }
        tried.push(plan);
        last_input.closing = check_closing.is_some();
        let in_time = || active() && clock().is_some_and(|p| p.position <= plan.start);
        let remaining = || clock().map_or(Some(Duration::ZERO), |p| p.remaining(plan.start));
        match render_pair(current, next, plan, style, (&a,&b), &mut last_input, (&in_time, &remaining)) {
            Ok((mix, mut cost, context)) => {
                let VocalContext { lead, wait, decay, reply, pickup, space, last_line, .. } = context;
                if tried.len()==1 {
                    if let Some(late) = acoustic_release(&a, duration, next_duration, seconds, plan, &context) {
                        check_closing=Some(late.start);
                        plans.push_front((top,late,Style::FilterReverb));
                    } else if let Some(late) = solo_response(&a, duration, next_duration, seconds, plan, &context) {
                        plans.push_front((top, late, Style::VocalB));
                    } else if let Some(late) = reply.and_then(|window| vocal_reply(plan, window, duration, next_duration, seconds)).filter(|p| p.start > position) {
                        #[cfg(test)]
                        println!("vocal reply {:.3} vocal entry {:?}",late.start,late.vocal_entry);
                        plans.push_front((top, late, Style::VocalB));
                    } else if let Some(late)=final_phrase(&a,&b,duration,next_duration,seconds,pickup)
                        .filter(|p|p.start>position && p.start>plan.start+2.0) {
                        let missed=a.windows.iter().filter(|w|w.at>plan.start+1.6 && w.at<late.start
                            && w.energy>0.008 && w.tags.voice>0.10).count();
                        if pickup.is_some() || missed>=3 {
                            plans.push_front((top,late,Style::VocalB));
                        }
                    } else if let Some(late) = closing_line(&a, &b, duration, next_duration, seconds, plan, space)
                        .or_else(|| masked_entry(&b, duration, next_duration, seconds, plan, &context)) {
                        #[cfg(test)]
                        println!("instrumental opening under closing line {:.3}", late.start);
                        check_closing = Some(late.start);
                        plans.push_front((top, late, Style::VocalA));
                    }
                }
                if let Some((masked, delay)) = context.soft {
                    cost += masked;
                    #[cfg(test)]
                    println!("soft accent {:.3} masked {masked:.3} delay {delay:?}",plan.start);
                    if let Some(shift) = delay.filter(|_| tried.len() < 4) {
                        let mut late = Plan::basic(seconds, duration, next_duration);
                        late.start = plan.start + shift;
                        late.end = (duration - 0.25).min(late.start + f32::from(seconds)).min(late.start + next_duration*0.5);
                        if late.end - late.start >= 4.5 {
                            plans.push_front((score,late,Style::FilterReverb));
                        }
                    }
                }
                if let Some(late) = wait.and_then(|shift| wait_for_release(plan, shift)) {
                    if late.start > position && tried.len() < 4 {
                        #[cfg(test)]
                        println!("wait for phrase {:.3} + {:.3}", plan.start, late.start - plan.start);
                        plans.push_front((score, late, Style::VocalB));
                    }
                }
                if let Some(shift) = decay.filter(|s| *s > 0.55 && plan.end - plan.start - *s >= 3.1) {
                    let mut late = Plan::basic(seconds, duration, next_duration);
                    late.start = plan.start + shift;
                    late.end = plan.end;
                    if late.start > position && tried.len() < 4 {
                        #[cfg(test)]
                        println!("vocal decay entry {:.3} + {shift:.3}", plan.start);
                        plans.push_front((score, late, Style::VocalA));
                    }
                }
                if check_closing.is_some() {
                    if let Some((loss, shift)) = lead {
                        cost += loss;
                        #[cfg(test)]
                        println!("instrumental onset {:.3} missed {loss:.3} shift {shift:?}", plan.start);
                        if check_closing == Some(plan.start) && loss > 0.35 && tried.len() < 4 {
                            if let Some(delay) = shift {
                                let mut late = plan;
                                late.start += delay;
                                plans.push_front((score, late, Style::VocalA));
                            }
                        }
                    }
                }
                if check_closing == Some(plan.start) || plan.vocal_entry.is_some() {
                    closing = last_line;
                }
                let total = cost + 0.33 * (top - score) + lost_bars(plan, &a).max(missed_notes(plan));
                #[cfg(test)]
                println!("coda exit {:?} skipped {:.3}", coda.exit(duration), missed_notes(plan));
                let ranked = total + missed_line(plan, closing);
                let previous = loss + selected.map_or(0.0, |p| missed_line(p, closing));
                #[cfg(test)]
                if closing.is_some() {
                    println!("closing phrase {closing:?} ranked {ranked:.3} prior {previous:.3}");
                }
                #[cfg(test)]
                println!("preview {:.3} {:.3} {cost:.3} {total:.3} length {:.3} beats {:?} {:?} speed {:.4} mismatch {} clash {}", plan.start, plan.cue, plan.end-plan.start,plan.beat,plan.incoming_beat,plan.tempo.map_or(1.0,|t|t.ratio),plan.tempo_mismatch,plan.key_clash);
                if ranked < previous && in_time() && super::models::ready() {
                    loss = total;
                    selected = Some(plan);
                    publish(mix);
                }
            }
            Err(error) => failure = error,
        }
    }
    if !active() || !super::models::ready() {
        return Err("Подготовка сведения отменена".into());
    }
    selected.map(|_| ()).ok_or(failure)
}

struct Opening {
    closing: bool,
    seconds: u8,
    cached: Option<(u32,usize,Vec<f32>,spectral::Stems)>,
}

impl Opening {
    fn new(seconds:u8) -> Self {
        Self{seconds,cached:None,closing:false}
    }

    fn duration(&self, rate:u32, channels:usize, count:usize, available:usize)->usize {
        let wanted = ((f32::from(self.seconds)+0.12)*rate as f32).round() as usize*channels;
        wanted.max(count).min(count+available)
    }

    fn matches(&self,rate:u32,channels:usize,pcm:&[f32])->bool{
        self.cached.as_ref().is_some_and(|(r,c,old,_)|{
            *r==rate && *c==channels && old.starts_with(pcm)
        })
    }

    fn native(&mut self,rate:u32,channels:usize,input:&[f32],tail:&[f32],active:&impl Fn()->bool,remaining:spectral::Budget<'_>)
        ->Result<&spectral::Stems>{
        if !self.matches(rate,channels,input) {
            let count=self.duration(rate,channels,input.len(),tail.len());
            let pcm=[input,&tail[..count-input.len()]].concat();
            let stems=spectral::stems(&pcm,rate,channels,active,remaining)?;
            self.cached=Some((rate,channels,pcm,stems));
        }
        Ok(&self.cached.as_ref().ok_or("Недоступны дорожки вступления")?.3)
    }
}

fn preceding_level(current: &Arc<Buf>, start: f32) -> Option<f32> {
    if start < 0.6 {
        return None;
    }
    let source = decoder(current, start - 0.6).ok()?;
    let count = (source.sample_rate() as usize * 3 / 5) * usize::from(source.channels());
    let mut samples = 0;
    let mut power = 0.0_f64;
    for sample in source.take(count) {
        power += f64::from(sample).powi(2);
        samples += 1;
    }
    (samples == count && count != 0).then(|| (power / count as f64).sqrt() as f32)
}

fn render_pair(
    current: &Arc<Buf>,
    next: &Arc<Buf>,
    mut plan: Plan,
    mut style: Style,
    maps: (&Map,&Map),
    last_input: &mut Opening,
    window: (&impl Fn() -> bool, &dyn Fn() -> Option<Duration>),
) -> Result<(Prepared, f32, VocalContext)> {
    let (active, remaining) = window;
    let mut intro = decoder(next, plan.cue)?;
    if let Some(tempo) = plan.tempo {
        intro = intro.match_tempo(tempo).ok_or("Не удалось подстроить темп")?;
    }
    let rate = intro.sample_rate();
    let channels = usize::from(intro.channels());
    if !(1..=2).contains(&channels) {
        return Err("Не поддерживается многоканальное сведение".into());
    }
    let length = plan.end - plan.start;
    let count = ((length + 0.12) * rate as f32).round() as usize * channels;
    let input: Vec<_> = intro.by_ref().take(count).collect();
    if input.len() < count {
        return Err("Недостаточно аудио для перехода".into());
    }
    let mut source = decoder(current, plan.start)?;
    if let Some(tempo) = plan.outgoing_tempo {
        source = source
            .match_tempo(tempo)
            .ok_or("Не удалось подстроить темп текущего трека")?;
    }
    let left_rate = source.sample_rate();
    let left_ch = usize::from(source.channels());
    if !(1..=2).contains(&left_ch) {
        return Err("Не поддерживается многоканальное сведение".into());
    }
    let out_count = ((length + 0.12) * left_rate as f32).ceil() as usize * left_ch;
    let left: Vec<_> = source.take(out_count).collect();
    let left = spectral::resample(&left, left_ch, left_rate, rate);
    let left: Vec<_> = (0..input.len() / channels)
        .flat_map(|i| {
            (0..channels).map({
                let left = &left;
                move |ch| {
                    if channels == 1 && left_ch == 2 {
                        (left.get(i * 2).copied().unwrap_or(0.0) + left.get(i * 2 + 1).copied().unwrap_or(0.0)) * 0.5
                    } else {
                        left.get(i * left_ch + ch.min(left_ch - 1)).copied().unwrap_or(0.0)
                    }
                }
            })
        })
        .collect();
    if plan.key_clash {
        style = Style::FilterReverb;
    }
    let after_intro: Vec<_> = intro.by_ref().take(4 * rate as usize * channels).collect();
    let mut context = VocalContext::default();
    struct Preview {
        word: Option<(f32, f32)>,
        wait: Option<f32>,
        opening: f32,
        pcm: Vec<f32>,
        style: Style,
        cost: f32,
        #[cfg(test)]
        dry: Option<Vec<f32>>,
    }
    let finalize = |mut pcm: Vec<f32>, style: Style, deck: Option<super::arrangement::Deck<'_>>, clash: bool, mut cost: f32| {
        let source = deck.map_or(left.as_slice(), |d| d.pcm);
        #[cfg(test)]
        let dry = std::env::var_os("MUSIC_AUDITION_INPUTS").is_some().then(|| pcm.clone());
        let allow_tail = !clash && matches!(style, Style::BeatFade | Style::FilterReverb | Style::BassSwap);
        let reference = super::listening::Reference::new(source, &input, rate, channels).with_tail(&input, &after_intro);
        let before = reference.loss(&pcm);
        if let Some(deck) = deck {
            cost += super::listening::space::clear_return(deck, &input, &mut pcm, rate, channels);
        }
        super::dynamics::finish(source, &input, &mut pcm, rate, channels, allow_tail);
        if let Some(deck) = deck {
            super::listening::space::preserve_rest(deck, &input, &mut pcm, rate, channels);
        }
        cost += reference.loss(&pcm) - before;
        Preview { pcm, style, cost, opening: 0.0, word: None, wait: None, #[cfg(test)] dry }
    };
    let preview = if length >= 2.0 {
        use super::arrangement::Deck;
        let closing = last_input.closing;
        let cached = plan.tempo.is_none() && last_input.matches(rate, channels, &input);
        let exit_budget = || remaining().map(|time| if cached { time } else { time / 2 });
        let x = spectral::stems(&left, rate, channels, active, Some(&exit_budget))?;
        let stretched;
        let y=if plan.tempo.is_some() {
            stretched=spectral::stems(&input,rate,channels,active,Some(remaining))?;
            &stretched
        }else{
            last_input.native(rate,channels,&input,&after_intro,active,Some(remaining))?
        };
        let harmony = |s: &[f32]| super::harmony::Harmony::from_pcm(s, rate, channels);
        let (ha, hb) = (harmony(&x.other), harmony(&y.other[..count]));
        let span = plan.beat.unwrap_or(0.5).clamp(0.4, 0.8) * 2.0;
        let count_clashes = |tones: &super::harmony::Harmony| (0..(length / span).floor() as usize)
            .filter(|i| {
                let at = *i as f32 * span;
                tones.clashes(at, at + span, &hb, at, at + span) == Some(true)
            })
            .count();
        let clashes = count_clashes(&ha);
        plan.key_clash |= clashes >= 2;
        if plan.key_clash || plan.tempo_mismatch {
            style = Style::FilterReverb;
        }
        let bridge = bridge::plan(&plan, style).ok_or("Недостаточная длина перехода")?;
        let a = Deck {
            pcm: &left,
            vocals: &x.voice,
            harmonic: &x.other,
            bass: Some(&x.bass),
        };
        let b = Deck {
            pcm: &input,
            vocals: &y.voice[..count],
            harmonic: &y.other[..count],
            bass: Some(&y.bass[..count]),
        };
        let [from,to]=[a,b].map(|d|bridge::activity::detect(d,rate,channels));

        if plan.cue<0.05 {
            if plan.outgoing_tempo.is_none() {
                if plan.tempo.is_none() && plan.vocal_entry.is_none() {
                    context.decay = bridge::handover::decay_entry(a, b, rate, channels);
                }
                let end = plan.vocal_entry.map_or(from.len(), |t| (t * 25.0).round() as usize);
                context.last_line = bridge::activity::last_line(&from[..end.min(from.len())])
                    .map(|(start, end)| (plan.start + start, plan.start + end));
            }
            context.space = bridge::activity::room(&from, &to)
                .map(|t| plan.tempo.map_or(t, |c| c.media_time(t)));
            context.pickup=bridge::activity::conflict(&from,&to)
                .map(|t|plan.tempo.map_or(t,|c|c.media_time(t)));
        }
        let mut phrases = Vec::new();
        if let Some((pa,pb)) = plan.beat.zip(plan.incoming_beat).filter(|_|bridge.locked) {
            for step in -12..=12 {
                let t = bridge.beat_at(step);
                if t < length * 0.29 || t > length * 0.71 { continue; }
                let ta = plan.start + plan.outgoing_tempo.map_or(t, |c| c.media_time(t));
                let tb = plan.cue + plan.tempo.map_or(t, |c| c.media_time(t));
                let l = maps.0.phrase_fit(ta,pa,plan.meter);
                let r = maps.1.phrase_fit(tb,pb,plan.meter);
                phrases.push((t, 0.65*(l*r).sqrt() + 0.35*l.max(r)));
            }
        }
        let prior = std::cell::OnceCell::new();
        let preceding = || *prior.get_or_init(|| {
            preceding_level(current, plan.start).unwrap_or_else(|| {
                maps.0.windows.iter().rev().find(|w| w.at + 0.96 <= plan.start).map_or(0.0, |w| w.energy)
            })
        });
        let audition = |deck: Deck<'_>, tones: &super::harmony::Harmony, engine: Bridge, clashes: usize, entry: Option<f32>| -> Result<Preview> {
            let mut curve = tones.dissonance(&hb,length,span*0.5);
            for (at,risk) in &mut curve {
                let start = ((*at - 0.22).max(0.0)*rate as f32) as usize * channels;
                let end = (((*at + 0.22)*rate as f32) as usize * channels).min(input.len());
                let salience = |d: Deck<'_>| {
                    let power = |data: &[f32]| data[start..end].iter().step_by(5)
                        .map(|x|x*x).sum::<f32>();
                    let bed = power(d.harmonic);
                    let masking = power(d.pcm)*0.07 + (end-start) as f32 * 0.000002;
                    (bed / (bed+masking).max(1.0e-9)).sqrt()
                };
                *risk *= salience(deck) * salience(b);
            }
            let (mixed, style, cost) = engine.select(deck,b,rate,channels,bridge::Audition {
                tension:&curve, meter:plan.meter, phrases:&phrases, tail:&after_intro, incoming:plan.tempo, vocal_entry:entry,
                preceding: Some(&preceding),
                ..Default::default()
            },active)?;
            let mut result = finalize(mixed, style, Some(deck), engine.clash, cost);
            let pcm = &result.pcm;
            let original = bridge::activity::tradeoff(&from, &to);
            let lines = bridge::diction::Lines::analyze(deck, b, rate, channels, engine.period, [engine.tempo, plan.tempo]);
            let competition = lines.competing_lines(deck, b, pcm, [&from, &to]);
            let mut opening = lines.opening_loss(deck, b, pcm, &to);
            if plan.cue < 0.05 {
                result.word = lines.exposed_word(deck, b, pcm, &to);
                if let Some((_, loss)) = result.word {
                    opening = opening.max(loss);
                }
            }
            let (interruption, release) = lines.interrupted_entry(deck, b, pcm, &from);
            if let Some(onset) = plan.vocal_entry.filter(|_| plan.tempo.is_none() && plan.outgoing_tempo.is_none()) {
                result.wait = release.map(|at| at - onset);
            }
            #[cfg(test)]
            if interruption > 0.0 {
                println!("interrupted entry {interruption:.3} release {release:?}");
            }
            let drift = if plan.tempo_mismatch && plan.tempo.is_none() && plan.outgoing_tempo.is_none() {
                plan.beat.zip(plan.incoming_beat).map_or(0.0, |(x,y)| bridge::groove::competing_pulses(deck,b,pcm,[x,y],rate,channels))
            } else {0.0};
            let pulse = bridge::groove::continuity(pcm, engine, rate, channels, plan.meter);
            let layered = bridge::groove::vocal_over_beat(deck, b, pcm, engine, rate, channels);
            let outgoing = bridge::groove::outgoing_phrase(deck, b, pcm, engine, rate, channels);
            let deficit = if plan.beat.is_some() && plan.incoming_beat.is_some() {
                bridge::groove::blend_deficit(deck.pcm,b.pcm,pcm,engine,rate,channels)
            } else { 0.0 };
            let handoff = bridge::groove::handoff_cost(deficit, original, competition);
            #[cfg(test)]
            println!("rendered pulse {pulse:.3} drift {drift:.3} key_conflict {clashes} opening {opening:.3} handoff {handoff:.3} deficit {deficit:.3} outgoing {outgoing:.3} vocal over beat {layered:.3} competition {original:.3} -> {competition:.3}");
            result.opening = opening;
            result.cost += competition + opening + interruption + 0.15 * clashes as f32 * span / length
                + drift + handoff - 0.65 * pulse.max(layered).max(outgoing);
            Ok(result)
        };
        let mut preferred = audition(a, &ha, bridge, clashes, plan.vocal_entry)?;
        if let Some((at, loss)) = preferred.word.filter(|&(_, loss)| {
            loss > 0.25 && plan.vocal_entry.is_none() && active()
        }) {
            let early = audition(a, &ha, bridge, clashes, Some(at))?;
            #[cfg(test)]
            println!("solo pickup {at:.3} loss {loss:.3} -> {:?} risk {:.3} -> {:.3}", early.word, preferred.cost, early.cost);
            if early.word.is_some_and(|(_, next)| next + 0.1 < loss) && early.cost < preferred.cost {
                preferred = early;
            }
        }
        let tail = (length * 0.43).max(0.5);
        let end = length * 0.86;
        if let Some(delta) = ha.resolve_tail(&hb, tail, end) {
            let step = rate as usize / 20 * channels;
            let power = |p: &[f32]| p.iter().map(|x| x * x).sum::<f32>() / p.len().max(1) as f32;
            let quiet = x
                .other
                .chunks_exact(step)
                .enumerate()
                .filter(|(i, _)| (*i as f32 * 0.05 - tail).abs() < 0.42)
                .min_by(|a, b| power(a.1).total_cmp(&power(b.1)));
            if let Some((i, block)) = quiet {
                let from = i * step;
                let to = (end * rate as f32) as usize * channels;
                let tone = power(&x.other[from..to]);
                let lead = power(&x.voice[from..to]) + power(&x.bass[from..to]);
                if active() && tone > 0.0004 && power(block) < tone * 0.10 && lead < tone * 0.06 {
                    if let Some(mut shifted) = super::tempo::shift_music(&x.other, rate, channels, delta) {
                        let mut music = left.clone();
                        for (j, v) in shifted.iter_mut().enumerate() {
                            let t = j.saturating_sub(from) / channels;
                            let gain = smooth(0.0, 0.055, t as f32 / rate as f32);
                            *v = x.other[j] + gain * (*v - x.other[j]);
                            music[j] += *v - x.other[j];
                        }
                        let after = harmony(&shifted);
                        if after.compatibility(tail, &hb, tail, end - tail, 1.0, span / 2.0)
                            > ha.compatibility(tail, &hb, tail, end - tail, 1.0, span / 2.0) + 0.12
                        {
                            let remaining = count_clashes(&after);
                            let option = bridge::Bridge { clash: remaining >= 2, ..bridge };
                            let deck = Deck {
                                pcm: &music,
                                harmonic: &shifted,
                                ..a
                            };
                            let candidate = audition(deck, &after, option, remaining, plan.vocal_entry)?;
                            if candidate.cost < preferred.cost {
                                preferred = candidate;
                            }
                        }
                    }
                }
            }
        }
        if plan.cue < 0.05 && plan.tempo.is_none() && plan.outgoing_tempo.is_none() {
            if plan.vocal_entry.is_none() {
                context.soft = bridge::handover::soft_attack(a,b,&preferred.pcm,rate,channels);
            }
            context.lead = bridge::handover::exposed_intro(a, b, &preferred.pcm, rate, channels);
            if closing {
                if let Some((loss, _)) = context.lead.filter(|x| x.0 > 0.35) {
                    let ear = super::listening::Reference::new(&left, &input, rate, channels).with_tail(&input, &after_intro);
                    let lines = bridge::diction::Lines::analyze(a, b, rate, channels, bridge.period, [None, None]);
                    let mut winner = None;
                    let mut best = loss;
                    for strength in [0.0, 0.85, 1.35, 1.85] {
                        if !active() { return Err("Подготовка сведения отменена".into()); }
                        let trial = if strength == 0.0 {
                            bridge::handover::bass_answer(a, b, &preferred.pcm, rate, channels)
                        } else {
                            bridge::handover::acoustic_pickup(a,b,&preferred.pcm,rate,channels,strength)
                        };
                        let Some(trial) = trial else { continue };
                        let voice = lines.loss(a, b, &trial) - lines.loss(a, b, &preferred.pcm);
                        let difference = ear.loss(&trial) - ear.loss(&preferred.pcm);
                        if let Some(heard) = bridge::handover::exposed_intro(a, b, &trial, rate, channels) {
                            #[cfg(test)]
                            println!("bass answer {strength:.2} lost {loss:.3} -> {:.3} change {difference:.3} words {voice:.3}", heard.0);
                            let score = heard.0 + difference + voice;
                            if heard.0 + 0.15 < loss && difference < 0.12 && voice <= 0.015 && score < best {
                                best = score;
                                winner = Some((trial, heard, difference + voice));
                            }
                        }
                    }
                    if let Some((trial, heard, change)) = winner {
                        preferred.pcm = trial;
                        preferred.cost += change;
                        context.lead = Some(heard);
                    }
                }
            }
        }
        context.wait = preferred.wait;
        if preferred.opening > 0.55 {
            context.reply = reply_window(&from, &to);
            let take = (rate as usize * channels * 2).min(b.pcm.len());
            let voice = b.vocals[..take].iter().map(|s| s*s).sum::<f32>();
            let rest = b.pcm[..take].iter().zip(b.vocals).map(|(x, v)| (x-v).powi(2)).sum::<f32>();
            if voice > 3.0 * rest && voice > take as f32 * 0.0001 {
                context.solo = to.windows(7).take(25).position(|w| w.iter().filter(|&&v| v > 0.55).count() >= 5)
                    .map(|i| plan.tempo.map_or(i as f32 * 0.04, |t| t.media_time(i as f32 * 0.04)));
            }
            #[cfg(test)]
            println!("opening voice {:.3} rest {:.3} solo {:?} last {:?} reply {:?}", voice, rest, context.solo, context.last_line, context.reply);
        }
        preferred
    } else {
        let (pcm, style) = render(
            &left,
            &input,
            None,
            None,
            Render {
                rate,
                channels,
                length,
                style,
                swap: plan.mix.swap,
                beat: plan.beat,
                bridge: None,
            },
        )?;
        let mut joined = pcm;
        joined.extend_from_slice(&after_intro);
        limit(&mut joined,rate,channels);
        bridge::rejoin(&mut joined,&after_intro,rate,channels);
        let risk = bridge::exit_risk(&joined,rate,channels,length);
        finalize(joined, style, None, plan.key_clash, 1.5 + risk)
    };
    if !active() {
        return Err("Подготовка сведения отменена".into());
    }
    let Preview { pcm: mut mixed, style, mut cost, .. } = preview;
    if let Some(before) = super::dynamics::support_opening(&mut mixed, &input, rate, channels, &mut intro) {
        let ear = super::listening::Reference::new(&left, &input, rate, channels).with_tail(&input, &after_intro);
        cost += ear.loss(&mixed[..before.len()]) - ear.loss(&before);
    }
    #[cfg(test)]
    let audition = preview.dry.map(|dry| {
        let mut right = input;
        right.extend_from_slice(&after_intro);
        [left, right, dry]
    });
    if mixed.iter().any(|x| !x.is_finite()) {
        return Err("Некорректный звук при возврате темпа".into());
    }
    intro.replace_intro(mixed);
    Ok((Prepared {
        plan,
        intro,
        style,
        #[cfg(test)]
        audition,
    }, cost, context))
}

fn smooth(a: f32, b: f32, t: f32) -> f32 {
    let x = ((t-a)/(b-a)).clamp(0.0,1.0);
    x*x*(3.0-2.0*x)
}

struct Render {
    rate: u32,
    channels: usize,
    length: f32,
    style: Style,
    swap: f32,
    beat: Option<f32>,
    bridge: Option<Bridge>,
}

fn render(a: &[f32], b: &[f32], vocals: Option<(&[f32], &[f32])>, beds: Option<(&[f32], &[f32])>, parameters: Render) -> Result<(Vec<f32>, Style)> {
    let Render { rate, channels, length, style, swap, beat, bridge } = parameters;
    if !(1..=2).contains(&channels) || a.len() != b.len() || !a.len().is_multiple_of(channels) { return Err("Несовместимые буферы сведения".into()); }
    let (va, vb) = vocals.unwrap_or((&[], &[]));
    if matches!(style, Style::VocalA | Style::VocalB) && (va.len() != a.len() || vb.len() != b.len()) {
        return Err("Для этого перехода требуется разделение вокала".into());
    }
    if let Some(bridge) = bridge {
        let vocals = vocals.ok_or("Для перехода нужны отдельные голос и сопровождение")?;
        let beds = beds.ok_or("Для перехода нужны гармонические слои")?;
        let (mut result, style) = bridge.render(a,b,vocals,beds,rate,channels)?;
        limit(&mut result,rate,channels);
        return Ok((result,style));
    }
    let alpha = 1.0 - (-std::f32::consts::TAU * 160.0 / rate as f32).exp();
    let mut low_a = [0.0;2];
    let mut low_b = [0.0;2];
    let mut filtered = [0.0;2];
    let delays = [0.0297,0.0371,0.0411,0.0437];
    let mut reverb: Vec<Vec<f32>> = delays.iter().map(|delay| vec![0.0; (rate as f32 * delay).round() as usize * channels]).collect();
    let mut rev_pos = [0;4];
    let echo_frames = (beat.unwrap_or(0.5)*0.5 * rate as f32).round().max(1.0) as usize;
    let mut echo = vec![0.0; echo_frames*channels];
    let mut echo_pos = 0;
    let mut result = Vec::with_capacity(a.len());
    let swap = swap.clamp(0.25,0.75);
    for frame in 0..a.len()/channels {
        let t = frame as f32 / rate as f32 / length;
        let main = smooth(0.0,1.0,t);
        let pivot = smooth(swap-0.08,swap+0.08,t);
        let finish = smooth(0.82,1.0,t);
        let enter = smooth(0.0,0.22,t);
        let filter_alpha = 1.0 - (-std::f32::consts::TAU * (18_000.0 * (0.012_f32).powf(main)) / rate as f32).exp();
        for ch in 0..channels {
            let i = frame*channels+ch;
            let x = a[i];
            let y = b[i];
            low_a[ch] += alpha*(x-low_a[ch]);
            low_b[ch] += alpha*(y-low_b[ch]);
            let mut sample = match style {
                Style::BassSwap => (x-low_a[ch])*(1.0-main) + low_a[ch]*(1.0-pivot) + (y-low_b[ch])*main + low_b[ch]*pivot,
                Style::VocalA => {
                    let av = va[i];
                    let bv = vb[i];
                    (x-av)*(1.0-enter) + av*(1.0-pivot) + (y-bv)*enter + bv*pivot
                }
                Style::VocalB => {
                    let av = va[i];
                    let bv = vb[i];
                    (x-av)*(1.0-pivot) + av*(1.0-enter) + (y-bv)*pivot + bv*enter
                }
                Style::FilterReverb => {
                    filtered[ch] += filter_alpha * (x-filtered[ch]);
                    let mut wet = 0.0;
                    for (n, line) in reverb.iter_mut().enumerate() {
                        let at = (rev_pos[n]+ch)%line.len();
                        wet += line[at]*0.25;
                        line[at] = filtered[ch] * (1.0-main) + line[at]*0.62;
                    }
                    filtered[ch]*(1.0-main) + wet*0.35*enter*(1.0-finish) + y*main
                }
                Style::BreakCut => return Err("Для перебивки нужна проверенная пауза".into()),
                Style::BeatFade => {
                    let old = echo[(echo_pos+ch)%echo.len()];
                    let write_at = (echo_pos+ch)%echo.len();
                    echo[write_at] = x*(1.0-pivot)+old*0.4;
                    x*(1.0-pivot) + y*pivot + old*0.22*enter*(1.0-finish)
                }
            };
            if matches!(style, Style::VocalA | Style::VocalB) {
                sample = x*(1.0-enter) + sample*enter;
                sample = sample*(1.0-finish) + y*finish;
            }
            if t >= 1.0 { sample = y; }
            if !sample.is_finite() { return Err("Некорректный звук после сведения".into()); }
            result.push(sample);
        }
        for (n, line) in reverb.iter().enumerate() { rev_pos[n] = (rev_pos[n]+channels)%line.len(); }
        echo_pos = (echo_pos+channels)%echo.len();
    }
    limit(&mut result,rate,channels);
    Ok((result,style))
}

pub(super) const PEAK_CEILING: f32 = 0.94406086;

pub(super) fn limit(result: &mut [f32], rate: u32, channels: usize) {
    let window = (rate as usize/100).max(1)*channels;
    let targets: Vec<_> = super::meter::peaks(result, channels, window).into_iter()
        .map(|peak| (PEAK_CEILING/peak.max(0.001)).min(1.0)).collect();
    let gains: Vec<_> = (0..targets.len()).map(|i| targets[i.saturating_sub(2)..=(i+2).min(targets.len()-1)]
        .iter().copied().fold(1.0_f32, f32::min)).collect();
    for (n, block) in result.chunks_mut(window).enumerate() {
        let left = gains[n.saturating_sub(1)].min(gains[n]);
        let right = gains[(n+1).min(gains.len()-1)].min(gains[n]);
        let count = block.len()/channels;
        for (frame, samples) in block.chunks_exact_mut(channels).enumerate() {
            let gain = left + (right-left)*frame as f32/count as f32;
            for sample in samples { *sample *= gain; }
        }
    }
}

#[cfg(test)]
fn test_track(rate: u32, bpm: f32, root: f32) -> Arc<Buf> {
    test_track_for(rate, bpm, root, 26)
}

#[cfg(test)]
fn test_track_for(rate: u32, bpm: f32, root: f32, duration: u32) -> Arc<Buf> {
        let frames=rate*duration;
        let size=frames*4;
        let mut bytes=Vec::with_capacity((44+size) as usize);
        bytes.extend(b"RIFF");
        bytes.extend((36+size).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate*4).to_le_bytes());
        bytes.extend(4_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(size.to_le_bytes());
        for i in 0..frames {
            let time=i as f32/rate as f32;
            let phase=(time*bpm/60.0).fract();
            let beat=(phase*18.0).sin()*(-phase*11.0).exp();
            for ch in [0.0,0.12] {
                let note=(time*root*std::f32::consts::TAU+ch).sin();
                let sample=(beat*0.52+note*0.15)*(0.003+0.997*smooth(0.35,1.0,time));
                bytes.extend(((sample*32767.0) as i16).to_le_bytes());
            }
        }
        Buf::completed_bytes(bytes)
    }

#[cfg(test)]
pub(super) fn model_playback_check() -> Vec<f32> {
    let a=test_track(44100,120.0,220.0);
    let b=test_track(48000,126.0,330.0);
    let c=test_track(44100,128.0,440.0);
    let slot=Following::default();
    let long = test_track_for(44100, 120.0, 220.0, 90);
    assert!(slot.set((c.clone(),26.0)).is_ok());
    let route=Route{current:&long,next:&b,following:Some(slot)};
    let planned=prepare_route(route,90.0,26.0,2.0,6,||true).unwrap();
    assert_eq!(planned.plan.cue, 0.0);
    let map = song_map::read(&c, 26.0, &|| false).expect("third track was not analysed");
    assert!(!map.windows.is_empty());
    let mut prepared=prepare(&a,&b,26.0,26.0,0.0,6,||true).unwrap();
    assert_eq!(prepared.plan.cue,0.0);
    let length=prepared.plan.end-prepared.plan.start;
    assert!((2.0..=6.01).contains(&length));
    let rate=prepared.intro.sample_rate();
    let channels=usize::from(prepared.intro.channels());
    assert_eq!((rate,channels),(48000,2));
    let count=((length+0.12)*rate as f32).round() as usize*channels;
    let tail=rate as usize*channels*5;
    let rendered: Vec<_>=prepared.intro.by_ref().take(count+tail).collect();
    assert_eq!(rendered.len(),count+tail);
    assert!(rendered.iter().all(|v|v.is_finite() && v.abs()<=1.0));
    assert!(rendered[..count].iter().any(|v|v.abs()>0.05));
    let mut raw=decoder(&b,0.0).unwrap();
    if let Some(t)=prepared.plan.tempo {raw=raw.match_tempo(t).unwrap();}
    let expected: Vec<_>=raw.skip(count+tail-rate as usize*channels).take(rate as usize*channels).collect();
    assert_eq!(expected.len(),rate as usize*channels);
    assert!(rendered[rendered.len()-expected.len()..].iter().zip(expected).all(|(x,y)|(x-y).abs()<0.00001));
    assert!(prepare(&a,&b,26.0,26.0,0.0,6,||false).is_err());
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_seek_uses_the_remaining_music_without_filling_the_overlap_with_silence() {
        let map = |until| Map { windows: (0..400).map(|i| {
            let at = i as f32 * 0.48;
            let energy = if at < 165.0 { 0.18 } else if at < until { 0.016 } else { 0.0 };
            song_map::Window { at, energy, ..Default::default() }
        }).collect() };
        let a = map(178.0);
        let b = map(192.0);
        let (limit, choices) = available_phrases(&a, &b, 192.0, 192.0, 170.0, 12);
        assert!((5..=8).contains(&limit));
        assert!(!choices.is_empty());
        assert!(choices.iter().all(|c| c.end <= 178.5 && c.end - f32::from(limit) > 170.0 && c.cue == 0.0));
        assert!(available_phrases(&a, &b, 192.0, 192.0, 176.0, 12).1.is_empty());
        assert!(available_phrases(&a, &b, 192.0, 192.0, 182.0, 12).1.is_empty());
        assert_eq!(available_phrases(&a, &b, 192.0, 192.0, 10.0, 12).0, 12);
    }

    #[test]
    fn render_budget_follows_pause_seek_resume_and_the_earliest_handoff() {
        let mut clock = Playback { position: 0.0, paused: false, ready_at: 0.0 };
        assert_eq!(clock.remaining(20.2), Some(Duration::from_secs(20)));
        clock.position = 10.0;
        clock.ready_at = 15.2;
        clock.paused = true;
        assert_eq!(clock.remaining(20.2), None);
        clock.paused = false;
        let left = |p: &Playback, start| p.remaining(start).unwrap().as_secs_f32();
        assert!((left(&clock, 20.2) - 5.0).abs() < 0.001);
        assert!((left(&clock, 12.2) - 2.0).abs() < 0.001);
        clock.position = 18.0;
        assert_eq!(clock.remaining(20.2), Some(Duration::ZERO));
    }

    #[test]
    fn stretch_read_ahead_returns_every_dry_frame_once() {
        for rate in [16000, 44100, 48000] {
            let buffer = test_track(rate, 117.0, 291.23);
            let dry: Vec<_> = decoder(&buffer, 0.0).unwrap().collect();
            for ratio in [0.91, 1.09] {
                let curve = super::super::tempo::Tempo {
                    ratio, end_ratio: 1.0, hold: 0.0, release: 4.3,
                    drift: Default::default(), ramp_offset: Some(0.0),
                };
                let (input, output) = curve.frames(rate);
                let mixed: Vec<_> = decoder(&buffer, 0.0).unwrap().match_tempo(curve).unwrap().collect();
                assert_eq!(mixed.len(), dry.len() + 2 * output - 2 * input);
                assert_eq!(&mixed[2 * output - 128..], &dry[2 * input - 128..]);
            }
        }
    }

    #[test]
    fn rates_skipped_bars_by_audible_content_after_the_actual_tempo_curve() {
        let map = |energy: f32, voice: f32| Map { windows: (0..100).map(|i| {
            let at = i as f32 * 0.48;
            let mut w = super::super::song_map::Window { at, energy: if at < 36.0 {0.15} else {energy}, ..Default::default() };
            w.tags.voice = voice;
            w
        }).collect() };
        let mut plan = Plan::basic(12,48.0,48.0);
        plan.end = 36.0;
        plan.start = 24.0;
        plan.beat = Some(0.5);
        let music = lost_bars(plan, &map(0.15,0.0));
        let sung = lost_bars(plan, &map(0.15,0.8));
        assert!(sung > music && music > 0.0);
        assert_eq!(lost_bars(plan, &map(0.001,0.8)),0.0);
        plan.outgoing_tempo = Some(super::super::tempo::Tempo {
            drift: Default::default(), ramp_offset:None,ratio:1.10,end_ratio:1.10,hold:12.0,release:6.0
        });
        assert!(lost_bars(plan,&map(0.15,0.8)) < sung);
    }

    #[test]
    fn a_delayed_reply_keeps_the_matched_grid_and_room_for_the_first_word() {
        let mut plan = Plan::basic(8, 24.0, 60.0);
        plan.vocal_entry = Some(0.10);
        let free = wait_for_release(plan, 1.63).unwrap();
        assert!((free.start - 17.63).abs() < 0.001);
        plan.beat = Some(0.5);
        plan.incoming_beat = Some(0.5);
        let shifted = wait_for_release(plan, 1.63).unwrap();
        assert_eq!(shifted.start, 18.0);
        assert_eq!(shifted.cue, 0.0);
        assert_eq!(shifted.end, 24.0);
        assert!(wait_for_release(plan, 5.2).is_none());
        plan.tempo_mismatch = true;
        assert_eq!(wait_for_release(plan, 1.63).unwrap().start, free.start);
        plan.vocal_entry = Some(2.0);
        assert!(wait_for_release(plan, 4.5).is_none());
    }

    #[test]
    fn exposed_solo_enters_after_the_last_line_on_a_decaying_tail() {
        let map = |decay: f32| Map { windows: (0..200).map(|i| song_map::Window {
            at: i as f32 * 0.48, energy: 0.20 * decay.powi((i - 187).max(0)), ..Default::default()
        }).collect() };
        let plan = Plan::basic(12, 96.0, 110.0);
        let mut context = VocalContext {
            last_line: Some((85.0, 92.1)), solo: Some(0.16), ..Default::default()
        };
        let response = |decay, ctx: &VocalContext| solo_response(&map(decay), 96.0, 110.0, 12, plan, ctx);
        let later = response(0.76, &context).unwrap();
        assert!(later.start + later.vocal_entry.unwrap() >= 92.1);
        assert!(later.cue == 0.0 && later.end - later.start > 3.0);
        assert!(response(1.0, &context).is_none());
        assert!(response(0.0, &context).is_none());
        context.solo = None;
        assert!(response(0.76, &context).is_none());
    }

    #[test]
    fn acoustic_pickup_uses_the_release_after_a_complete_instrumental_phrase() {
        let map = |tail: f32, voice: f32| Map { windows: (0..100).map(|i| {
            let at = i as f32 * 0.48;
            let mut w=super::super::song_map::Window { at, energy: if at < 42.0 {0.034} else {tail}, ..Default::default() };
            w.tags.voice=voice;
            w
        }).collect() };
        let mut plan=Plan::basic(12,48.0,98.0);
        plan.start=28.0;
        plan.end=40.0;
        let mut context=VocalContext { lead:Some((0.85,None)),..Default::default() };
        let suggest=|a:&Map,p,c:&VocalContext| acoustic_release(a,48.0,98.0,12,p,c);
        let fade=map(0.003,0.0);
        let picked=suggest(&fade,plan,&context).unwrap();
        assert!((41.4..42.0).contains(&picked.start) && picked.end==47.75 && picked.cue==0.0);
        assert!(suggest(&map(0.0,0.0),plan,&context).is_none());
        assert!(suggest(&map(0.029,0.0),plan,&context).is_none());
        assert!(suggest(&map(0.003,0.8),plan,&context).is_none());
        assert!(suggest(&fade,picked,&context).is_none());
        plan.incoming_beat=Some(0.5);
        assert!(suggest(&fade,plan,&context).is_none());
        plan.incoming_beat=None;
        context.lead=Some((0.08,None));
        assert!(suggest(&fade,plan,&context).is_none());
    }

    #[test]
    fn a_masked_instrumental_attack_can_answer_the_last_sung_line() {
        let map = Map { windows: (0..20).map(|i| song_map::Window {
            at: i as f32 * 0.48, energy: 0.1, ..Default::default()
        }).collect() };
        let plan = Plan::basic(12, 96.0, 110.0);
        let mut context = VocalContext {
            last_line: Some((91.2, 94.2)), lead: Some((0.91, None)), space: Some(4.0),
            ..Default::default()
        };
        let suggest = |ctx: &VocalContext| masked_entry(&map, 96.0, 110.0, 12, plan, ctx);
        let later = suggest(&context).unwrap();
        assert!(later.start > 90.0 && later.start < 94.2 && later.end > 94.2);
        assert_eq!(later.cue, 0.0);
        context.space = Some(0.7);
        assert!(suggest(&context).is_none());
        context.space = Some(4.0);
        context.lead = Some((0.1, None));
        assert!(suggest(&context).is_none());
        context.lead = Some((0.9, None));
        context.last_line = None;
        assert!(suggest(&context).is_none());
    }

    #[test]
    fn vocal_pickup_can_wait_for_a_sustained_coda_but_not_for_a_hard_stop() {
        let map=|voice:f32,decay:f32|Map {windows:(0..200).map(|i|{
            let at=i as f32*0.48;
            let mut w=super::super::song_map::Window {at,energy:if i<185 {0.11}else{decay},..Default::default()};
            w.tags.voice=if i<185 {voice}else{0.0};
            w
        }).collect()};
        let singing=map(0.45,0.008);
        let silent=map(0.45,0.0);
        let music=map(0.0,0.008);
        let mut early = Plan::basic(12, 96.0, 96.0);
        early.start -= 13.0;
        early.end -= 13.0;
        let late = closing_line(&singing, &music, 96.0, 96.0, 12, early, None).unwrap();
        assert!(late.start < 88.8 && late.end > 94.0 && late.cue == 0.0);
        let line = Some((87.1, 88.8));
        assert!(missed_line(early, line) > 1.0);
        assert_eq!(missed_line(late, line), 0.0);
        assert_eq!(missed_line(early, None), 0.0);
        assert!(closing_line(&music, &music, 96.0, 96.0, 12, early, None).is_none());
        assert!(closing_line(&music, &music, 96.0, 96.0, 12, early, Some(2.5)).is_some());
        assert!(closing_line(&music, &music, 96.0, 96.0, 12, early, Some(0.7)).is_none());
        assert!(closing_line(&singing, &singing, 96.0, 96.0, 12, early, None).is_none());
        assert!(closing_line(&silent, &music, 96.0, 96.0, 12, early, None).is_none());
        assert!(closing_line(&singing, &music, 96.0, 96.0, 12, late, None).is_none());
        let plan=final_phrase(&singing,&singing,96.0,96.0,12,None).unwrap();
        assert!((plan.start-88.8).abs()<0.01);
        let measured=final_phrase(&music,&music,96.0,96.0,12,Some(0.52)).unwrap();
        assert!((measured.start-88.28).abs()<0.01);
        assert_eq!(measured.vocal_entry,Some(0.52));
        assert!(final_phrase(&silent,&music,96.0,96.0,12,Some(0.52)).is_none());
        assert!(plan.end<96.0 && plan.cue==0.0 && plan.tempo.is_none());
        for (a,b) in [(&singing,&music),(&silent,&singing),(&music,&singing)] {
            assert!(final_phrase(a,b,96.0,96.0,12,None).is_none());
        }
    }

    #[test]
    fn separation_reuses_only_an_identical_audio_prefix_of_the_same_format() {
        let mut opening=Opening::new(12);
        let sample=vec![0.1,-0.1,0.2,-0.2];
        let split=spectral::Stems{voice:sample.clone(),bass:sample.clone(),other:sample.clone()};
        opening.cached=Some((48000,2,sample.clone(),split));
        assert!(opening.matches(48000,2,&sample[..2]));
        assert!(!opening.matches(48000,2,&sample[2..]));
        assert!(!opening.matches(44100,2,&sample[..2]));
        assert!(!opening.matches(48000,1,&sample[..2]));
        assert!(!opening.matches(48000,2,&[0.1,-0.1,0.2,-0.2,0.0,0.0]));
        assert_eq!(opening.duration(48000,2,960000,384000),1163520);
        assert_eq!(opening.duration(48000,2,960000,0),960000);
    }

    #[test]
    fn quiet_coda_requires_sustained_audio_after_the_last_loud_phrase() {
        let mut map = Map { windows: (0..400).map(|i| song_map::Window {
            at: i as f32 * 0.48,
            energy: if i < 320 { 0.30 } else if i < 385 { 0.023 } else { 0.0 },
            ..Default::default()
        }).collect() };
        let exits = quiet_exits(&map, 123.0, 192.0);
        assert!(exits.len() > 2 && exits[0] > 183.0 && exits[0] < 186.0);
        assert!(exits.windows(2).all(|p| p[0] - p[1] >= 4.0));
        for w in &mut map.windows[320..] { w.energy = 0.0007; }
        map.windows[380].energy = 0.035;
        assert!(quiet_exits(&map, 123.0, 192.0).is_empty());
    }

    #[test]
    fn vocal_reply_keeps_the_final_word_and_preserves_the_incoming_attack() {
        let mut first = Plan::basic(12, 180.0, 150.0);
        first.start = 164.0;
        first.end = 174.0;
        first.beat = Some(0.5);
        first.incoming_beat = Some(0.5);
        let mut a = vec![0.9; 250];
        a[165..].fill(0.01);
        let mut b = vec![0.01; 250];
        b[50..140].fill(0.9);
        let plan = reply_window(&a, &b).and_then(|w| vocal_reply(first, w, 180.0, 150.0, 12)).unwrap();
        assert_eq!(plan.cue, 0.0);
        assert!(plan.start + plan.vocal_entry.unwrap() > 170.6);
        assert_eq!((plan.start - first.start) % 0.5, 0.0);
        assert!(plan.end - plan.start >= 4.0);
        a[234..].fill(0.95);
        assert!(reply_window(&a, &b).and_then(|w| vocal_reply(first, w, 180.0, 150.0, 12)).is_none());
    }

    #[test]
    fn studio_never_skips_an_opening_voice_or_shifts_it_when_sharing_tempo() {
        let map=Map { windows:(0..400).map(|i|song_map::Window {
            at:i as f32*0.48, energy:0.11, change:if i==25 { 3.0 } else { 0.3 },
            tags:super::super::models::Tags { voice:0.8,..Default::default() }, ..Default::default()
        }).collect() };
        let choices=choose(&map,&map,190.0,190.0,80.0,12);
        assert!(!choices.is_empty() && choices.iter().all(|c|c.cue==0.0));
        let mut p=Plan::basic(12,190.0,190.0);
        p.tempo=Some(super::super::tempo::Tempo { drift: Default::default(), ramp_offset: None, ratio:1.10,end_ratio:1.0,hold:0.0,release:12.0 });
        shared_tempo(&mut p,12);
        assert_eq!(p.cue,0.0);
        assert!((p.end-p.start-12.0).abs()<0.001);
    }

    #[test]
    fn soft_instrumental_attacks_are_not_silence_even_before_a_loud_drop() {
        let mut map=Map { windows:(0..400).map(|i|song_map::Window {
            at:i as f32*0.48,energy:if i<5 {0.0035} else {0.20},..Default::default()
        }).collect() };
        let choices=choose(&map,&map,190.0,190.0,80.0,12);
        assert!(!choices.is_empty() && choices.iter().all(|c|c.cue==0.0));
        for w in &mut map.windows[..5] { w.energy=0.00035; }
        assert!(choose(&map,&map,190.0,190.0,80.0,12).iter().all(|c|c.cue==0.0));
        for w in &mut map.windows[..5] { w.energy=0.0; }
        assert!(choose(&map,&map,190.0,190.0,80.0,12).iter().any(|c|c.cue>0.4));
    }

    #[test]
    fn pair_planning_uses_vocal_and_percussion_maps_to_select_a_stem_transition() {
        let map = |voice, drums| Map { windows: (0..400).map(|i| song_map::Window {
            at: i as f32 * 0.48, energy: 0.15, change: if i % 32 == 0 { 1.0 } else { 0.0 },
            tags: super::super::models::Tags { voice, drums, genre: [0.2;31], moods: [0.2;6], ..Default::default() }, ..Default::default()
        }).collect() };
        let a = map(0.9,0.3);
        let b = map(0.05,0.9);
        let choices = choose(&a,&b,190.0,190.0,80.0,12);
        let first = &choices[0];
        assert_eq!(first.style,Style::VocalA);
        assert!(first.end > 123.0 && first.end <= 190.0 && first.cue <= 85.5);
        assert_eq!(choose(&b,&a,190.0,190.0,80.0,12)[0].style,Style::VocalB);
        assert!(choose(&a,&b,190.0,190.0,189.5,12).is_empty());
    }

    #[test]
    fn styles_change_the_mix_and_finish_at_the_original_incoming_audio() {
        let rate = 8000;
        let a: Vec<_> = (0..rate*3).flat_map(|i| [(i as f32*0.1).sin()*0.8, (i as f32*0.3).sin()*0.7]).collect();
        let b: Vec<_> = a.iter().rev().map(|x| x*0.9).collect();
        let va: Vec<_> = a.iter().map(|x| x*0.7).collect();
        let vb: Vec<_> = b.iter().map(|x| x*0.7).collect();
        let mut outputs = Vec::new();
        for style in [Style::BassSwap, Style::FilterReverb, Style::BeatFade, Style::VocalA, Style::VocalB] {
            let out = render(&a,&b,Some((&va,&vb)),None,Render { rate, channels: 2, length: 2.0, style, swap: 0.5, beat: Some(0.5), bridge: None }).unwrap().0;
            assert_eq!(out.len(),b.len());
            assert!(out.iter().all(|x| x.is_finite() && x.abs() < 1.0));
            for i in rate as usize * 5..out.len() { assert!((out[i]-b[i]).abs()<0.00001); }
            outputs.push(out);
        }
        for i in 0..outputs.len() { for j in i+1..outputs.len() {
            let difference: f32 = outputs[i].iter().zip(&outputs[j]).map(|(a,b)| (a-b).abs()).sum();
            assert!(difference > 100.0, "{i}, {j}: {difference}");
        }}
        assert!(render(&a,&b,None,None,Render { rate, channels: 2, length: 2.0, style: Style::VocalA, swap: 0.5, beat: None, bridge: None }).is_err());
    }

    #[test]
    fn plans_two_edges_without_consuming_the_middle_track(){
        let arc=|end,style,score| Candidate{end,style,score,cue:0.0};
        let next=[arc(24.0,Style::VocalA,1.0),arc(67.0,Style::BassSwap,0.7)];
        assert_eq!(next_cost(12.0,Style::VocalA,12.0,&[]),0.0);
        let loss=next_cost(12.0,Style::VocalA,12.0,&next);
        assert!(loss>0.0 && loss<0.2);
        assert!(next_cost(12.0,Style::VocalA,12.0,&next[..1])>1.0);
    }

    #[test]
    fn phrase_length_depends_on_bar_and_on_the_first_bass_hit() {
        let mut plan=Plan::basic(24,180.0,180.0);
        assert!(phrase_budget(plan,24,None).is_none());
        plan.beat=Some(0.5);
        plan.incoming_beat=Some(0.5);
        assert_eq!(phrase_budget(plan,24,None),Some(17));
        assert_eq!(phrase_budget(plan,24,Some(3.0)),Some(9));
        plan.lead_in=9.0;
        assert_eq!(phrase_budget(plan,24,Some(3.0)),Some(17));
        assert!(phrase_budget(plan,9,None).is_none());
    }

    #[test]
    fn studio_plan_preserves_grid_at_every_stage_of_the_ramp(){
        let mut plan=Plan::basic(12,120.0,120.0);
        plan.tempo=Some(super::super::tempo::Tempo{drift: Default::default(), ramp_offset:None,ratio:1.08,end_ratio:1.0,hold:12.0,release:6.0});
        shared_tempo(&mut plan,12);
        let a=plan.outgoing_tempo.unwrap();
        let b=plan.tempo.unwrap();
        assert_eq!(a.ramp_offset,Some(0.0));
        assert_eq!(b.ramp_offset,Some(0.0));
        for i in 0..=120{
            let t=i as f32*0.1;
            assert!((a.media_time(t)*1.08-b.media_time(t)).abs()<0.00001);
        }
    }

    #[test]
    fn varying_tempo_and_density_keep_the_render_finite_and_restore_the_recording() {
        let rate = 8000;
        let tempos = [72.0, 83.0, 90.0, 101.0, 112.0, 120.0, 128.0, 140.0, 155.0, 174.0];
        let length = 4.0;
        let frames = 34000;
        let deck = |bpm: f32, lead: bool, pitch: f32| {
            let mut pcm = Vec::with_capacity(frames);
            let mut vocals = Vec::with_capacity(frames);
            let mut harmonic = Vec::with_capacity(frames);
            for i in 0..frames {
                let t = i as f32 / rate as f32;
                let phase = t % (60.0 / bpm);
                let kick = 0.62 * (-phase * 32.0).exp() * (phase * std::f32::consts::TAU * 68.0).sin();
                let voice = if lead && (t * 1.4).fract() < 0.75 { 0.21 * (t * 1770.0).sin() } else { 0.0 };
                let chord = 0.22 * (t * pitch).sin();
                vocals.push(voice);
                harmonic.push(chord);
                pcm.push(voice + chord + kick);
            }
            (pcm, vocals, harmonic)
        };
        for (i, left) in tempos.into_iter().enumerate() {
            for (j, right) in tempos.into_iter().enumerate() {
                let ratio = left / right;
                let mut plan = Plan::basic(4,12.0,12.0);
                plan.mix.swap = 0.5;
                plan.beat = Some(60.0 / left);
                plan.incoming_beat = Some(60.0 / right);
                plan.tempo_mismatch = !(0.7..=1.5).contains(&ratio);
                plan.key_clash = (i + j).is_multiple_of(3);
                if !plan.tempo_mismatch && left != right {
                    plan.outgoing_tempo = Some(super::super::tempo::Tempo { drift: Default::default(), ramp_offset: None, ratio: 1.0, end_ratio: 1.0/ratio, hold: 0.0, release: length });
                }
                let (a, va, ha) = deck(left, i.is_multiple_of(2), 1382.0);
                let (b, vb, hb) = deck(right, j.is_multiple_of(2), 1843.0);
                let style = Style::BassSwap;
                let bridge = bridge::plan(&plan,style);
                let (out, selected) = render(&a,&b,Some((&va,&vb)),Some((&ha,&hb)),
                    Render { rate, channels: 1, length, style, swap: 0.5, beat: plan.beat, bridge }).unwrap();
                assert_eq!(out.len(),frames);
                assert!(out.iter().all(|v| v.is_finite() && v.abs() < 1.0));
                assert_eq!(&out[33000..], &b[33000..]);
                if plan.tempo_mismatch || plan.key_clash { assert_eq!(selected, Style::FilterReverb); }
                for block in out.as_chunks::<1600>().0 {
                    assert!(block.iter().map(|x| x*x).sum::<f32>() > 1.6, "{left}/{right}");
                }
            }
        }
    }
}
