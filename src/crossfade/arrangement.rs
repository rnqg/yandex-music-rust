use super::advanced::Style;

#[derive(Clone, Copy, Default)]
struct Band {
    voice: f32,
    bass: f32,
    attack: f32,
    level: f32,
}

#[derive(Clone,Copy,Debug)]
pub(super) struct Line {
    pub(super) from:f32,
    pub(super) to:f32,
    pub(super) strength:f32,
}

pub(super) fn phrases(activity:impl Iterator<Item=f32>, hop:f32, beat:f32)->Vec<Line>{
    let mut result=Vec::<Line>::new();
    let mut open=None;
    let mut push=|i:usize,j:usize,peak:f32|{
        let from=i as f32*hop;
        let to=j as f32*hop;
        if to-from<0.095{return;}
        if let Some(last)=result.last_mut().filter(|last|from-last.to<(0.58*beat).clamp(0.18,0.38)){
            last.to=to;
            last.strength=last.strength.max(peak);
        }else{
            result.push(Line{from,to,strength:peak});
        }
    };
    for (i,p) in activity.chain([0.0]).enumerate(){
        match open {
            Some((start,peak)) if p<0.17=>{push(start,i,peak);open=None;}
            Some((start,peak))=>open=Some((start,peak.max(p))),
            None if p>0.38=>open=Some((i,p)),
            _=>{}
        }
    }
    result
}

fn cut_risk(lines:&[Line],t:f32,width:f32)->f32{
    let reach=(width*0.5).max(0.05);
    lines.iter().map(|line|{
        let inside=(t-line.from).min(line.to-t);
        let edge=(1.0+inside/reach).clamp(0.0,1.0);
        line.strength.min(1.0)*(edge*0.45+0.65*(inside/0.18).clamp(0.0,1.0))
    }).fold(0.0,f32::max)
}

impl Profile{
    fn lines(&self,beat:f32)->Vec<Line>{
        let activity=(0..self.bins.len()).map(|i|{
            let at=i as f32*self.hop;
            let peak=self.mean(at,0.05,|x|x.voice);
            let local=self.mean(at,0.10,|x|x.level);
            peak / (0.35*local).max(0.22*self.voice).max(0.04*self.level).max(0.002)
        });
        phrases(activity,self.hop,beat)
    }
}

struct Profile {
    bins: Vec<Band>,
    hop: f32,
    voice: f32,
    level: f32,
    bass: f32,
    transient: f32,
}

impl Profile {
    fn read(Deck { pcm:audio,vocals,harmonic:beds,bass }:Deck<'_>, rate: u32, channels: usize) -> Self {
        let frames = (rate as usize / 40).max(1);
        let alpha = 1.0 - (-std::f32::consts::TAU * 150.0 / rate as f32).exp();
        let mut low = [0.0; 2];
        let mut previous = [0.0; 2];
        let mut bins = Vec::new();
        let activity = super::bridge::activity::detect(Deck { pcm: audio, vocals, harmonic: beds, bass }, rate, channels);
        let window = (rate as usize / 25).max(1);
        for (index, block) in audio.chunks(frames * channels).enumerate() {
            let mut bin = Band::default();
            for (j, &sample) in block.iter().enumerate() {
                let i = index * frames * channels + j;
                let ch = j % channels;
                let bed = sample - vocals[i];
                let drum = bed - beds[i] - bass.map_or(0.0,|x|x[i]);
                low[ch] += alpha * (bed - low[ch]);
                bin.bass += bass.map_or(low[ch],|x|x[i]).powi(2);
                bin.voice += vocals[i].powi(2);
                bin.attack += (drum - previous[ch]).powi(2);
                bin.level += (sample - low[ch]).powi(2) + 0.22 * low[ch].powi(2);
                previous[ch] = drum;
            }
            let rms = |sum: f32| (sum / block.len() as f32).sqrt();
            let center = index * frames + block.len() / (2 * channels);
            let at = (center / window).min(activity.len() - 1);
            let p = activity[at];
            let peak = |span: &[f32]| span.iter().copied().fold(0.0, f32::max);
            let before = peak(&activity[at.saturating_sub(3)..at]);
            let after = peak(&activity[at + 1..(at + 4).min(activity.len())]);
            let nearby = before.min(after);
            let supported = p.max(nearby.min(1.5 * (p * nearby).sqrt()));
            let reliable = (supported / 0.5).clamp(0.0, 1.0).sqrt();
            bins.push(Band { voice: rms(bin.voice) * reliable, bass: rms(bin.bass), attack: rms(bin.attack), level: rms(bin.level) });
        }
        let reference = |f: fn(&Band) -> f32| {
            let mut values: Vec<_> = bins.iter().map(f).collect();
            let index = values.len() * 3 / 4;
            *values.select_nth_unstable_by(index, f32::total_cmp).1
        };
        Self {
            voice: reference(|b| b.voice),
            level: reference(|b| b.level),
            bass: reference(|b| b.bass),
            transient: reference(|b| b.attack),
            hop: frames as f32 / rate as f32,
            bins,
        }
    }

    fn mean(&self, at: f32, radius: f32, f: fn(&Band) -> f32) -> f32 {
        let first = ((at - radius) / self.hop) as usize;
        let last = (((at + radius) / self.hop).ceil() as usize).min(self.bins.len());
        if first >= last { return 0.0; }
        self.bins[first..last].iter().map(f).sum::<f32>() / (last - first) as f32
    }

    fn lead_entry(&self, outgoing: &Self, beat: f32) -> Option<f32> {
        let span = ((0.4 * beat).clamp(0.15, 0.26) / self.hop).round().max(3.0) as usize;
        let focus = |bin: &Band| bin.voice / (bin.level + 0.008);
        let start = self.bins.windows(span).position(|w| {
            w.iter().filter(|bin| focus(bin) > 0.30 && bin.voice > 0.005).count() * 3 >= 2 * span
        })?;
        let mut onset = start;
        while onset > 0 && focus(&self.bins[onset - 1]) > 0.13 {
            onset -= 1;
        }
        let time = onset as f32 * self.hop;
        if time < beat || time > 0.65 * self.hop * self.bins.len() as f32
            || self.bins[..onset].windows(span / 2).any(|w| {
                w.iter().map(focus).sum::<f32>() > 0.26 * w.len() as f32
            })
        {
            return None;
        }
        let window = outgoing.bins.get(..onset)?;
        let exposed = window.iter().filter(|bin| focus(bin) > 0.32 && bin.voice > 0.008).count();
        (exposed * 2 > onset && window[..span.min(onset)].iter().any(|bin| focus(bin) > 0.32))
            .then_some(time)
    }

    fn unopposed(&self, other: &Self) -> Vec<f32> {
        let mut area = vec![0.0];
        let presence = |bin: &Band| {
            let ratio = bin.voice / (bin.level + 0.006);
            ((ratio - 0.075) / 0.32).clamp(0.0, 1.0)
                * ((bin.voice - 0.002) / 0.012).clamp(0.0, 1.0)
        };
        for (one, two) in self.bins.iter().zip(&other.bins) {
            let solo = presence(one) * (1.0 - presence(two)).powi(2);
            area.push(area.last().unwrap() + self.hop * solo);
        }
        area
    }

    fn singing(&self, t: f32) -> f32 {
        (self.mean(t, 0.085, |b| b.voice) / self.voice.max(0.16 * self.level).max(0.012)).min(1.5)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Arrangement {
    pub voice_out: f32,
    pub voice_in: f32,
    pub voice_fade: f32,
    pub line_loss:f32,
    pub drum_center: f32,
    pub drum_width: f32,
    pub bass_center: f32,
    pub bass_width: f32,
    pub filter: bool,
    pub echo: f32,
    pub gain: f32,
    pub style: Style,
}

#[derive(Clone,Copy)]
pub(super) struct Deck<'a> {
    pub pcm: &'a [f32],
    pub vocals: &'a [f32],
    pub bass: Option<&'a [f32]>,
    pub harmonic: &'a [f32],
}

#[derive(Clone, Copy)]
pub(super) enum Release {
    Entry(f32),
    Handover { at: f32, width: f32 },
}

impl super::bridge::Bridge {
    #[cfg(test)]
    pub(super) fn arrange(self, left: Deck<'_>, right: Deck<'_>, rate: u32, channels: usize) -> Arrangement {
        self.arrange_at(left,right,rate,channels,None)
    }

    pub(super) fn arrange_at(self, left: Deck<'_>, right: Deck<'_>, rate: u32, channels: usize, release: Option<Release>) -> Arrangement {
        let a = Profile::read(left, rate, channels);
        let b = Profile::read(right, rate, channels);
        let beat = self.period;
        let length = self.length;
        let cut = self.cut;
        let locked = self.locked;
        let strength_a = a.voice / a.level.max(0.01);
        let strength_b = b.voice / b.level.max(0.01);
        let target = match self.style {
            Style::VocalA => 0.68,
            Style::VocalB => 0.32,
            _ => 0.50,
        };
        let lines_a=a.lines(beat);
        let mut lines_b=b.lines(beat);
        if left.bass.is_some() && right.bass.is_some() {
            if let Some(at) = b.lead_entry(&a, beat) {
                lines_b.retain(|line| line.to > at);
                if let Some(line) = lines_b.first_mut() {
                    line.from = line.from.max(at);
                }
            }
        }
        let solo_a = a.unopposed(&b);
        let solo_b = b.unopposed(&a);
        let missed = |exit: f32, entry: f32| {
            let last = solo_a.len() - 1;
            let at = |t: f32| ((t / a.hop).round() as usize).min(last);
            let clipped = solo_a[last] - solo_a[at(exit)] + solo_b[at(entry)];
            (clipped / beat.max(0.30)).ln_1p()
        };
        let first_line=lines_b.first().map(|line|line.from);
        let width=(beat*1.35).clamp(0.48,1.0);
        let mut line_loss=0.0;
        let mut best = f32::NEG_INFINITY;
        let mut voices = (cut, cut);
        let stride = a.hop * 2.0;
        for i in ((0.18 * length).min(0.55) / stride).ceil() as usize..=(0.82 * length / stride) as usize {
            let exit = i as f32 * stride;
            let gap = beat.min(length * 0.1);
            let stop = a.singing(exit - 0.23) - a.singing(exit + 0.12);
            for j in 0..=(gap / stride) as usize {
                let entry = exit + j as f32 * stride;
                if entry > length * 0.84 { break; }
                let opens = b.singing(entry + 0.23) - b.singing(entry - 0.12);
                let center = 0.5 * (exit + entry);
                let distance = ((center - cut) / beat).abs();
                let phase = (distance - distance.round()).abs();
                let tempo_cost = self.tempo.map_or(0.0, |tempo| {
                    let change = (tempo.end_ratio - 1.0).abs();
                    change * (a.singing(exit - 0.35) * center / length
                        + b.singing(entry + 0.35) * (1.0 - center / length))
                });
                let penalty = (center / length - target).abs() * 1.6 + (entry - exit) / beat * 0.28 + tempo_cost;
                let lost=first_line.map_or(0.0,|t| ((entry+0.22-t)/beat).clamp(0.0,2.0));
                let cut_word=a.singing(exit-0.18).min(a.singing(exit+0.18))
                    + b.singing(entry-0.18).min(b.singing(entry+0.18));
                let mid_line=cut_risk(&lines_a,exit,width)+cut_risk(&lines_b,entry,width);
                let intro_loss=lines_b.first().map_or(0.0,|line|{
                    let span=(line.to-line.from).clamp(0.25,1.8);
                    line.strength.min(1.0)*((entry+width*0.4-line.from)/span).clamp(0.0,1.0)
                });
                let line_cost=0.73*mid_line+0.60*intro_loss+0.83*missed(exit,entry);
                let score = -line_cost+0.38 * (stop + opens) - 0.55*cut_word - 0.65*lost*strength_b.min(1.0) - 0.80 * (a.singing(exit) + b.singing(entry))
                    - penalty - 0.20 * phase;
                if score > best {
                    best = score;
                    line_loss=line_cost;
                    voices = (exit, entry);
                }
            }
        }
        if let Some(line) = lines_b.first().filter(|line| {
            right.bass.is_some() && left.bass.is_some() && line.from < 0.70
                && line.to - line.from > 0.18 && line.strength > 0.75
                && lines_a.first().is_none_or(|last| last.from > line.to + 0.12)
        }) {
            let at = (line.from * 0.48).clamp(0.026, 0.30);
            let stop = line.to.min(1.5);
            let opening = solo_b[((stop / b.hop) as usize).min(solo_b.len() - 1)];
            let loss = missed(at, at);
            if opening > 0.10 && solo_a[solo_a.len()-1] < opening * 0.65 {
                voices = (at, at);
                line_loss = 0.83 * loss;
            }
        }
        if let Some(point) = release {
            let (t, fade) = match point {
                Release::Entry(t) => (t, (0.50 * beat).clamp(0.16, 0.36)),
                Release::Handover { at, width } => (at, width),
            };
            let clipped=first_line.map_or(0.0,|start| ((t+fade*0.4-start)/beat).clamp(0.0,1.0));
            line_loss=0.73*(cut_risk(&lines_a,t,fade)+cut_risk(&lines_b,t,fade))
                +0.60*clipped+0.83*missed(t,t);
            voices=(t,t);
        }
        let (voice_out, voice_in) = voices;
        let voice_fade = if a.singing(voice_out) + b.singing(voice_in) < 0.50 {
            (beat * 1.25).clamp(0.56, 0.95)
        } else { beat * 1.65 };
        let voice_fade = voice_fade.clamp(0.56, 1.25).min(length * 0.28)
            .min(1.65*voice_out.min(length-voice_in));
        let concurrent = a.singing(voice_out).min(b.singing(voice_in));
        let voice_fade = if left.bass.is_some() && right.bass.is_some() && concurrent > 0.25 {
            voice_fade.min((beat * 0.65).clamp(0.25, 0.48))
        } else {voice_fade};
        let voice_fade = match release {
            Some(Release::Handover { width, .. }) => width,
            _ => voice_fade,
        };
        let transition = |low: bool| {
            let power = |p: &Profile, t: f32| {
                if low { p.mean(t, beat * 0.36, |x| x.bass) / p.bass.max(0.012) }
                else { p.mean(t, beat * 0.36, |x| x.attack) / p.transient.max(0.003) }
            };
            let mut choice = cut;
            let mut best = f32::NEG_INFINITY;
            for step in -4_i32..=4 {
                let t = self.beat_at(step);
                if t < length * 0.29 || t > length * 0.71 { continue; }
                let before = power(&a, t - beat * 0.5).min(1.8);
                let after = power(&b, t + beat * 0.5).min(1.8);
                let opening = after - power(&b, t - beat * 0.5);
                let release = before - power(&a, t + beat * 0.5);
                let separation = ((t - voice_in).abs() / beat).min(1.0);
                let score = before.min(after) + 0.40 * opening + 0.28 * release + 0.14 * separation
                    - 0.15 * step.abs() as f32 - 0.16 * (step % 2).abs() as f32;
                if score > best { best = score; choice = t; }
            }
            choice
        };
        let bass_center = transition(true);
        let drum_center = if !locked && left.bass.is_some() && self.style==Style::FilterReverb {
            cut
        } else { transition(false) };
        let fit = |center: f32, width: f32| width.min(1.94 * center.min(length - center));
        let drum_width = if locked { self.width } else {
            let beats=if matches!(self.style,Style::VocalA|Style::VocalB) { 2.0 } else { 3.0 };
            (beat*beats).clamp(0.9,2.2)
        };
        let bass_width = beat * if self.clash || !locked { 2.0 } else if a.bass.min(b.bass) > 0.10 { 3.5 } else { 5.0 };
        let isolated=left.bass.is_some() && right.bass.is_some();
        let filter=matches!(self.style,Style::FilterReverb) || (!isolated && (!locked || self.clash));
        let style = if filter { Style::FilterReverb }
            else if strength_a > 0.16 && voice_out > drum_center + beat { Style::VocalA }
            else if strength_b > 0.16 && voice_in < drum_center - beat { Style::VocalB }
            else if a.bass.min(b.bass) > 0.025 { Style::BassSwap }
            else { Style::BeatFade };
        let echo = if filter || style == Style::BeatFade { 0.13 } else if voice_in - voice_out > 0.18 { 0.085 } else { 0.035 };
        let gain = if a.level.min(b.level) > 0.005 { (a.level / b.level).clamp(0.67, 1.5) } else { 1.0 };
        Arrangement {
            voice_out, voice_in, voice_fade, line_loss, drum_center, drum_width: fit(drum_center, drum_width),
            bass_center, bass_width: fit(bass_center, bass_width), filter, echo, gain, style,
        }
    }
}

impl Arrangement {
    pub(super) fn conflict(&self, left: Deck<'_>, right: Deck<'_>, rate: u32, channels: usize, clash: bool) -> f32 {
        let block = (rate as usize / 40).max(1) * channels;
        let mut cost = 0.0;
        let mut worst = 0.0_f32;
        let mut previous = [0.0; 2];
        let mut count = 0;
        for start in (0..left.pcm.len()).step_by(block) {
            let at = (start + block / 2) as f32 / (rate as usize * channels) as f32;
            let fade = |center: f32, width: f32| {
                let t = ((at - center) / width.max(0.001) + 0.5).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            };
            let va = 1.0 - fade(self.voice_out - self.voice_fade * 0.08, self.voice_fade);
            let vb = fade(self.voice_in + self.voice_fade * 0.08, self.voice_fade);
            let drum = fade(self.drum_center, self.drum_width);
            let bass = fade(self.bass_center, self.bass_width);
            let mut voice = [0.0; 2];
            let mut bed = [0.0; 2];
            let mut attack = [0.0; 2];
            let mut low = [0.0; 2];
            let mut cross = 0.0;
            let mut n = 0.0;
            for i in (start..(start + block).min(left.pcm.len())).step_by(7) {
                let mut bass_pair = [0.0; 2];
                for (j, deck) in [left, right].iter().enumerate() {
                    let v = deck.vocals[i];
                    let b = deck.bass.map_or(0.0, |x| x[i]);
                    let d = deck.pcm[i] - deck.harmonic[i] - v - b;
                    voice[j] += v * v;
                    bed[j] += (deck.pcm[i] - v).powi(2);
                    attack[j] += d * d;
                    low[j] += b * b;
                    bass_pair[j] = b;
                }
                cross += bass_pair[0] * bass_pair[1];
                n += 1.0;
            }
            let [x, y] = std::array::from_fn(|j| {
                let v = voice[j];
                (v / (v + n * 0.000064 + bed[j] * 0.068)).sqrt()
            });
            let simultaneous = (x * va).min(y * vb);
            let cutting = x * va * (1.0 - va) + y * vb * (1.0 - vb);
            let onsets = std::array::from_fn::<_, 2, _>(|j| {
                ((attack[j] - previous[j]) / (attack[j] + n * 0.002)).clamp(0.0, 1.0)
            });
            previous = attack;
            let flams = drum * (1.0 - drum) * (onsets[0] - onsets[1]).abs() * attack[0].min(attack[1])
                / (attack[0].min(attack[1]) + n * 0.001);
            let null = bass * (1.0 - bass) * (-cross).max(0.0) / ((low[0] * low[1]).sqrt() + n * 0.0004);
            let loss = 3.0 * simultaneous + cutting + flams + 2.0 * null;
            cost += loss;
            worst = worst.max(loss);
            count += 1;
        }
        let tonal = if clash {
            let outgoing = (self.voice_out - self.bass_center).max(0.0);
            let incoming = (self.bass_center - self.voice_in).max(0.0);
            0.12 * (outgoing + incoming).min(2.0)
        } else {
            0.0
        };
        2.0 * cost / count.max(1) as f32 + 0.14 * worst + tonal + 0.44*self.line_loss
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn background_before_the_answer_cannot_interrupt_a_lead_or_erase_a_soft_solo() {
        let profile = |voice| Profile {
            bins: vec![Band { voice, level: 0.15, ..Default::default() }; 200],
            hop: 0.025, voice, level: 0.15, bass: 0.0, transient: 0.0
        };
        let outgoing = profile(0.09);
        let mut answer = profile(0.08);
        for bin in &mut answer.bins[..64] { bin.voice = 0.016; }
        assert!(answer.lead_entry(&outgoing, 0.5).is_some_and(|t| (1.45..=1.6).contains(&t)));
        assert!(answer.lead_entry(&profile(0.002), 0.5).is_none());
        for bin in &mut answer.bins[8..16] { bin.level = 0.021; }
        assert!(answer.lead_entry(&outgoing, 0.5).is_none());
    }

    #[test]
    fn solo_priority_excludes_bleed_and_overlapping_lines() {
        let profile = |voice| Profile {
            bins: vec![Band { voice, level:0.11, ..Default::default() };80],
            hop:0.025, voice, level:0.11, bass:0.0, transient:0.0
        };
        let lead = profile(0.07);
        let leak = profile(0.006);
        assert!(lead.unopposed(&leak)[80] > 1.95);
        assert_eq!(leak.unopposed(&lead)[80],0.0);
        assert_eq!(lead.unopposed(&lead)[80],0.0);
    }

    #[test]
    fn vocal_gaps_preserve_breaths_and_reject_leakage(){
        let mut levels=[0.0;160];
        levels[2..3].fill(0.9);
        levels[20..40].fill(0.8);
        levels[46..72].fill(0.7);
        levels[72..80].fill(0.22);
        levels[112..140].fill(0.9);
        let lines=phrases(levels.into_iter(),0.025,0.5);
        assert_eq!(lines.len(),2);
        assert_eq!(lines[0].to,2.0);
        assert!(cut_risk(&lines,1.08,0.6)>cut_risk(&lines,2.4,0.6)+0.6);
    }
}
