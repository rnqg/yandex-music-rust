mod sustain;
mod contour;
pub(super) mod handover;
mod motif;
mod overlap;
mod clarity;
mod partials;
pub(super) mod groove;
mod relay;
mod bed;
pub(super) mod diction;
pub(super) mod activity;
mod exchange;
use exchange::Exchange;

use super::{advanced::Style, arrangement::Deck, tempo::Tempo, Plan};

#[derive(Clone, Copy, Debug)]
pub(super) struct Bridge {
    pub(super) length: f32,
    pub(super) cut: f32,
    pub(super) width: f32,
    pub(super) period: f32,
    pub(super) style: Style,
    pub(super) clash: bool,
    pub(super) locked: bool,
    pub(super) tempo: Option<Tempo>,
}

pub(super) fn plan(plan: &Plan, style: Style) -> Option<Bridge> {
    let length = plan.end - plan.start;
    if length < 2.0 { return None; }
    let period = plan.beat.or(plan.incoming_beat).unwrap_or(0.5);
    let locked = plan.beat.is_some() && plan.incoming_beat.is_some() && !plan.tempo_mismatch;
    let cut = plan.lead_in + (length - plan.lead_in) * plan.mix.swap;
    let cut = cut.clamp(length * 0.26, length * 0.74);
    let tempo = plan.outgoing_tempo;
    let width = (period * 8.0).min(length * 0.70).min(5.2);
    Some(Bridge { length, cut, width, period, style, clash: plan.key_clash, locked, tempo })
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x-a)/(b-a)).clamp(0.0,1.0);
    t*t*(3.0-2.0*t)
}

fn room_release(pcm: &[f32], rate: u32, channels: usize) -> Option<f32> {
    let frames = rate as usize / 10;
    if channels != 2 || frames < 400 || pcm.len() < 16 * frames { return None; }
    let mut power = [0.0; 8];
    let mut tonal = 0;
    let stride = (rate / 6000).max(1) as usize;
    let mut mid = Vec::with_capacity(frames.div_ceil(stride));
    for (level, block) in power.iter_mut().zip(pcm.chunks_exact(2 * frames)) {
        let (mut sum, mut cross) = (0.0, 0.0);
        for &[x, y] in block.as_chunks::<2>().0 {
            sum += x*x + y*y;
            cross += x*y;
        }
        *level = sum / (2 * frames) as f32;
        if *level > 0.009 || cross.abs() * 2.0 > sum * 0.72 { return None; }
        mid.clear();
        mid.extend(block.chunks_exact(2 * stride).map(|w| w.iter().sum::<f32>()));
        let n = mid.len();
        let voiced = (n/60..=n/7).any(|lag| {
            let (mut product, mut energy) = (0.0, 0.0);
            for (&x, &y) in mid.iter().zip(&mid[lag..]) {
                product += x*y;
                energy += x*x + y*y;
            }
            product * 2.0 > energy * 0.56
        });
        if voiced { tonal += 1; }
    }
    if tonal >= 2 || power[0] < 0.00004 || power[7] > 0.70 * power[0]
        || power.windows(2).any(|w| w[1] > w[0] * 1.55) { return None; }
    let decay = (power[7] / power[0]).sqrt();
    Some(0.42 + 0.62 * decay)
}

fn pickup_release(
    voice: &[f32],
    incoming: &[f32],
    predicted: f32,
    rate: u32,
    channels: usize,
) -> super::arrangement::Release {
    use super::arrangement::Release;
    let fallback = Release::Entry((predicted*0.56).max(0.035));
    if !(0.3..=2.1).contains(&predicted) {return fallback;}
    let hop = (rate as usize/100).max(1)*channels;
    let rms = |v:&[f32]| (v.iter().map(|x|x*x).sum::<f32>() / v.len().max(1) as f32).sqrt();
    let limit = ((predicted+0.22)*rate as f32) as usize * channels;
    let peak = incoming[..limit.min(incoming.len())].chunks_exact(hop).map(rms).fold(0.0, f32::max);
    let floor = (peak * 0.11).max(0.006);
    let Some(i) = incoming.chunks_exact(hop).position(|part|rms(part)>floor) else {return fallback};
    let onset = (i*hop) as f32/(rate as f32*channels as f32);
    if i < 20 || (onset-predicted).abs()>0.18 || (i+6)*hop > incoming.len()
        || rms(&incoming[i*hop..(i+6)*hop]) < 1.3*floor {return fallback;}
    let start = (i-20)*hop;
    let end = i*hop;
    let before = rms(&voice[..start]);
    let tail = rms(&voice[start..end]);
    if tail < (before*0.55).max(0.015) {return fallback;}
    Release::Handover {at:onset-0.045,width:0.105}
}

fn pickup_support(left:&[f32],right:&[f32],rate:u32,channels:usize,at:f32)->f32{
    let power=|pcm:&[f32],a:f32,b:f32|{
        let first=((a.max(0.0)*rate as f32) as usize*channels).min(pcm.len());
        let last=((b.max(0.0)*rate as f32) as usize*channels).min(pcm.len());
        let p=&pcm[first..last];
        p.iter().map(|x|x*x).sum::<f32>()/p.len().max(1) as f32
    };
    let before=power(right,at-0.8,at);
    let after=power(right,at,at+0.65);
    let remaining=power(left,at-1.6,at);
    let target=(after*0.46-before).max(0.0);
    (target/(remaining+0.000002)).sqrt().min(0.85)*smooth(0.00001,0.00015,remaining)
}

fn exposed_intro(left: &[f32], harmony: &[f32], rate: u32, channels: usize) -> f32 {
    let count = (rate as usize * 3 / 2 * channels).min(left.len()).min(harmony.len());
    let rms = |data: &[f32]| {
        (data[..count].iter().map(|x| x * x).sum::<f32>() / count.max(1) as f32).sqrt()
    };
    let bed = rms(left);
    let note = rms(harmony);
    let space = 1.0 - smooth(0.006, 0.020, bed);
    let audible = smooth(0.002, 0.010, note);
    space * audible * (0.008 / note.max(0.001)).min(0.7)
}

fn soft_opening(deck: Deck<'_>, rate: u32, channels: usize, length: f32) -> f32 {
    if deck.bass.is_none() {return 0.0;}
    let hop = rate as usize / 5 * channels;
    let n = ((length*rate as f32) as usize*channels).min(deck.pcm.len());
    let rms = |p:&[f32]|(p.iter().map(|x|x*x).sum::<f32>()/p.len().max(1) as f32).sqrt();
    let mut music=0;
    let mut total=0;
    for (a,m) in deck.pcm[..n].chunks_exact(hop).zip(deck.harmonic[..n].chunks_exact(hop)){
        let level = rms(a);
        if level>0.095 {return 0.0;}
        if level>0.004 && rms(m)>0.68*level {music+=1;}
        total+=1;
    }
    let presence=music as f32/total.max(1) as f32;
    let level=rms(&deck.pcm[..n]);
    smooth(0.35,0.75,presence)*(1.0-smooth(0.035,0.065,level))*smooth(0.002,0.009,level)
}

fn harmonic_handoff(curve:&[(f32,f32)],anchor:f32,natural:f32,length:f32,period:f32)->(f32,f32,f32){
    let mut best=(anchor,natural,f32::INFINITY);
    for offset in [0,-1,1,-2,2]{
        let center=(anchor+offset as f32*period).clamp(length*0.21,length*0.79);
        for span in [natural,4.0*period,2.0*period,period]{
            let width=span.min(natural).min(1.98*center.min(length-center));
            let mut total=0.0;
            let mut peak=0.0_f32;
            for &(t,amount) in curve{
                let phase=smooth(center-width*0.5,center+width*0.5,t);
                let collision=amount*(phase*std::f32::consts::PI).sin().max(0.0);
                total+=collision;
                peak=peak.max(collision);
            }
            let cost=total*period*0.13+0.38*peak+0.036*(offset as f32).abs()+0.075*(natural/width).ln();
            if cost<best.2{best=(center,width,cost);}
        }
    }
    best
}

fn balance(result: &mut [f32], a: &[f32], b: &[f32], rate: u32, channels: usize, length: f32, incoming: f32) {
    let frames = (rate as usize / 20).max(1);
    let step = frames * channels;
    let hop = frames as f32 / rate as f32;
    let energy = |pcm: &[f32]| {
        let mut low = [0.0; 2];
        let alpha = 1.0 - (-std::f32::consts::TAU * 130.0 / rate as f32).exp();
        let mut sum = 0.0_f64;
        let mut values = vec![0.0];
        for block in pcm.chunks(step) {
            for (i, &v) in block.iter().enumerate() {
                let x = &mut low[i % channels];
                *x += alpha * (v - *x);
                sum += f64::from((v - *x).powi(2) + 0.20 * x.powi(2));
            }
            values.push(sum);
        }
        values
    };
    let left = energy(a);
    let right = energy(b);
    let output = energy(result);
    let power = |data: &[f64], i: usize, radius: usize| {
        let start = i.saturating_sub(radius);
        let end = (i + radius).min(data.len() - 1);
        ((data[end] - data[start]) / ((end - start) * step).max(1) as f64) as f32
    };
    let mut gains = Vec::with_capacity(output.len());
    let raw:Vec<_>=result.chunks(step).map(|p| p.iter().map(|x| x*x).sum::<f32>()/p.len() as f32).collect();
    for i in 0..output.len() {
        let t = (i as f32 * hop / length).min(1.0);
        let weight = smooth(0.10, 0.90, t);
        let b_gain = incoming + (1.0 - incoming) * smooth(0.40, 1.0, t);
        let src_a=power(&left,i,9);
        let src_b=power(&right,i,9)*b_gain*b_gain;
        let linear=src_a*(1.0-weight)+src_b*weight;
        let log_level=(src_a.max(1e-6).ln()*(1.0-weight)+src_b.max(1e-6).ln()*weight).exp();
        let target=if src_a.min(src_b)>0.00006 { 0.45*linear+0.55*log_level } else { linear };
        let actual = power(&output, i, 5);
        let correction = ((target + 0.0004) / (actual + 0.0004)).powf(0.36).clamp(0.78, 1.36);
        let mut rescue=1.0_f32;
        if i>=24 && i+24<=raw.len() && t>0.15 && t<0.85 {
            let avg=|s:&[f32]| s.iter().sum::<f32>()/s.len() as f32;
            let middle=avg(&raw[i-4..i+4]);
            let outer=avg(&raw[i-24..i-12]).min(avg(&raw[i+12..i+24]));
            if outer>0.005 && middle>0.001 {
                rescue=(outer*0.68/middle).powf(0.34).clamp(1.0,1.34);
            }
        }
        gains.push((correction*rescue).min(1.36));
    }
    let at = |i: usize| {
        let from = i.saturating_sub(3);
        let to = (i + 4).min(gains.len());
        gains[from..to].iter().sum::<f32>() / (to - from) as f32
    };
    for (i, block) in result.chunks_mut(step).enumerate() {
        let (start, end) = (at(i), at(i+1));
        for (frame, samples) in block.chunks_exact_mut(channels).enumerate() {
            let frac = frame as f32 / frames as f32;
            let t = (i as f32 + frac) * hop / length;
            let envelope = smooth(0.0, 0.16, t) * (1.0 - smooth(0.82, 1.0, t));
            let gain = 1.0 + envelope * (start + (end - start) * frac - 1.0);
            for sample in samples { *sample *= gain; }
        }
    }
}

fn percussion_break(a: Deck<'_>, b: Deck<'_>, rate: u32, channels: usize, center: f32, period: f32) -> Option<f32> {
    let step = (rate as usize / 100) * channels;
    let drums = |deck: Deck<'_>, at: usize| {
        let start = at * step;
        let bass = deck.bass.unwrap();
        (start..start + step)
            .map(|i| (deck.pcm[i] - deck.vocals[i] - bass[i] - deck.harmonic[i]).powi(2))
            .sum::<f32>()
            / step as f32
    };
    let len = a.pcm.len() / step;
    let start = ((center - period) * 100.0).max(48.0) as usize;
    let stop = (((center + period) * 100.0) as usize).min(len.saturating_sub(50));
    (start..stop)
        .filter_map(|i| {
            let level = drums(b, i);
            if level < 0.003 {
                return None;
            }
            let noise = (i - 5..i).map(|k| drums(a, k).max(drums(b, k))).fold(0.0_f32, f32::max);
            if noise > 0.00006 || drums(a, i) > 0.00025 {
                return None;
            }
            Some((
                (level / (0.00001 + noise)).sqrt() / (1.0 + (center - i as f32 * 0.01).abs()),
                (i - 2) as f32 * 0.01,
            ))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, at)| at)
}

fn arrival_support(pcm:&[f32], rate:u32, channels:usize, length:f32)->f32{
    let step = (rate as usize/20).max(1)*channels;
    let at=(length*20.0).round() as usize;
    if at<18 || pcm.len()/step<at+24 {return 0.0;}
    let first=at-18;
    let mut low=[0.0;2];
    let mut mid=[0.0;2];
    let mut upper=[0.0;2];
    let alpha=|hz:f32|1.0-(-std::f32::consts::TAU*hz/rate as f32).exp();
    let bass=alpha(135.0);
    let tangent=(std::f32::consts::PI*1900.0/rate as f32).tan();
    let air=tangent/(1.0+tangent);
    let profile:Vec<_>=pcm[first*step..].chunks_exact(step).map(|p|{
        let mut power=[0.0;3];
        for (i,&v) in p.iter().enumerate(){
            let ch=i%channels;
            low[ch]+=bass*(v-low[ch]);
            let highpass=|input:f32,state:&mut f32| {
                let delta=air*(input-*state);
                let out=input-*state-delta;
                *state+=2.0*delta;
                out
            };
            power[0]+=v*v;
            power[1]+=low[ch]*low[ch];
            let high=highpass(v,&mut mid[ch]);
            power[2]+=highpass(high,&mut upper[ch]).powi(2);
        }
        power.map(|x|x/step as f32)
    }).collect();
    let mut best=0.0_f32;
    for i in 12..profile.len().saturating_sub(21).min(68){
        let avg=|s:&[[f32;3]],j:usize|s.iter().map(|v|v[j]).sum::<f32>()/s.len() as f32;
        let before=&profile[i-12..i];
        let attack=&profile[i..i+10];
        let after=&profile[i+10..i+21];
        let level=avg(attack,0);
        let rise=10.0*((level+0.00001)/(avg(before,0)+0.00001)).log10();
        let impact=avg(attack,1).min(avg(after,1));
        let sheen=avg(attack,2).min(avg(after,2));
        let sustain=avg(after,0).min(level);
        let weight=smooth(2.5,6.0,rise)*smooth(0.003,0.014,sustain)
            *smooth(0.0002,0.002,impact)*smooth(0.00001,0.00015,sheen)
            *smooth(0.002,0.012,sheen/(sustain+0.000001));
        best=best.max(weight);
    }
    best
}

pub(super) fn smooth_entry(samples: &mut [f32], incoming: &[f32], rate: u32, channels: usize, length: f32) {
    let step = (rate as usize / 20).max(1) * channels;
    let powers: Vec<f32> = samples
        .chunks(step)
        .map(|p| p.iter().map(|x| x * x).sum::<f32>() / p.len() as f32)
        .collect();
    if powers.len() < 30 {
        return;
    }
    let db = |from: usize, to: usize| {
        let p = &powers[from..to.min(powers.len())];
        10.0 * (p.iter().sum::<f32>() / p.len() as f32 + 0.00001).log10()
    };
    let percussion = arrival_support(samples,rate,channels,length);
    let initial = db(0, 20);
    let finish = db(powers.len() - 24, powers.len());
    let last = powers.len() - 1;
    let mut gain: Vec<_> = (0..=last)
        .map(|i| {
            let t = i as f32 / 20.0;
            let local = db(i.saturating_sub(4), i + 5);
            let surround = db(i.saturating_sub(21), i + 22);
            let ramp = initial + (finish - initial) * smooth(0.0, length + 1.6, t);
            let difference = (ramp - local).clamp(-8.0, 8.0);
            let near=db(i.saturating_sub(9),i+10);
            let sustain=(near-local).clamp(-4.0,4.0);
            let amount=0.46*(surround-local).clamp(-8.0,8.0)+0.38*difference+0.28*sustain;
            let floor = smooth(-52.0, -34.0, local);
            let dry = smooth((length-1.6).max(0.0),length+1.35,t);
            let release = 1.0-dry*(1.0-percussion);
            let weight = smooth(0.0, 0.65, t) * release.min(smooth(0.0, 2.4, (last - i) as f32 / 20.0));
            amount.clamp(-4.0, 5.0) * weight * floor
        })
        .collect();
    contour::preserve(incoming, samples, step, &mut gain);
    for _ in 0..2 {
        let mut previous = gain[0];
        for i in 1..last {
            let value = gain[i];
            gain[i] = (previous + 2.0 * value + gain[i + 1]) * 0.25;
            previous = value;
        }
    }
    for (i, p) in samples.chunks_mut(step).enumerate() {
        let a = 10.0_f32.powf(gain[i] / 20.0);
        let b = 10.0_f32.powf(gain[(i + 1).min(last)] / 20.0);
        for (j, frame) in p.chunks_exact_mut(channels).enumerate() {
            let level = a + (b - a) * (j * channels) as f32 / step as f32;
            for x in frame {
                *x *= level;
            }
        }
    }
}

pub(super) fn rejoin(pcm:&mut [f32], tail:&[f32], rate:u32, channels:usize) {
    let count=(rate as usize/4).min(tail.len()/channels/3);
    if count<2 || pcm.len()<tail.len() {return;}
    let offset=pcm.len()-count*channels;
    let original=&tail[tail.len()-count*channels..];
    for (i,(frame,source)) in pcm[offset..].chunks_exact_mut(channels)
        .zip(original.chunks_exact(channels)).enumerate() {
        let dry=smooth(0.0,(count-1) as f32,i as f32);
        for (x,y) in frame.iter_mut().zip(source) {*x=*x*(1.0-dry)+*y*dry;}
    }
}

pub(super) fn exit_risk(samples: &[f32], rate: u32, channels: usize, length: f32) -> f32 {
    let step = (rate as usize / 20).max(1) * channels;
    let start = ((length - 2.0).max(0.0) * rate as f32) as usize * channels;
    let envelope: Vec<_> = samples[start..]
        .chunks_exact(step)
        .take(75)
        .map(|x| x.iter().map(|v| v * v).sum::<f32>() / step as f32)
        .collect();
    envelope
        .windows(16)
        .map(|p| {
            let left = p[..8].iter().sum::<f32>();
            let right = p[8..].iter().sum::<f32>();
            let jump = (10.0 * ((left + 0.002) / (right + 0.002)).log10()).abs();
            (jump - 4.0).max(0.0).powi(2) * 0.012
        })
        .fold(0.0, f32::max)
}

impl Bridge {
    pub(super) fn beat_at(self, step: i32) -> f32 {
        let offset = step as f32 * self.period;
        self.tempo.map_or(self.cut + offset, |curve| {
            curve.output_time(curve.media_time(self.cut) + offset)
        })
    }

    pub fn render(self, a: &[f32], b: &[f32], vocals: (&[f32],&[f32]), beds: (&[f32],&[f32]), rate: u32, channels: usize) -> Result<(Vec<f32>,Style),String> {
        let left=Deck { bass:None,pcm:a,vocals:vocals.0,harmonic:beds.0 };
        let right=Deck { bass:None,pcm:b,vocals:vocals.1,harmonic:beds.1 };
        self.render_decks(left,right,rate,channels,&Audition::default()).map(|(pcm,style,_)|(pcm,style))
    }

    fn render_decks(self,left:Deck<'_>,right:Deck<'_>,rate:u32,channels:usize,scene:&Audition<'_>) -> Result<(Vec<f32>,Style,f32),String> {
        let (a,b)=(left.pcm,right.pcm);
        let vocals=(left.vocals,right.vocals);
        let beds=(left.harmonic,right.harmonic);
        if a.is_empty() || rate == 0 || !(1..=2).contains(&channels) || self.length <= 0.0 { return Err("Неверные параметры сведения".into()); }
        if [b.len(),vocals.0.len(),vocals.1.len(),beds.0.len(),beds.1.len()].iter().any(|&n| n != a.len()) || !a.len().is_multiple_of(channels) {
            return Err("Несовместимые слои сведения".into());
        }
        if [left.bass,right.bass].into_iter().flatten().any(|x|x.len()!=a.len()) { return Err("Неверная длина баса".into()); }
        use super::arrangement::Release;
        let release = scene.vocal_entry.map(|t| pickup_release(vocals.0,vocals.1,t,rate,channels)).or(match scene.exchange {
            Some(Exchange::Underlay{release,..}|Exchange::Response{release,..})=>Some(Release::Entry(release)),
            _=>None,
        });
        let release = release.or_else(|| {
            scene.voice_cut.map(|cut| Release::Handover { at: cut.at, width: cut.width })
        });
        let mut mix=self.arrange_at(left,right,rate,channels,release);
        let room = scene.vocal_entry.filter(|&t| t < 0.12)
            .and_then(|_| room_release(a, rate, channels));
        let mut sweep=exchange::Sweep::default();
        let mut arrival=None;
        if left.bass.is_some() && self.length>3.0 {
            let step=rate as usize*channels/10;
            let powers:Vec<_>=b.chunks_exact(step).map(|p|p.iter().map(|x|x*x).sum::<f32>()/step as f32).collect();
            let entrance=powers.windows(8).enumerate().filter_map(|(i,w)| {
                let t=(i+4) as f32*0.1;
                let l=w[..4].iter().sum::<f32>()/4.0;
                let r=w[4..].iter().sum::<f32>()/4.0;
                let contrast=(r+0.00002)/(l+0.00002);
                (t>self.length*0.52 && t<self.length-0.18 && contrast>5.0 && r>0.00022)
                    .then_some((contrast,t))
            }).max_by(|a,b|a.0.total_cmp(&b.0));
            if let Some((_,at))=entrance {
                arrival=Some(at);
                let i=(at*10.0).round() as usize;
                let early=powers[..i-4].iter().sum::<f32>()/(i-4) as f32;
                let attack=powers[i..i+4].iter().sum::<f32>()/4.0;
                if early<0.24*attack{
                let handoff=(at-0.18).min(self.length-0.44);
                mix.bass_center=handoff;
                mix.bass_width=(self.period*1.5).clamp(0.48,0.84);
                mix.drum_center=handoff-0.15;
                mix.drum_width=(self.period*2.4).clamp(0.70,1.12);
                }
            }
        }
        if left.bass.is_some() && !self.locked && self.style==Style::BassSwap {
            if let Some(at)=percussion_break(left,right,rate,channels,mix.drum_center,self.period) {
                mix.drum_center=at;
                mix.drum_width=0.018;
                mix.bass_center=at;
                mix.bass_width=(self.period*1.35).clamp(0.48,0.94);
                mix.echo=0.026;
            }
        }
        if let Some(exchange)=scene.exchange {exchange.apply(&mut mix,self.period);}
        if let Some(onset)=scene.vocal_entry {
            mix.voice_fade=mix.voice_fade.min((onset*0.64).clamp(0.045,0.42));
        }
        if scene.extend_drums {
            mix.drum_width=scene.groove.width;
            mix.drum_center=scene.groove.end-mix.drum_width*0.5;
        }
        if let Some((at, width)) = scene.drum_transfer {
            mix.drum_center = at;
            mix.drum_width = width;
        }
        if let (Some(left), Some(right)) = (super::meter::measure(a,rate,channels),super::meter::measure(b,rate,channels)) {
            let reserve = (left.spread.max(right.spread)*0.12).clamp(0.0,1.5);
            let cap=if right.integrated < left.integrated-6.0 { 6.0-reserve } else { 4.0-reserve };
            let gain = (left.integrated - right.integrated).clamp(-cap,cap);
            mix.gain = 10.0_f32.powf(gain / 20.0);
        }
        #[cfg(test)]
        println!("arrangement {mix:?}");
        let alpha = |hz: f32| 1.0-(-std::f32::consts::TAU*hz/rate as f32).exp();
        let bass_alpha = alpha(160.0);
        let presence = alpha(3300.0);
        let memory = alpha(4.0);
        let carry=if left.bass.is_some() && self.length>=3.0 {
            let energy=|pcm:&[f32]|pcm.iter().map(|x|x*x).sum::<f32>()/pcm.len().max(1) as f32;
            let from=((self.length*rate as f32*0.4) as usize*channels).min(a.len());
            let to=((self.length*rate as f32*0.87) as usize*channels).min(a.len());
            let contrast=10.0*((energy(&a[from..to])+0.00001)/(energy(&b[from..to])+0.00001)).log10();
            smooth(5.0,16.0,contrast)
        } else { 0.0 };
        let pickup = if right.bass.is_some() {
            exposed_intro(a, right.harmonic, rate, channels)
        } else { 0.0 };
        let delicate=soft_opening(right,rate,channels,self.length);
        let mut mask = Mask::default();
        let mut bass_a = [0.0;2];
        let mut bass_b = [0.0;2];
        let mut harmonic_bass_a = [0.0;2];
        let mut harmonic_bass_b = [0.0;2];
        let mut echo = vec![0.0; a.len()];
        let delays = [0.0297,0.0371,0.0411,0.0437];
        let mut reverb: Vec<Vec<f32>> = delays.iter().map(|delay| vec![0.0;(rate as f32*delay).round().max(1.0) as usize*channels]).collect();
        let mut positions = [0;4];
        let mut filtered_a = [0.0;2];
        let delay=self.period*0.5;
        let taps=self.tempo.map(|curve| {
            (0..=((a.len()/channels).div_ceil(128))).map(|k| {
                let t=(k*128) as f32/rate as f32;
                let media=curve.media_time(t)-delay;
                if media<0.0 {media/curve.ratio} else {curve.output_time(media)}
            }).collect::<Vec<_>>()
        });
        let tension = scene.tension;
        let local = tension.iter().filter(|(at,_)| (*at - mix.bass_center).abs() < 2.0*self.period)
            .map(|&(_,v)|v).fold(0.0, f32::max);
        let strong = self.clash && (tension.is_empty() || local > 0.26);
        let anchor=if strong {
            mix.bass_center.clamp(mix.voice_out.min(mix.voice_in),mix.voice_in.max(mix.voice_out))
                .clamp(self.length*0.22,self.length*0.78)
        } else {self.length*0.5};
        let (anchor,narrow) = if left.bass.is_some() && right.bass.is_some() && !strong {
            let ratio = |d:Deck<'_>| {
                let power=|p:&[f32]|p.iter().step_by(9).map(|x|x*x).sum::<f32>();
                power(d.vocals)/(power(d.pcm)+0.001)
            };
            let x=ratio(left);
            let y=ratio(right);
            let sparse = |d:Deck<'_>| {
                let bed = d.harmonic.iter().step_by(9).map(|x|x*x).sum::<f32>();
                let total = d.pcm.iter().step_by(9).map(|x|x*x).sum::<f32>();
                bed > total * 0.58 && total < 0.004 * (d.pcm.len()/9) as f32
            };
            let t=if x<0.025 && y>0.08 && mix.voice_in<0.32*self.length && !sparse(left) {
                mix.voice_in+1.25*self.period
            } else if y<0.025 && x>0.08 && mix.voice_out>0.68*self.length && !sparse(right) {
                mix.voice_out-1.25*self.period
            } else {anchor};
            (t.clamp(self.length*0.21,self.length*0.79),t!=anchor)
        }else{(anchor,false)};
        let natural=if strong {
            let beats = if mix.filter {3.0} else {2.0};
            (self.period*beats).clamp(0.52,self.length*0.42)
        }else if narrow {
            (4.0*self.period).min(self.length*0.65)
        }else{self.length*0.94};
        let (center, initial_width, planned_loss) = harmonic_handoff(tension,anchor,natural,self.length,self.period);
        let harmonic_width = if scene.widen {
            initial_width.max((self.period * 5.0).clamp(1.6, 3.2).min(1.86 * center.min(self.length-center)))
        } else { initial_width };
        let harmonic_loss = if left.bass.is_some() && right.bass.is_some() {
            0.036 * (anchor-center).abs() / self.period.max(0.1)
        } else { planned_loss };
        let support=arrival.map_or(0.0,|at|pickup_support(a,b,rate,channels,at));
        let hold=arrival.map_or(0.52,|at|((at-1.6)/self.length).clamp(0.52,0.82));
        let end=arrival.map_or(0.99,|at|((at+0.48)/self.length).clamp(hold+0.10,0.99));
        let mut result = Vec::with_capacity(a.len());
        let mut masking = 0.0_f32;
        let mut worst_masking = 0.0_f32;
        let mut windows = 0;
        for frame in 0..a.len()/channels {
            let time = frame as f32/rate as f32;
            let t = time/self.length;
            let fade = |center: f32, width: f32| smooth(center - width * 0.5, center + width * 0.5, time);
            let power = |value: f32| {
                let (enter, leave) = (value * std::f32::consts::FRAC_PI_2).sin_cos();
                (leave, enter)
            };
            let (drum_a, drum_b) = power(fade(mix.drum_center, mix.drum_width));
            let underlay=arrival.map_or(0.0,|at|support*smooth(0.0,0.21,t)
                *(1.0-smooth(at-0.40,at+0.36,time))*(1.0-smooth(0.92,1.0,t)));
            let sustain=carry*(1.0-smooth(hold,end,t));
            let drum_a=drum_a.max((0.36*sustain).max(0.42*underlay)*(1.0-drum_b*0.75));
            let (bass_out, bass_in) = power(fade(mix.bass_center, mix.bass_width));
            let (bass_out,bass_in) = mask.gains(bass_out,bass_in);
            let mut covariance = [0.0;3];
            let mut upper = [0.0;2];
            let mut voices = [0.0;2];
            let main = smooth(0.0,1.0,t);
            let finish = smooth(0.78,1.0,t);
            let gain_b = mix.gain + (1.0 - mix.gain) * smooth(0.40, 1.0, t);
            let voice_a = 1.0 - fade(mix.voice_out - mix.voice_fade * 0.08, mix.voice_fade);
            let voice_a = room.map_or(voice_a, |span| voice_a.max(1.0 - smooth(0.0, span, time)));
            let voice_b = fade(mix.voice_in + mix.voice_fade * 0.08, mix.voice_fade);
            let (harmonic_a, harmonic_b) = power(fade(center, harmonic_width));
            let (harmonic_a,harmonic_b)=if strong && !mix.filter {
                let isolation=0.30*local.max(0.45)*(2.0*harmonic_a*harmonic_b).min(1.0);
                (harmonic_a*(1.0-isolation),harmonic_b*(1.0-isolation))
            } else { (harmonic_a,harmonic_b) };
            let early = pickup * smooth(0.0, 0.12, time);
            let opening=if delicate>0.0 {
                let left_tone = mask.music/(mask.music+0.0016);
                let space = 1.0-0.8*left_tone;
                let target = 0.72*delicate*space*smooth(0.0,1.25,time);
                target*(1.0-0.45*local)
            }else{0.0};
            let harmonic_b = harmonic_b.max(early).max(opening);
            let bed=if self.clash {
                arrival.map_or(0.0,|at|0.18*(1.0-smooth(at-0.9,at+0.18,time)))
            }else{0.45};
            let harmonic_a=harmonic_a.max(bed*sustain).max(underlay);
            let (harmonic_a, harmonic_b, drum_a, bass_out) = if let Some(guide) = scene.backing {
                let (leave, enter, drum) = guide.gains(time);
                (
                    harmonic_a.min(leave),
                    harmonic_b.max(enter),
                    if scene.extend_drums {
                        drum_a * guide.duck(time)
                    } else {
                        drum_a.max(drum)
                    },
                    bass_out.min(0.25 + 0.75 * leave),
                )
            } else {
                (harmonic_a, harmonic_b, drum_a, bass_out)
            };
            if frame%512 == 0 && t<1.0 {
                let exposure=scene.voices.risk(frame,voice_b*harmonic_a,voice_a*harmonic_b);
                worst_masking=worst_masking.max(exposure);
                masking+=exposure;
                windows+=1;
            }
            let filter_alpha = alpha((18_000.0*0.055_f32.powf(main)).min(rate as f32*0.4));
            let delayed=taps.as_ref().map_or(time-delay,|v| {
                let k=frame/128;
                v[k]+(v[k+1]-v[k])*(frame%128) as f32/128.0
            });
            let cursor = delayed * rate as f32;
            let send = smooth(mix.voice_out - self.period * 1.5, mix.voice_out, time)
                * (1.0 - smooth(mix.voice_in, mix.voice_in + self.period, time));
            if let Some(Exchange::Sweep{down})=scene.exchange {
                sweep.set(time,down,self.period,self.length,rate);
            }
            let wet_gain = (mix.echo + 0.10 * send) * smooth(0.0,0.25,t) * (1.0-finish);
            for ch in 0..channels {
                let i = frame*channels+ch;
                let x = a[i]-vocals.0[i];
                let y = b[i]-vocals.1[i];
                bass_a[ch] += bass_alpha*(x-bass_a[ch]);
                bass_b[ch] += bass_alpha*(y-bass_b[ch]);
                harmonic_bass_a[ch] += bass_alpha*(beds.0[i]-harmonic_bass_a[ch]);
                harmonic_bass_b[ch] += bass_alpha*(beds.1[i]-harmonic_bass_b[ch]);
                if let Some(bass)=left.bass { bass_a[ch]=bass[i]; harmonic_bass_a[ch]=0.0; }
                if let Some(bass)=right.bass { bass_b[ch]=bass[i]; harmonic_bass_b[ch]=0.0; }
                covariance[0] += bass_a[ch]*bass_a[ch];
                covariance[1] += bass_b[ch]*bass_b[ch];
                covariance[2] += bass_a[ch]*bass_b[ch];
                voices[0] += (vocals.0[i]*voice_a).powi(2);
                voices[1] += (vocals.1[i]*voice_b).powi(2);
                let mut ha = beds.0[i]-harmonic_bass_a[ch];
                let mut hb = beds.1[i]-harmonic_bass_b[ch];
                let drums_a = x-bass_a[ch]-ha;
                let drums_b = y-bass_b[ch]-hb;
                let mut shade = |deck: usize, h: f32, opposite: f32| {
                    let mid = &mut mask.split[deck][ch];
                    *mid += presence*(h-*mid);
                    let air = h-*mid;
                    upper[deck] += air*air;
                    let voice = mask.voice[1-deck];
                    let busy = mask.air[1-deck];
                    let lead = if deck==0 { voice_b } else { voice_a };
                    let depth = voice/(voice+0.0009);
                    let mask = if left.bass.is_some() && right.bass.is_some() {
                        0.095*depth*lead
                    } else {0.24*voice/(voice+0.0016)*opposite};
                    h - *mid*mask - air*(0.18*busy/(busy+0.00025))*opposite
                        - scene.voices.correction(deck,i)*lead
                };
                ha = shade(0,ha,harmonic_b);
                hb = shade(1,hb,harmonic_a);
                let at = cursor as usize * channels + ch;
                let repeated = if delayed >= 0.0 && at + channels < i {
                    echo[at] + (echo[at+channels] - echo[at]) * cursor.fract()
                } else { 0.0 };
                echo[i] = ha * (1.0-main) + 0.64 * send * vocals.0[i] * voice_a + repeated * 0.32;
                filtered_a[ch] += filter_alpha*(ha-filtered_a[ch]);
                let h_out = if mix.filter { ha+(filtered_a[ch]-ha)*main } else { ha };
                let mut wet = 0.0;
                for (n,line) in reverb.iter_mut().enumerate() {
                    let at = (positions[n]+ch)%line.len();
                    wet += line[at]*0.25;
                    line[at] = h_out*(1.0-main)*0.28+line[at]*0.82;
                }
                let sample = if time >= self.length { b[i] } else {
                    let out=drums_a*drum_a+h_out*harmonic_a+bass_a[ch]*bass_out+vocals.0[i]*voice_a;
                    let incoming=gain_b*(drums_b*drum_b+hb*harmonic_b+bass_b[ch]*bass_in+vocals.1[i]*voice_b);
                    let dry=if matches!(scene.exchange,Some(Exchange::Sweep{..})) {
                        sweep.process(out,incoming,ch)
                    }else{out+incoming};
                    let high = scene.cymbals.as_ref().map_or(0.0, |bands| {
                        bands.blend(i, (drum_a, drum_b), gain_b, scene.treble_mix)
                    });
                    dry + high + (repeated+wet*0.7)*wet_gain
                };
                if !sample.is_finite() { return Err("Некорректный звук сведения".into()); }
                result.push(sample);
            }
            let update = |s: &mut f32,v: f32| *s+=memory*(v/channels as f32-*s);
            if delicate>0.0 {
                let from = frame*channels;
                update(&mut mask.music, beds.0[from..from+channels].iter().map(|x|x*x).sum::<f32>()*harmonic_a*harmonic_a);
            }
            for (x,y) in mask.low.iter_mut().zip(covariance) { update(x,y); }
            for (x,y) in mask.voice.iter_mut().zip(voices) { update(x,y); }
            for (x,y) in mask.air.iter_mut().zip(upper) { update(x,y); }
            for (n,line) in reverb.iter().enumerate() { positions[n] = (positions[n]+channels)%line.len(); }
        }
        if a.iter().any(|x| x.abs() > 0.01) && b.iter().any(|x| x.abs() > 0.01) {
            balance(&mut result, a, b, rate, channels, self.length, mix.gain);
        }
        let clarity = 0.52*masking/windows.max(1) as f32 + 0.14*worst_masking;
        let boundary = scene.boundary_loss(mix.drum_center, mix.bass_center, self.period)+clarity;
        Ok((result, mix.style, mix.conflict(left,right,rate,channels,strong)+harmonic_loss+boundary))
    }
}

impl Bridge {
    fn percussion_fill(self, source: Deck<'_>, mix: &mut [f32], rate: u32, channels: usize) -> bool {
        if !self.locked || self.length < self.period*8.0 { return false; }
        let pulse = if self.period>0.80 { self.period*0.5 } else { self.period };
        let bounds = |k:i32| {
            let offset = k as f32*pulse;
            let at=self.tempo.map_or(self.cut+offset,|curve|curve.output_time(curve.media_time(self.cut)+offset));
            (at*rate as f32).round() as usize
        };
        let energy = |pcm:&[f32]| pcm.iter().map(|x| x*x).sum::<f32>()/pcm.len().max(1) as f32;
        let mut best = 0.0;
        let mut selected = None;
        let local = |start:usize,end:usize| energy(&mix[start*channels..end*channels]);
        for k in -6..=6 {
            let (start,end) = (bounds(k),bounds(k+2));
            if start < (rate as f32*self.length*0.22) as usize || end > (rate as f32*self.length*0.88) as usize || end<=start { continue; }
            let deficit = local(start,end);
            let width=(end-start)/2;
            let before=local(start.saturating_sub(width),start);
            let after=local(end,(end+width).min(mix.len()/channels));
            if deficit > 0.62*before.min(after) { continue; }
            for offset in [2,4,6] {
                let (from,to)=(bounds(k-offset),bounds(k-offset+2));
                if from==0 || to<=from || (to-from).abs_diff(end-start)>(end-start)/12 { continue; }
                let span = from*channels..to*channels;
                let total = energy(&source.pcm[span.clone()]);
                if total < 0.0025 || deficit > total*0.45 || energy(&source.vocals[span.clone()])>0.045*total { continue; }
                let strength = span.clone().map(|i| (source.pcm[i]-source.vocals[i]-source.harmonic[i]-source.bass.map_or(0.0,|x|x[i])).powi(2)).sum::<f32>()/span.len() as f32;
                if strength<0.24*total { continue; }
                let score = strength*(1.0-deficit/total);
                if score>best {
                    best=score;
                    let level = ((0.60*total-deficit)/strength).sqrt().min(0.66);
                    selected=Some((k,offset,level));
                }
            }
        }
        let Some((k,offset,level))=selected else { return false };
        let (start,end)=(bounds(k),bounds(k+2));
        for frame in start..end {
            let t=frame as f32/rate as f32;
            let lag=pulse*offset as f32;
            let src=self.tempo.map_or(t-lag,|curve|curve.output_time(curve.media_time(t)-lag))*rate as f32;
            let j=src as usize;
            if j+1>=start { continue; }
            let envelope = smooth(0.0,0.008,t-start as f32/rate as f32)*smooth(0.0,0.080,end as f32/rate as f32-t);
            let drum = |i:usize| source.pcm[i]-source.vocals[i]-source.harmonic[i]-source.bass.map_or(0.0,|x|x[i]);
            for ch in 0..channels {
                let i=j*channels+ch;
                let value=drum(i)+(drum(i+channels)-drum(i))*src.fract();
                mix[frame*channels+ch] += level*envelope*value;
            }
        }
        true
    }
}

fn penalty(pcm: &[f32], rate: u32, channels: usize, left: &super::meter::Loudness, right: &super::meter::Loudness, balance: &super::listening::Balance) -> f32 {
    let Some(measured) = super::meter::measure(pcm,rate,channels) else { return 1000.0 };
    let n = measured.blocks.len();
    let envelope=super::listening::envelope_loss(left,right,&measured,balance);
    let peak_cost = pcm.chunks((rate as usize/40)*channels).map(|p| {
        let peak = p.iter().map(|x| x.abs()).fold(0.0_f32,f32::max);
        (peak-super::advanced::PEAK_CEILING).max(0.0).powi(2)
    }).sum::<f32>();
    let band:Vec<_>=pcm.chunks_exact((rate as usize/10)*channels).map(|p| {
        p.iter().map(|x| x*x).sum::<f32>()/p.len() as f32
    }).collect();
    let mut dip=0.0_f32;
    for bins in [5,10,15] {
        for span in band.windows(12+bins) {
            let reference=span[..6].iter().sum::<f32>().min(span[6+bins..].iter().sum::<f32>())/6.0;
            let inside=span[6..6+bins].iter().sum::<f32>()/bins as f32;
            let loss=10.0*((reference+0.0004)/(inside+0.0004)).log10();
            dip=dip.max((loss-2.5).max(0.0));
        }
    }
    let shock=band.windows(10).map(|p| {
        let a=p[..5].iter().sum::<f32>();
        let b=p[5..].iter().sum::<f32>();
        (10.0*((a+0.001)/(b+0.001)).log10().abs()-3.0).max(0.0)
    }).fold(0.0_f32,f32::max);
    envelope+peak_cost*1.6/n.max(1) as f32+0.015*dip*dip+0.007*shock*shock
}

#[derive(Default)]
pub(super) struct Audition<'a> {
    pub(super) voices: clarity::Voices,
    pub(super) voice_cut: Option<handover::Cut>,
    pub(super) groove: groove::Groove,
    pub(super) extend_drums: bool,
    pub(super) drum_transfer: Option<(f32, f32)>,
    pub(super) cymbals: Option<groove::Cymbals>,
    pub(super) treble_mix: f32,
    pub(super) backing: Option<relay::Backing>,
    pub(super) widen: bool,
    pub(super) exchange: Option<Exchange>,
    pub(super) incoming: Option<Tempo>,
    pub(super) vocal_entry: Option<f32>,
    pub(super) preceding: Option<&'a dyn Fn() -> f32>,
    pub tension: &'a [(f32, f32)],
    pub meter: usize,
    pub phrases: &'a [(f32, f32)],
    pub tail: &'a [f32],
}

impl Audition<'_> {
    fn boundary_loss(&self, drums: f32, bass: f32, period: f32) -> f32 {
        let fit = |t: f32| self.phrases.iter().map(|&(at, strength)| {
            let distance = (at - t) / period.max(0.25);
            strength / (1.0 + distance * distance)
        }).fold(0.0, f32::max);
        let peak = self.phrases.iter().map(|x| x.1).fold(0.0, f32::max);
        0.20 * (peak - 0.60 * fit(drums) - 0.40 * fit(bass))
    }
}

impl Bridge {
    pub fn select(self, left: Deck<'_>, right: Deck<'_>, rate: u32, channels: usize, mut scene: Audition<'_>, active: &impl Fn() -> bool) -> Result<(Vec<f32>,Style,f32),String> {
        let a = left.pcm;
        let b = right.pcm;
        if left.bass.is_some() && right.bass.is_some() {
            scene.groove=groove::Groove::analyze(left,right,self,rate,channels);
            scene.voices=clarity::Voices::analyse(left,right,rate,channels,active)?;
        }
        let front = scene.preceding.and_then(|prior| {
            handover::LeadIn::analyze(left, right, rate, channels, prior, self.period)
        });
        let spectra = scene.voices.take_exposure(left, right, rate, channels);
        let roughness = |pcm:&[f32]| spectra[0].loss([left,right],pcm) + spectra[1].loss([right,left],pcm);
        let bed=bed::Bed::analyze(left,right,self,rate,channels);
        let bass_line=bed::BassLine::analyze(left,right,self,rate,channels);
        let doubles = groove::Doubles::analyze(left, right, self, rate, channels);
        let cadence = groove::Cadence::analyze(left, right, self, rate, channels);
        let rhythm = |pcm: &[f32]| doubles.loss(pcm) + cadence.loss(pcm);
        let pickups = [
            bed::Pickup::analyze(left, right, self, rate, channels),
            bed::Pickup::accents(left, right, self, rate, channels),
            bed::Pickup::swell(left, right, self, rate, channels),
        ];
        let chord=bed::Pickup::chord(left,right,self,rate,channels);
        let harmony = overlap::Overlap::analyze(left, right, rate, channels, scene.tension);
        let motif = if self.clash && scene.tension.is_empty() {
            None
        } else {
            motif::Motif::analyze(left, right, rate, channels, self.length, scene.tension)
        };
        let ramp = relay::PulseRamp::analyze(left, right, self, rate, channels);
        let prelude = motif::Prelude::analyze(left, right, rate, channels, scene.tension);
        let bass_lead = motif::Motif::solo_bass(left, right, rate, channels, self.length, scene.tension);
        let mut lines = diction::Lines::analyze(left,right,rate,channels,self.period,[self.tempo,scene.incoming]);
        let reference = super::listening::Reference::new(a,b,rate,channels).with_tail(b,scene.tail);
        let levels = super::meter::measure(a,rate,channels).zip(super::meter::measure(b,rate,channels));
        let exchanges=if scene.vocal_entry.is_some(){ Vec::new() }else{ Exchange::choices(left,right,self,rate,channels) };
        if let Some(&Exchange::Response {down, release})=exchanges.iter().find(|e|matches!(e,Exchange::Response{..})) {
            lines.protect_phrase(down,release);
        }
        let solo = if scene.vocal_entry.is_none() && !exchanges.iter().any(|e| matches!(e, Exchange::Response{..})) {
            handover::final_solo(left, right, rate, channels, self.length)
        } else {
            None
        };
        if let Some((from, cut)) = solo {
            lines.protect_phrase(from, cut.at);
        }
        let break_cut = if scene.vocal_entry.is_none() && active() {
            exchange::break_cut(left, right, self, rate, channels)
        } else {
            None
        };
        let attack = break_cut.as_ref().map(|(_, at)| *at);
        let early = if scene.vocal_entry.is_none() {
            relay::Backing::analyze(left, right, self, rate, channels)
        } else {
            None
        };
        let sustained = early.filter(|_| scene.groove.end > 0.0)
            .map(|guide| guide.extended(self, scene.groove.end, scene.groove.width));
        let backing = sustained.or(early);
        let listen = |mut pcm: Vec<f32>| {
            pcm.extend_from_slice(scene.tail);
            smooth_entry(&mut pcm,b,rate,channels,self.length);
            let block = (rate as usize/40).max(1)*channels;
            let peak_load = pcm[..a.len()].chunks(block).map(|p| {
                let peak = p.iter().map(|x|x.abs()).fold(0.0, f32::max);
                (peak - super::advanced::PEAK_CEILING).max(0.0).powi(2)
            }).sum::<f32>() * 0.4 * block as f32 / a.len() as f32;
            super::advanced::limit(&mut pcm,rate,channels);
            rejoin(&mut pcm, scene.tail, rate, channels);
            let mix = &pcm[..a.len()];
            let balance = reference.balance(mix);
            let energy = levels.as_ref().map_or(0.0, |(l,r)| penalty(mix,rate,channels,l,r,&balance));
            let pickup=exchanges.iter().map(|x|x.pickup_loss(right,mix,rate,channels)).sum::<f32>();
            let (clash, abrupt) = harmony.loss(left, right, mix);
            let score = front.as_ref().map_or(0.0,|lead| lead.loss(mix))
                + rhythm(mix) + roughness(mix) + energy + peak_load + pickup + clash + 0.30 * abrupt + reference.cost(&pcm,&balance) + scene.groove.loss(mix) + lines.loss(left,right,mix)
                + backing.map_or(0.0, |guide| 0.45 * guide.loss(left, right, mix, rate, channels))
                + bed.as_ref().map_or(0.0,|bed|bed.loss(mix))
                + bass_line.as_ref().map_or(0.0,|line|line.loss(mix))
                + attack.map_or(0.0, |at| exchange::attack_loss(a, b, mix, at, rate, channels))
                + pickups.iter().flatten().map(|p| p.loss(mix)).sum::<f32>()
                + chord.as_ref().map_or(0.0,|(guide,_)|guide.loss(mix))
                + bass_lead.as_ref().map_or(0.0, |m| m.loss(mix))
                + ramp.as_ref().map_or(0.0, |p| p.loss(mix))
                + prelude.as_ref().map_or(0.0, |p| p.loss(left, right, mix))
                + motif.as_ref().map_or(0.0, |m| m.loss(mix));
            (pcm,score)
        };
        let mut best = None;
        let mut cost = f32::INFINITY;
        let range = |step| self.beat_at(step).clamp(self.length*0.29,self.length*0.71);
        let mut options = vec![
            self,
            Self { cut:range(-2), style:Style::VocalB, width:self.width*0.78, ..self },
            Self { cut:range(2), style:Style::VocalA, width:self.width*1.18, ..self },
            Self { cut:range(0), style:if self.style==Style::FilterReverb { Style::BassSwap } else { Style::FilterReverb }, width:self.width*0.68, ..self },
        ];
        if let Some(&(cut,_)) = scene.phrases.iter().filter(|&&(t,s)| s > 0.20
            && options.iter().all(|o| (o.cut-t).abs() > 0.45*self.period))
            .max_by(|a,b| a.1.total_cmp(&b.1)) {
            options.push(Self {cut, width:self.width*0.85, ..self});
        }
        let extension = options.len();
        if scene.groove.end > 0.0 {
            options.push(self);
        }
        let base=options.len();
        options.extend(exchanges.iter().map(|exchange|Self{style:match exchange {
            Exchange::Underlay{..}|Exchange::Response{..}|Exchange::Pickup{..}=>Style::VocalA,
            Exchange::Sweep{..}=>Style::FilterReverb,
        },..self}));
        for (i,option) in options.iter().copied().enumerate() {
            scene.exchange=i.checked_sub(base).and_then(|j|exchanges.get(j).copied());
            scene.extend_drums=i==extension && i<base;
            if !active() { return Err("Подготовка сведения отменена".into()); }
            let (raw,style,conflict) = option.render_decks(left,right,rate,channels,&scene)?;
            let (pcm,measured) = listen(raw.clone());
            let score = conflict + measured + if i==0 { 0.0 } else { 0.012 };
            #[cfg(test)]
            println!("variant {i} {style:?} penalty {score:.3} percussion {} exchange {:?} timing {:.3} double {:.3}", scene.extend_drums,scene.exchange,cadence.loss(&pcm),doubles.loss(&pcm));
            if score < cost {
                best = Some((raw, pcm, style, measured, option, scene.exchange, scene.extend_drums, i));
                cost = score;
            }
        }
        let (mut raw, mut output, mut style, mut measured, mut option, exchange, extend_drums, mut index) =
            best.ok_or_else(|| "Нет корректного варианта сведения".to_string())?;
        let (clash, abrupt) = harmony.loss(left, right, &output);
        #[cfg(test)]
        println!("chord overlap {clash:.3} handoff {abrupt:.3}");
        if active() && abrupt > 0.05 {
            scene.exchange = exchange;
            scene.extend_drums = extend_drums;
            scene.widen = true;
            let (alternate, _, conflict) = option.render_decks(left,right,rate,channels,&scene)?;
            let (pcm, risk) = listen(alternate.clone());
            let total = risk + conflict + if index == 0 { 0.0 } else { 0.012 };
            let (new_clash, new_abrupt) = harmony.loss(left, right, &pcm);
            if new_abrupt < abrupt && new_clash <= clash + 0.06 && total < cost {
                #[cfg(test)]
                println!("wider blend {abrupt:.3} -> {new_abrupt:.3}, tension {clash:.3} -> {new_clash:.3}");
                cost = total;
                measured = risk;
                output = pcm;
                raw = alternate;
            } else {
                scene.widen = false;
            }
        }
        if active() && exchange.is_none() && scene.vocal_entry.is_none() {
            for guide in sustained.into_iter().chain(early) {
                let original = guide.loss(left, right, &output, rate, channels);
                if original > 0.20 {
                    if !active() { return Err("Подготовка сведения отменена".into()); }
                    let previous = scene.backing;
                    scene.exchange = None;
                    scene.extend_drums = extend_drums;
                    scene.backing = Some(guide);
                    let (alternate, kind, conflict) = option.render_decks(left, right, rate, channels, &scene)?;
                    let (pcm, risk) = listen(alternate.clone());
                    let revised = guide.loss(left, right, &pcm, rate, channels);
                    let total = conflict + risk + if index == 0 { 0.0 } else { 0.012 };
                    #[cfg(test)]
                    println!("rhythm backing {original:.3} -> {revised:.3} cost {cost:.3} -> {total:.3} extended {extend_drums}");
                    if revised + 0.09 < original && total + 0.025 < cost
                        && risk <= measured + 0.075
                        && lines.loss(left, right, &pcm) <= lines.loss(left, right, &output) + 0.01
                        && doubles.loss(&pcm) <= doubles.loss(&output) + 0.01
                    {
                        #[cfg(test)]
                        println!("rhythm backing selected");
                        cost = total;
                        measured = risk;
                        raw = alternate;
                        output = pcm;
                        style = kind;
                    } else {
                        scene.backing = previous;
                    }
                }
            }
        }
        let collisions = doubles.loss(&output);
        if active() && collisions > 0.045 && scene.backing.is_none() && exchange.is_none() && !extend_drums {
            let guide = option.arrange_at(left, right, rate, channels, None);
            if let Some(transfer) = doubles.transfer(guide.drum_center, self.period, self.length) {
                scene.exchange = exchange;
                scene.extend_drums = extend_drums;
                scene.drum_transfer = Some(transfer);
                let (alt, kind, conflict) = option.render_decks(left, right, rate, channels, &scene)?;
                let (pcm, risk) = listen(alt.clone());
                let remaining = doubles.loss(&pcm);
                let total = risk + conflict + if index == 0 { 0.0 } else { 0.012 };
                if total + 0.015 < cost && remaining + 0.035 < collisions
                    && risk - remaining <= measured - collisions + 0.045
                    && lines.loss(left, right, &pcm) <= lines.loss(left, right, &output) + 0.01
                {
                    #[cfg(test)]
                    println!("drum transfer {:.3} width {:.3} collision {collisions:.3} -> {remaining:.3}",transfer.0,transfer.1);
                    cost = total;
                    measured = risk;
                    style = kind;
                    output = pcm;
                    raw = alt;
                } else {
                    scene.drum_transfer = None;
                }
            }
        }
        if let Some(selected) = scene.drum_transfer {
            let initial = index;
            let words = lines.loss(left, right, &output);
            let overlap = doubles.loss(&output);
            let sharpness = |z: &[f32]| groove::excess_attack(a, b, z, rate, channels);
            let mut best = cost + sharpness(&output);
            let mut transfer = selected;
            let mut wide = scene.widen;
            let (harmonic, _) = harmony.loss(left, right, &output);
            for (i, &alternate) in options[..base].iter().enumerate() {
                if i == initial || i == extension { continue; }
                let center = alternate.arrange_at(left, right, rate, channels, None).drum_center;
                let Some(next) = doubles.transfer(center, self.period, self.length) else { continue; };
                if (next.0 - selected.0).abs() < 0.45 * self.period { continue; }
                if !active() { return Err("Подготовка сведения отменена".into()); }
                scene.drum_transfer = Some(next);
                scene.widen = false;
                let (alt, kind, conflict) = alternate.render_decks(left, right, rate, channels, &scene)?;
                let (pcm, risk) = listen(alt.clone());
                let remaining = doubles.loss(&pcm);
                let total = risk + conflict + if i == 0 { 0.0 } else { 0.012 };
                let score = total + sharpness(&pcm);
                #[cfg(test)]
                println!("alternate transfer {i} {:.3} risk {best:.3} -> {score:.3} overlap {remaining:.3}", next.0);
                if score + 0.012 < best && remaining <= overlap + 0.012
                    && lines.loss(left, right, &pcm) <= words + 0.01
                    && harmony.loss(left, right, &pcm).0 <= harmonic + 0.035
                {
                    best = score;
                    cost = total;
                    measured = risk;
                    style = kind;
                    option = alternate;
                    index = i;
                    output = pcm;
                    raw = alt;
                    transfer = next;
                    wide = false;
                }
            }
            scene.drum_transfer = Some(transfer);
            scene.widen = wide;
        }
        if active() && scene.backing.is_none() && exchange.is_none() && !extend_drums && scene.vocal_entry.is_none() {
            let transfers = cadence.alternatives(&output, option.cut);
            scene.exchange = exchange;
            scene.extend_drums = extend_drums;
            for transfer in transfers {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let previous = scene.drum_transfer.replace(transfer);
                let (alt, kind, conflict) = option.render_decks(left, right, rate, channels, &scene)?;
                let (pcm, risk) = listen(alt.clone());
                let total = risk + conflict + if index == 0 { 0.0 } else { 0.012 };
                let before = cadence.loss(&output);
                let after = cadence.loss(&pcm);
                let sharpness = |z: &[f32]| groove::excess_attack(a, b, z, rate, channels);
                #[cfg(test)]
                println!("pulse transfer {:.3} width {:.3} timing {before:.3} -> {after:.3} cost {cost:.3} -> {total:.3}",transfer.0,transfer.1);
                if total + sharpness(&pcm) + 0.015 < cost + sharpness(&output) && after + 0.035 < before
                    && risk - after <= measured - before + 0.055
                    && doubles.loss(&pcm) <= doubles.loss(&output) + 0.01
                    && lines.loss(left, right, &pcm) <= lines.loss(left, right, &output) + 0.01
                    && harmony.loss(left, right, &pcm).0 <= harmony.loss(left, right, &output).0 + 0.025
                {
                    #[cfg(test)]
                    println!("pulse transfer selected");
                    cost = total;
                    measured = risk;
                    style = kind;
                    output = pcm;
                    raw = alt;
                } else {
                    scene.drum_transfer = previous;
                }
            }
        }
        if active() && scene.vocal_entry.is_none() && !matches!(exchange,Some(Exchange::Response{..}|Exchange::Underlay{..})) && left.bass.is_some() && right.bass.is_some() {
            scene.exchange = exchange;
            scene.extend_drums = extend_drums;
            let guide = option.arrange_at(left,right,rate,channels,None);
            let center = 0.5*(guide.voice_out+guide.voice_in);
            let mut handovers = handover::choices(left,right,rate,channels,center,self.period);
            for breath in [lines.breath(center, self.period), lines.carry(center, self.period)].into_iter().flatten() {
                if handovers.iter().all(|c| (c.at-breath.at).abs() > 0.08) {
                    handovers.push(breath);
                }
            }
            if let Some((_, cut)) = solo.filter(|(_, c)| c.at > center + 0.12) {
                handovers.push(cut);
                #[cfg(test)]
                println!("closing solo {center:.3} -> {:.3}", cut.at);
            }
            let mut selected_cut = scene.voice_cut;
            for cut in handovers {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                scene.voice_cut=Some(cut);
                let (alt, kind, conflict)=option.render_decks(left,right,rate,channels,&scene)?;
                let (pcm,risk)=listen(alt.clone());
                let total=risk+conflict+if index==0 {0.0} else {0.012};
                if total+0.016<cost && risk<=measured+0.025 {
                    #[cfg(test)]
                    println!("phrase exit {center:.3} -> {:.3} width {:.3} cost {cost:.3} -> {total:.3}",cut.at,cut.width);
                    selected_cut = Some(cut);
                    cost=total;
                    measured=risk;
                    style=kind;
                    output=pcm;
                    raw=alt;
                }
            }
            scene.voice_cut = selected_cut;
        }
        if let Some(bands) = scene.drum_transfer.filter(|_| active() && scene.backing.is_none() && exchange.is_none() && !extend_drums)
            .and_then(|t| groove::Cymbals::analyze(left, right, option, t, rate, channels)) {
            let mut before = bands.discontinuity(&output);
            scene.cymbals = Some(bands);
            for amount in [0.55, 0.9] {
                if before < 0.01 {break;}
                if !active() { return Err("Подготовка сведения отменена".into()); }
                scene.treble_mix = amount;
                let (alt, kind, conflict) = option.render_decks(left, right, rate, channels, &scene)?;
                let (pcm, risk) = listen(alt.clone());
                let total = risk + conflict + if index == 0 { 0.0 } else { 0.012 };
                let after = scene.cymbals.as_ref().unwrap().discontinuity(&pcm);
                #[cfg(test)]
                println!("cymbal mix {amount:.2} step {before:.4} -> {after:.4} cost {cost:.4} -> {total:.4}");
                if after + 0.004 < before && total + after + 0.006 < cost + before && risk <= measured + 0.035
                    && rhythm(&pcm) <= rhythm(&output) + 0.01
                    && lines.loss(left, right, &pcm) <= lines.loss(left, right, &output) + 0.01
                    && harmony.loss(left, right, &pcm).0 <= harmony.loss(left, right, &output).0 + 0.01
                {
                    #[cfg(test)]
                    println!("cymbal mix selected");
                    before = after;
                    cost = total;
                    measured = risk;
                    style = kind;
                    raw = alt;
                    output = pcm;
                }
            }
            scene.cymbals = None;
        }
        if active() && left.bass.is_some() && right.bass.is_some() {
            let mut pickup = raw.clone();
            if sustain::restore(&mut pickup,left,right,rate,channels,self.length,scene.tension) {
                let (extended, score) = listen(pickup.clone());
                if score + 0.018 < measured {
                    #[cfg(test)]
                    println!("sustained instrument {measured:.3} -> {score:.3}");
                    cost += score - measured;
                    measured=score;
                    raw=pickup;
                    output=extended;
                }
            }
        }
        if active() && self.locked && !self.clash && left.bass.is_some() && right.bass.is_some() {
            let mut answer = raw.clone();
            if lines.restore(left, right, &mut answer, channels, self.length, scene.tension) {
                let (extended, score) = listen(answer.clone());
                if score + 0.012 < measured {
                    #[cfg(test)]
                    println!("vocal answer {measured:.3} -> {score:.3}");
                    cost += score - measured;
                    measured = score;
                    raw = answer;
                    output = extended;
                }
            }
        }
        for (motif, instrument) in [
            motif.as_ref().map(|m| (m, right.harmonic)),
            bass_lead.as_ref().zip(right.bass),
        ].into_iter().flatten() {
            if !active() { return Err("Подготовка сведения отменена".into()); }
            let mut lifted = raw.clone();
            if motif.restore(&mut lifted, instrument) {
                let (extended, score) = listen(lifted.clone());
                if score + 0.018 < measured {
                    #[cfg(test)]
                    println!("opening instrument {measured:.3} -> {score:.3}");
                    cost += score - measured;
                    measured = score;
                    raw = lifted;
                    output = extended;
                }
            }
        }
        if let Some(p) = prelude.as_ref().filter(|p| p.loss(left, right, &output) > 0.04) {
            let source = raw.clone();
            let (old, _) = harmony.loss(left, right, &output);
            let original_words = lines.loss(left, right, &output);
            for depth in [0.40, 0.68, 1.0] {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let mut candidate = source.clone();
                p.layer(left, right, &mut candidate, depth);
                let (pcm, score) = listen(candidate.clone());
                let (new, _) = harmony.loss(left, right, &pcm);
                let words = lines.loss(left, right, &pcm) - original_words;
                #[cfg(test)]
                println!("atmospheric intro {depth:.2} cost {measured:.3} -> {score:.3} tension {old:.3} -> {new:.3} voice {words:.3}");
                if score + 0.012 < measured && new <= old + 0.035 && words <= 0.01 {
                    cost += score - measured;
                    measured = score;
                    raw = candidate;
                    output = pcm;
                }
            }
        }
        if let Some(bed)=bed.as_ref().filter(|_|active()) {
            let mut carried=raw.clone();
            if bed.carry(&mut carried) {
                let (extended,score)=listen(carried.clone());
                if score+0.012<measured {
                    #[cfg(test)]
                    println!("percussion layers {measured:.3} -> {score:.3}");
                    cost+=score-measured;
                    measured=score;
                    raw=carried;
                    output=extended;
                }
            }
        }
        if let Some((guide,trim))=chord.as_ref().filter(|_|active()) {
            let initial=guide.loss(&output);
            let mut best=measured;
            let mut winner=None;
            let options:&[(f32,f32)]=if trim.is_some(){&[(1.0,1.0),(1.6,1.0),(0.80,0.50),(1.3,1.65),(1.0,0.28)]}else{&[(1.0,1.0)]};
            for &(gain,drums) in options {
                if !active(){return Err("Подготовка сведения отменена".into());}
                let mut pickup=raw.clone();
                let changed=if let Some(level)=trim {guide.exchange(left,right,&mut pickup,*level*gain,self.period,drums)} else {guide.layer(&mut pickup)};
                if !changed {break;}
                let (layered,score)=listen(pickup.clone());
                let final_loss=guide.loss(&layered);
                #[cfg(test)]
                println!("instrumental chord {gain:.1} {drums:.2} {initial:.3} -> {final_loss:.3} total {measured:.3} -> {score:.3}");
                if score+0.015<best && final_loss+0.04<initial && rhythm(&layered)<=rhythm(&output)+0.01
                    && lines.loss(left,right,&layered)<=lines.loss(left,right,&output)+0.01 {
                    best=score;
                    winner=Some((pickup,layered));
                }
            }
            if let Some((pickup,layered))=winner {
                cost+=best-measured;
                measured=best;
                raw=pickup;
                output=layered;
            }
        }
        for part in pickups.iter().flatten().filter(|_| active()) {
            let mut pickup = raw.clone();
            if part.layer(&mut pickup) {
                let (layered, score) = listen(pickup.clone());
                if score + 0.015 < measured {
                    #[cfg(test)]
                    println!("instrumental pickup {measured:.3} -> {score:.3}");
                    cost += score - measured;
                    measured = score;
                    raw = pickup;
                    output = layered;
                }
            }
        }
        if let Some(ramp) = ramp.as_ref().filter(|r| r.loss(&output) > 0.025) {
            let source = raw.clone();
            let overlap = doubles.loss(&output);
            for amount in [0.7, 1.0] {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let mut lifted = source.clone();
                ramp.layer(&mut lifted, amount);
                let (pcm, risk) = listen(lifted.clone());
                let before = ramp.loss(&output);
                let after = ramp.loss(&pcm);
                #[cfg(test)]
                println!("pulse ramp {amount:.2} {before:.3} -> {after:.3} risk {measured:.3} -> {risk:.3}");
                if after + 0.01 < before && risk + 0.01 < measured && doubles.loss(&pcm) <= overlap + 0.01 {
                    cost += risk - measured;
                    measured = risk;
                    raw = lifted;
                    output = pcm;
                }
            }
        }
        if active() && !self.clash && self.locked && left.bass.is_some() {
            if let Some(rise) = motif::Rise::analyze(left, right, rate, channels, self.length, scene.tension) {
                let mut candidate = raw.clone();
                if rise.lift(&mut candidate) {
                    let before = rise.presence(&output);
                    let (pcm, risk) = listen(candidate.clone());
                    let after = rise.presence(&pcm);
                    let recovery = (0.85 - before).abs() - (0.85 - after).abs();
                    #[cfg(test)]
                    println!("rising intro {before:.3} -> {after:.3} risk {measured:.3} -> {risk:.3}");
                    if recovery > 0.12 && risk < measured + (0.14 * recovery).min(0.055) {
                        cost += risk - measured;
                        measured = risk;
                        raw = candidate;
                        output = pcm;
                    }
                }
            }
        }
        if active() && left.bass.is_some() && right.bass.is_some() {
            if let Some(focus) = clarity::Foreground::analyze(left, right, &raw, rate, channels) {
                let initial = focus.loss(left, right, &output);
                let mut best = measured + 0.28 * initial;
                let mut improved = None;
                for strength in [0.65, 1.0] {
                    if !active() {return Err("Подготовка сведения отменена".into());}
                    let mut candidate = raw.clone();
                    focus.apply(left, right, &mut candidate, strength);
                    let (pcm, risk) = listen(candidate.clone());
                    let residual = focus.loss(left, right, &pcm);
                    let value = risk + 0.28 * residual;
                    #[cfg(test)]
                    println!("vocal clarity {strength:.2} masked {initial:.3} -> {residual:.3} risk {measured:.3} -> {risk:.3}");
                    if value + 0.012 < best && residual + 0.10 < initial && risk < measured + 0.095 {
                        best = value;
                        improved = Some((candidate, pcm, risk));
                    }
                }
                if let Some((candidate, pcm, risk)) = improved {
                    cost += risk - measured;
                    measured = risk;
                    output = pcm;
                    raw = candidate;
                }
            }
        }
        if let Some(lead) = front.as_ref().filter(|l|l.loss(&output)>0.02) {
            let initial=lead.loss(&output);
            let mut best=measured;
            let mut improvement=None;
            let mut blocked=false;
            for (amount,protect) in [(0.60,false),(0.80,false),(1.0,false),(1.0,true)] {
                if protect && !blocked {break;}
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let Some(candidate)=lead.ease(left,right,&raw,amount,protect) else {continue};
                let (pcm,risk)=listen(candidate.clone());
                let after=lead.loss(&pcm);
                #[cfg(test)]
                println!("solo entrance {amount:.2} protect {protect} jump {initial:.3} -> {after:.3} risk {measured:.3} -> {risk:.3}");
                if !lead.keeps_words(left,right,&output,&pcm) {
                    blocked=true;
                    continue;
                }
                if risk+0.01<best && after+0.01<initial && risk-after<=measured-initial+0.075
                    && rhythm(&pcm)<=rhythm(&output)+0.012 {
                    best=risk;
                    improvement=Some((candidate,pcm));
                }
            }
            if let Some((candidate,pcm))=improvement {
                #[cfg(test)]
                println!("solo entrance selected");
                cost+=best-measured;
                measured=best;
                raw=candidate;
                output=pcm;
            }
        }
        if let Some(low) = bass_line.as_ref().filter(|l| l.loss(&output)>0.025) {
            let initial = low.loss(&output);
            let mut best = measured;
            let mut selected = None;
            for amount in [0.60,1.0] {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let mut candidate = raw.clone();
                low.add(&mut candidate, amount);
                let (pcm,risk) = listen(candidate.clone());
                let gap = low.loss(&pcm);
                #[cfg(test)]
                println!("bass under voice {amount:.2} gap {initial:.3} -> {gap:.3} risk {measured:.3} -> {risk:.3}");
                if risk+0.006 < best && gap+0.012 < initial && risk-gap <= measured-initial+0.02
                    && rhythm(&pcm) <= rhythm(&output)+0.006
                    && front.as_ref().is_none_or(|lead| lead.keeps_words(left,right,&output,&pcm))
                    && lines.loss(left,right,&pcm) <= lines.loss(left,right,&output)+0.006
                    && roughness(&pcm) <= roughness(&output)+0.005
                {
                    best=risk;
                    selected=Some((candidate,pcm));
                }
            }
            if let Some((candidate,pcm))=selected {
                #[cfg(test)]
                println!("bass under voice selected");
                cost+=best-measured;
                measured=best;
                raw=candidate;
                output=pcm;
            }
        }
        let exposed = roughness(&output);
        #[cfg(test)]
        println!("vocal dissonance {exposed:.5}");
        if active() && exposed > 0.016 {
            let mut delta = vec![0.0; raw.len()];
            spectra[0].soften([left,right], &raw, &mut delta);
            spectra[1].soften([right,left], &raw, &mut delta);
            let mut improvement = None;
            let mut best = measured;
            for depth in [0.35,0.65] {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let candidate: Vec<_> = raw.iter().zip(&delta).map(|(x,y)|x-depth*y).collect();
                let (pcm, risk) = listen(candidate.clone());
                let after = roughness(&pcm);
                #[cfg(test)]
                println!("voice against chord {depth:.2} clash {exposed:.4} -> {after:.4} risk {measured:.4} -> {risk:.4}");
                if risk + 0.005 < best && after + 0.008 < exposed
                    && risk - after <= measured - exposed + 0.025
                    && lines.loss(left, right, &pcm) <= lines.loss(left, right, &output) + 0.006
                    && rhythm(&pcm) <= rhythm(&output) + 0.008
                    && harmony.loss(left,right,&pcm).0 <= harmony.loss(left,right,&output).0 + 0.01
                {
                    best = risk;
                    improvement = Some((candidate,pcm));
                }
            }
            if let Some((candidate,pcm)) = improvement {
                #[cfg(test)]
                println!("voice against chord selected");
                cost += best - measured;
                measured = best;
                output = pcm;
                raw = candidate;
            }
        }
        if let Some(fill) = relay::Fill::analyze(left, right, self, rate, channels, scene.meter) {
            let initial = fill.loss(&output);
            let mut quality = measured + 0.36 * initial;
            let mut improved = None;
            for gain in [0.65, 1.0] {
                if !active() { return Err("Подготовка сведения отменена".into()); }
                let mut candidate = raw.clone();
                fill.add(&mut candidate, gain);
                let (pcm, risk) = listen(candidate.clone());
                let gap = fill.loss(&pcm);
                let value = risk + 0.36 * gap;
                #[cfg(test)]
                println!("drum loop {gain:.2} gap {initial:.3} -> {gap:.3} risk {measured:.3} -> {risk:.3}");
                if gap + 0.2 < initial && value + 0.015 < quality && risk < measured + 0.12 {
                    quality = value;
                    improved = Some((candidate, pcm, risk));
                }
            }
            if let Some((candidate, pcm, risk)) = improved {
                cost += quality - measured - 0.36 * initial;
                measured = risk;
                output = pcm;
                raw = candidate;
            }
        }
        if active() && option.percussion_fill(left,&mut raw,rate,channels) {
            let (looped,score) = listen(raw);
            if score + 0.025 < measured {
                output=looped;
                cost+=score-measured;
                measured = score;
            }
        }
        if active() && matches!(exchange, None | Some(Exchange::Sweep { .. })) {
            if let Some((cut, at)) = break_cut {
                let (pcm, risk) = listen(cut);
                let boundary = scene.boundary_loss(at, at, self.period);
                let total = risk + boundary;
                #[cfg(test)]
                println!("break cut at {at:.3} cost {cost:.3} -> {total:.3}");
                if total + 0.02 < cost && risk <= measured + 0.025 {
                    cost = total;
                    style = Style::BreakCut;
                    output = pcm;
                }
            }
        }
        if active() && scene.vocal_entry.is_none()
            && handover::decay_entry(left, right, rate, channels).is_some_and(|at| at <= 0.15)
        {
            for attack in [0.035, 0.14] {
                let candidate = handover::over_decay(left, right, rate, channels, attack);
                let (pcm, risk) = listen(candidate);
                let (clash, abrupt) = harmony.loss(left, right, &pcm);
                let (old_clash, old_abrupt) = harmony.loss(left, right, &output);
                let diction = lines.loss(left, right, &pcm) - lines.loss(left, right, &output);
                let tension = clash + abrupt - old_clash - old_abrupt;
                #[cfg(test)]
                println!("instrument over decay {attack:.3} cost {cost:.3} -> {risk:.3} diction {diction:.3} tension {tension:.3}");
                if risk < cost && tension <= 0.025 && diction <= 0.01
                {
                    cost = risk;
                    output = pcm;
                    style = Style::VocalA;
                }
            }
        }
        let prior = rhythm(&output) + roughness(&output);
        cost += reference.settle(&mut output);
        cost += rhythm(&output) + roughness(&output) - prior;
        #[cfg(test)]
        if collisions > 0.01 || doubles.loss(&output) > 0.01 {
            println!("drum overlap {collisions:.3} final {:.3}", doubles.loss(&output));
        }
        Ok((output,style,cost))
    }
}

#[derive(Default)]
struct Mask {
    music: f32,
    low: [f32;3],
    voice: [f32;2],
    air: [f32;2],
    split: [[f32;2];2],
}

impl Mask {
    fn gains(&self, out: f32, incoming: f32) -> (f32,f32) {
        let [a,b,cross] = self.low;
        let corr = (cross / (a*b+1e-9).sqrt()).clamp(-1.0,1.0);
        let same = 1.0/(1.0+2.0*out*incoming*corr.max(0.0)).sqrt();
        let oppose = smooth(0.30,0.90,-corr);
        let favor = smooth(-0.25,0.25,incoming-out);
        let (y,x) = (favor*std::f32::consts::FRAC_PI_2).sin_cos();
        (same*(out+(x-out)*oppose),same*(incoming+(y-incoming)*oppose))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_tail_returns_to_dry_at_the_last_stereo_frame() {
        let tail: Vec<_> = (0..16000).flat_map(|_|[0.97,-0.99]).collect();
        let mut pcm:Vec<_> = tail.iter().map(|x|x*0.82).collect();
        rejoin(&mut pcm,&tail,8000,2);
        assert_eq!(&pcm[31998..],&tail[31998..]);
        assert!(pcm.windows(3).all(|p|(p[0]-p[2]).abs()<0.0003));
        assert_eq!(pcm[16000],0.97*0.82);
    }

    #[test]
    fn soft_arrival_needs_sustained_melody_and_no_loud_hits() {
        let v = vec![0.0;48000];
        let mut melody=vec![0.015;48000];
        let confidence=|p:&[f32],m:&[f32]|soft_opening(Deck{pcm:p,bass:Some(&v),harmonic:m,vocals:&v},8000,1,6.0);
        assert!(confidence(&melody,&melody)>0.9);
        assert_eq!(confidence(&melody,&v),0.0);
        assert_eq!(confidence(&v,&v),0.0);
        melody[22000..32000].fill(0.20);
        assert_eq!(confidence(&melody,&melody),0.0);
    }

    #[test]
    fn exposed_melody_uses_space_in_a_quiet_tail_without_lifting_noise() {
        let gain=|a,b|exposed_intro(&[a;2000], &[b;2000],1000,1);
        assert_eq!(gain(0.1,0.04),0.0);
        assert_eq!(gain(0.001,0.001),0.0);
        assert!(gain(0.003,0.012)>0.6);
        assert!(gain(0.003,0.2)<0.05);
    }

    #[test]
    fn supports_a_quiet_pickup_only_until_an_audible_arrival(){
        let left=vec![0.06;32_000];
        let mut right=vec![0.002;32_000];
        right[24000..].fill(0.05);
        assert!(pickup_support(&left,&right,8000,1,3.0)>0.45);
        assert_eq!(pickup_support(&left,&left,8000,1,3.0),0.0);
        assert_eq!(pickup_support(&[0.0;32000],&right,8000,1,3.0),0.0);
    }

    #[test]
    fn harmonic_overlap_moves_away_from_a_local_clash(){
        let plain=harmonic_handoff(&[],5.0,9.0,10.0,0.5);
        assert_eq!(plain,(5.0,9.0,0.0));
        let (center,width,_)=harmonic_handoff(&[(4.75,0.8),(5.0,1.0),(5.25,0.9)],5.0,9.0,10.0,0.5);
        assert!((center-5.0).abs()>=width*0.5);
    }

    #[test]
    fn fast_drum_switch_needs_a_rest_on_both_sides_and_a_real_onset() {
        let zero=vec![0.0;32000];
        let loud=vec![0.2;32000];
        let mut hit=zero.clone();
        hit[16000..16160].fill(0.4);
        let empty=Deck { pcm:&zero,bass:Some(&zero),vocals:&zero,harmonic:&zero };
        let entering=Deck { pcm:&hit,..empty };
        assert_eq!(percussion_break(empty,empty,8000,1,2.0,0.5),None);
        assert_eq!(percussion_break(Deck { pcm:&loud,..empty },entering,8000,1,2.0,0.5),None);
        let at=percussion_break(empty,entering,8000,1,2.0,0.5).unwrap();
        assert!((at-1.98).abs()<0.001);
    }

    #[test]
    fn a_late_full_band_arrival_needs_both_bass_and_highs() {
        let signal=|hit:bool| (0..80000).map(|i|{
            let t=i as f32/8000.0;
            let w=t*std::f32::consts::TAU;
            let mut s=0.065*(330.0*w).sin();
            if t>=7.0 {
                s+=0.21*(67.0*w).sin();
                if hit {s+=0.08*(2900.0*w).sin();}
            }
            s
        }).collect::<Vec<_>>();
        let mut x=signal(true);
        assert!(arrival_support(&x,8000,1,6.0)>0.9);
        assert!(arrival_support(&signal(false),8000,1,6.0)<0.05);
        let contrast=|x:&[f32]| {
            let energy=|y:&[f32]|y.iter().map(|a|a*a).sum::<f32>();
            energy(&x[56000..60000])/energy(&x[52000..56000])
        };
        let raw=contrast(&x);
        smooth_entry(&mut x,&[],8000,1,6.0);
        assert!(contrast(&x)<raw && contrast(&x)>1.3);
    }

    #[test]
    fn natural_silence_between_piano_notes_survives_the_end_of_the_mix() {
        let mut audio:Vec<_>=(0..80000).map(|i|{
            let t=i as f32/8000.0;
            let velocity=if t<6.0 {0.15} else if t<7.8 {0.02} else {0.24};
            velocity*(t*1130.0).sin()
        }).collect();
        let original=audio.clone();
        smooth_entry(&mut audio,&[],8000,1,6.0);
        assert!(audio[60000..]==original[60000..]);
    }

    #[test]
    fn quiet_build_into_drop_is_smoother_without_muting_the_first_attack_or_changing_endpoints() {
        let mut x:Vec<_>=(0..80000).flat_map(|i| {
            let v=if i<45000 { 0.038 } else { 0.32 };
            [v,-v]
        }).collect();
        let original=x.clone();
        let risk=exit_risk(&x,8000,2,6.0);
        smooth_entry(&mut x,&[],8000,2,6.0);
        assert!(exit_risk(&x,8000,2,6.0)<risk);
        assert_eq!(x[0],original[0]);
        assert_eq!(x.last(),original.last());
        assert!(x[90000]>0.19 && x[90000]>x[89998]*3.0);
        assert!(x.as_chunks::<2>().0.iter().all(|p|p[0]==-p[1]));
    }

    #[test]
    fn drum_handoff_overlaps_both_decks_for_multiple_beats_without_a_gain_step() {
        let rate = 8000;
        let frames = rate as usize*12;
        let bridge = Bridge { length: 11.8, cut: 5.2, width: 4.0, period: 0.6, style: Style::BassSwap, clash: false, locked: true, tempo: None };
        let tone = |hz: f32, amp: f32| (0..frames).map(|i| amp*(std::f32::consts::TAU*hz*i as f32/rate as f32).sin()).collect::<Vec<_>>();
        let a = tone(1000.0,0.20);
        let b = tone(1400.0,0.20);
        let zero = vec![0.0;frames];
        let old = bridge.render(&a,&zero,(&zero,&zero),(&zero,&zero),rate,1).unwrap().0;
        let new = bridge.render(&zero,&b,(&zero,&zero),(&zero,&zero),rate,1).unwrap().0;
        let energy = |pcm: &[f32],from: f32,until: f32| {
            let first = (from*rate as f32) as usize;
            let last = (until*rate as f32) as usize;
            (pcm[first..last].iter().map(|x| x*x).sum::<f32>()/(last-first) as f32).sqrt()
        };
        assert!(energy(&old,4.0,4.5)>0.08 && energy(&new,4.0,4.5)>0.005);
        assert!(energy(&old,6.0,6.5)>0.02 && energy(&new,6.0,6.5)>0.05);
        for pcm in [&old,&new] {
            let gains: Vec<_> = pcm.as_chunks::<400>().0.iter().map(|w| (w.iter().map(|x| x*x).sum::<f32>()/400.0).sqrt()).collect();
            assert!(gains.windows(2).all(|p| (p[1]-p[0]).abs()<0.01));
        }
        let mixed = bridge.render(&a,&b,(&zero,&zero),(&zero,&zero),rate,1).unwrap().0;
        assert!(mixed.iter().all(|x| x.is_finite()));
        assert!(mixed[(11.9*rate as f32) as usize..].iter().zip(&b[(11.9*rate as f32) as usize..]).all(|(x,y)| (x-y).abs()<1e-7));
    }

    #[test]
    fn stem_mix_recovers_both_original_endpoints_and_moves_vocals_independently() {
        let rate = 8000;
        let frames = rate as usize*12;
        let tone = |hz: f32,amp: f32| (0..frames).map(|i| amp*(std::f32::consts::TAU*hz*i as f32/rate as f32).sin()).collect::<Vec<_>>();
        let va = tone(330.0,0.1);
        let vb = tone(550.0,0.1);
        let ha = tone(880.0,0.1);
        let hb = tone(1100.0,0.1);
        let a: Vec<_> = va.iter().zip(&ha).map(|(v,h)| v+h).collect();
        let b: Vec<_> = vb.iter().zip(&hb).map(|(v,h)| v+h).collect();
        let bridge = Bridge { length: 11.8, cut: 5.2, width: 4.0, period: 0.6, style: Style::VocalA, clash: false, locked: true, tempo: None };
        let first = bridge.render(&a,&b,(&va,&vb),(&ha,&hb),rate,1).unwrap().0;
        let second = Bridge { style: Style::VocalB, ..bridge }.render(&a,&b,(&va,&vb),(&ha,&hb),rate,1).unwrap().0;
        assert_eq!(first[0],a[0]);
        assert!(first[rate as usize*3..rate as usize*5].iter().zip(&second[rate as usize*3..rate as usize*5]).map(|(a,b)| (a-b).abs()).sum::<f32>()>100.0);
        assert_eq!(&first[frames-400..],&b[frames-400..]);
        assert_eq!(&second[frames-400..],&b[frames-400..]);
    }

    #[test]
    fn holds_the_last_syllable_until_the_incoming_singer_actually_starts() {
        use super::super::arrangement::Release;
        let mut incoming = vec![0.0;16000];
        incoming[8320..].fill(0.12);
        let mut phrase = vec![0.09;16000];
        let choose = |a:&[f32]| pickup_release(a,&incoming,0.96,8000,1);
        let Release::Handover {at,width} = choose(&phrase) else {panic!()};
        assert!(at > 0.96 && at + 0.5*width < 1.06);
        phrase[5000..].fill(0.002);
        assert!(matches!(choose(&phrase),Release::Entry(_)));
        assert!(matches!(pickup_release(&phrase,&incoming,0.32,8000,1),Release::Entry(_)));
    }

    #[test]
    fn only_a_diffuse_decaying_room_gets_extra_release_under_an_immediate_voice() {
        let rate = 16000;
        let mut state = 17_u32;
        let mut noise = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state as i32 as f32) / i32::MAX as f32
        };
        let mut build = |decay: f32, centered: bool, pitch: f32| -> Vec<f32> {
            (0..rate).flat_map(|frame| {
                let t = frame as f32 / rate as f32;
                let gain = 0.09 * (-t*decay).exp();
                let x = gain * noise();
                let y = if centered { x } else { gain * noise() };
                let lead = pitch * gain * (t * 210.0 * std::f32::consts::TAU).sin();
                [x + lead, y + lead]
            }).collect()
        };
        assert!(room_release(&build(0.85, false, 0.0), rate, 2).is_some());
        assert!(room_release(&build(0.85, true, 0.0), rate, 2).is_none());
        assert!(room_release(&build(0.85, false, 0.55), rate, 2).is_none());
        assert!(room_release(&build(0.0, false, 0.0), rate, 2).is_none());
    }

    #[test]
    fn vocal_entry_survives_a_sustained_outgoing_echo_in_the_selected_render() {
        let n=48000;
        let zero=vec![0.0;n];
        let tail:Vec<_>=(0..n).map(|i|{
            let t=i as f32/8000.0;
            0.18*(t*std::f32::consts::TAU*330.0).sin()*(-1.32*t).exp()
        }).collect();
        let voice:Vec<_>=(0..n).map(|i|if i<6400 {0.0}else{0.12*(i as f32*std::f32::consts::TAU*515.0/8000.0).sin()}).collect();
        let a=Deck{pcm:&tail,vocals:&tail,bass:Some(&zero),harmonic:&zero};
        let b=Deck{pcm:&voice,vocals:&voice,bass:Some(&zero),harmonic:&zero};
        let bridge=Bridge{length:5.8,cut:2.9,width:2.2,period:0.5,style:Style::FilterReverb,clash:true,locked:false,tempo:None};
        let scene=Audition{vocal_entry:Some(0.8),..Default::default()};
        let output=bridge.select(a,b,8000,1,scene,&||true).unwrap().0;
        let gain=|s:&[f32],span:std::ops::Range<usize>|{
            let original=&s[span.clone()];
            let energy=original.iter().map(|x|x*x).sum::<f32>();
            output[span].iter().zip(original).map(|(x,y)|x*y).sum::<f32>()/energy
        };
        assert!(gain(&tail,0..1200)>0.8);
        assert!(gain(&voice,6400..8000)>0.7);
        assert!(gain(&tail,6400..8000).abs()<0.15);
    }

    #[test]
    fn studio_keeps_an_unopposed_first_syllable_but_protects_the_previous_line() {
        let n = 48000;
        let zero = vec![0.0; n];
        let voice: Vec<_> = (0..n).map(|i| if i < 9600 { 0.024*(i as f32 * 0.24).sin() } else {0.0}).collect();
        let music: Vec<_> = (0..n).map(|i| 0.04*(i as f32 * 0.82).sin()).collect();
        let a = Deck { pcm:&music, bass:Some(&zero), vocals:&zero, harmonic:&music };
        let b = Deck { pcm:&voice, bass:Some(&zero), vocals:&voice, harmonic:&zero };
        let bridge = Bridge {length:5.8, cut:2.9, width:2.2, period:0.5, style:Style::BassSwap,
            clash:false, locked:true, tempo:None};
        let early = bridge.arrange(a,b,8000,1);
        assert!(early.voice_in + 0.58*early.voice_fade < 0.08, "{early:?}");
        let competing = bridge.arrange(b,b,8000,1);
        assert!(competing.voice_in > 1.0, "{competing:?}");
        let faint:Vec<_> = voice.iter().map(|x|x*0.01).collect();
        let bleed = bridge.arrange(a,Deck{vocals:&faint,..a},8000,1);
        assert!(bleed.voice_in > 0.5);
    }

    #[test]
    fn a_vocal_pause_and_a_later_drum_entry_can_share_one_transition() {
        let rate = 8000;
        let frames = 10 * rate as usize;
        let first = |i: usize| (i as f32 * 0.21).sin() * 0.25;
        let outgoing: Vec<_> = (0..frames).map(|i| if i < 25200 { first(i) } else { 0.0 }).collect();
        let entering: Vec<_> = (0..frames).map(|i| if i > 29200 { first(i) } else { 0.0 }).collect();
        let zero = vec![0.0;frames];
        let a: Vec<_> = outgoing.iter().enumerate().map(|(i,x)| x + (i as f32 * 1.8).sin()*0.06).collect();
        let b: Vec<_> = entering.iter().enumerate().map(|(i,x)| x + if i > 48000 { (i as f32 * 2.2).sin()*0.09 } else { 0.0 }).collect();
        let bridge = Bridge { length: 10.0, cut: 5.0, width: 4.0, period: 0.5, style: Style::VocalB, clash: false, locked: true, tempo: None };
        let arrangement = bridge.arrange(Deck { bass:None, pcm: &a, vocals: &outgoing, harmonic: &zero },
            Deck { bass:None, pcm: &b, vocals: &entering, harmonic: &zero },rate,1);
        assert!((3.1..=3.7).contains(&arrangement.voice_out), "{arrangement:?}");
        assert!(arrangement.voice_in >= arrangement.voice_out && arrangement.voice_in <= 3.8);
        assert!((arrangement.drum_center-6.0).abs()<0.05, "{arrangement:?}");
        assert_eq!(arrangement.style, Style::VocalB);
    }

    #[test]
    fn moving_grid_schedules_bass_on_the_actual_beat_and_unlocked_mix_uses_filter() {
        let mut p = Plan::basic(9,25.0,25.0);
        p.mix.swap = 0.5;
        p.beat = Some(0.6);
        p.incoming_beat = Some(0.48);
        let curve = Tempo { drift: Default::default(), ramp_offset: None, ratio: 1.0, end_ratio: 1.25, hold: 0.0, release: 9.0 };
        p.outgoing_tempo = Some(curve);
        let bridge = plan(&p,Style::BassSwap).unwrap();
        for n in -4..=4 {
            let delta = curve.media_time(bridge.beat_at(n)) - curve.media_time(bridge.cut);
            assert!((delta - n as f32 * 0.6).abs()<0.00001);
        }
        let samples = vec![0.12;72000];
        let zero = vec![0.0;72000];
        let loose = Bridge { locked: false, tempo: None, ..bridge };
        let (pcm,style) = loose.render(&samples,&samples,(&zero,&zero),(&samples,&samples),8000,1).unwrap();
        assert_eq!(style, Style::FilterReverb);
        assert!(pcm.iter().all(|v| v.is_finite()));
        assert!((pcm[0]-0.12).abs()<1e-6 && (pcm[71999]-0.12).abs()<0.001);
    }

    #[test]
    fn local_balance_smooths_a_hole_without_flattening_the_ends_or_stereo() {
        let a: Vec<_> = (0..64000).flat_map(|i| {
            let x = (i as f32 * 0.3).sin()*0.18;
            [x,-x]
        }).collect();
        let mut mixed = a.clone();
        for sample in &mut mixed[48000..80000] { *sample *= 0.52; }
        let before: f32 = mixed[56000..72000].iter().map(|v| v.abs()).sum();
        balance(&mut mixed,&a,&a,8000,2,7.9,1.0);
        let after: f32 = mixed[56000..72000].iter().map(|v| v.abs()).sum();
        assert!(after > before * 1.20 && after < before * 1.37);
        assert_eq!(&mixed[126400..],&a[126400..]);
        assert!(mixed.as_chunks::<2>().0.iter().all(|p| p[0] == -p[1]));
    }

    #[test]
    fn loop_repairs_a_gap_only_with_clean_locked_percussion() {
        let drum:Vec<_>=(0..64000).map(|i| 0.4*(i as f32*0.3).sin()).collect();
        let zero=vec![0.0;drum.len()];
        let bridge=Bridge { length:8.0,cut:4.0,width:3.0,period:0.5,style:Style::BassSwap,clash:false,locked:true,tempo:None };
        let deck = |singing:bool| Deck { bass:None, pcm:&drum,vocals:if singing {&drum} else {&zero},harmonic:&zero };
        let mut pcm=drum.clone();
        assert!(!bridge.percussion_fill(deck(false),&mut pcm,8000,1));
        pcm[32000..40000].fill(0.0);
        assert!(!bridge.percussion_fill(deck(true),&mut pcm,8000,1));
        assert!(!(Bridge { locked:false,..bridge }).percussion_fill(deck(false),&mut pcm,8000,1));
        assert!(bridge.percussion_fill(deck(false),&mut pcm,8000,1));
        assert!(pcm[32000..40000].iter().map(|x| x*x).sum::<f32>()>100.0);
        assert_eq!(&pcm[..32000],&drum[..32000]);
        assert_eq!(&pcm[40000..],&drum[40000..]);
    }

    #[test]
    fn correlated_bass_preserves_gain_and_opposing_bass_has_a_shorter_null() {
        let linked = Mask { low:[0.1,0.1,0.1], ..Default::default() };
        let anti = Mask { low:[0.1,0.1,-0.1], ..Default::default() };
        let (a,b) = linked.gains(0.8,0.6);
        assert!((a+b-1.0).abs()<0.001);
        let (a,b)=anti.gains(0.8,0.6);
        assert!(a-b>0.85);
        assert_eq!(anti.gains(1.0,0.0),(1.0,0.0));
    }

    #[test]
    fn phrase_penalty_is_local_and_absent_without_evidence() {
        let scene = Audition { phrases: &[(3.0,0.2),(4.5,0.8)], ..Default::default() };
        assert!(scene.boundary_loss(4.5,4.5,0.5) < scene.boundary_loss(3.0,3.0,0.5));
        assert_eq!(Audition::default().boundary_loss(3.0,4.5,0.5), 0.0);
    }

    #[test]
    fn ranking_rejects_a_gap_or_an_overload_in_the_middle() {
        let audio:Vec<_>=(0..48000).map(|i| 0.32*(i as f32*0.3).sin()).collect();
        let stats=super::super::meter::measure(&audio,8000,1).unwrap();
        let score=|data:&[f32]| {
            let balance = super::super::listening::Balance::measure(&audio, &audio, data, 8000, 1);
            penalty(data,8000,1,&stats,&stats,&balance)
        };
        for gain in [0.10,4.0] {
            let mut changed=audio.clone();
            for x in &mut changed[16000..32000] { *x*=gain; }
            assert!(score(&changed)>score(&audio)+1.0);
        }
    }
}
