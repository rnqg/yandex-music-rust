use super::Plan;

#[derive(Clone, Copy, Debug)]
pub(super) struct Bridge {
    pub length: f32,
    pub cut: f32,
    pub width: f32,
    pub period: f32,
    clash: bool,
}

pub(super) fn plan(plan: &mut Plan, seconds: u8, earliest: f32, next_duration: f32, voice: impl Fn(f32) -> f32) -> Option<Bridge> {
    if !plan.tempo_mismatch || plan.tempo.is_some() { return None; }
    let (Some(period),Some(incoming)) = (plan.beat,plan.incoming_beat) else { return None };
    if !(0.20..=1.5).contains(&period) || !(0.20..=1.5).contains(&incoming) { return None; }
    let previous = plan.end-plan.start;
    let limit = f32::from(seconds).min(plan.end-earliest).min((next_duration-plan.cue)*0.5);
    let bar = period*4.0;
    let extra = ((limit-previous)/bar).floor()*bar;
    if extra < bar || previous+extra < 3.0 { return None; }
    let start = plan.start-extra;
    let length = previous+extra;
    let old_cut = plan.lead_in+(previous-plan.lead_in)*plan.mix.swap;
    let initial = old_cut+extra;
    let center = ((length*0.5-initial)/bar).round() as i32;
    let mut cut = None;
    let mut score = f32::INFINITY;
    for i in center-2..=center+2 {
        let at = initial+i as f32*bar;
        if at < (length*0.28).max(plan.lead_in+incoming.min(1.0)) || at > length*0.72 { continue; }
        let vocal = voice(start+at-0.18).max(voice(start+at)).max(voice(start+at+0.18));
        let cost = (at-length*0.5).abs()/length+0.35*vocal;
        if cost < score { cut = Some(at); score = cost; }
    }
    let cut = cut?;
    let delta = cut-old_cut;
    let mut cue = plan.cue+(delta/incoming).round()*incoming-delta;
    if cue < 0.0 { cue += incoming; }
    if cue < 0.0 || cue+length+0.12 > next_duration { return None; }
    plan.start = start;
    plan.cue = cue;
    plan.mix.swap = ((cut-plan.lead_in)/(length-plan.lead_in).max(0.1)).clamp(0.15,0.85);
    Some(Bridge { length, cut, width: (period.min(incoming)*0.22).clamp(0.045,0.15), period, clash: plan.key_clash })
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x-a)/(b-a)).clamp(0.0,1.0);
    t*t*(3.0-2.0*t)
}

impl Bridge {
    pub fn render(self, a: &[f32], b: &[f32], vocals: (&[f32],&[f32]), beds: (&[f32],&[f32]), rate: u32, channels: usize) -> Result<Vec<f32>,String> {
        if rate == 0 || !(1..=2).contains(&channels) || self.length <= 0.0 { return Err("Неверные параметры перехода с эффектами".into()); }
        if [b.len(),vocals.0.len(),vocals.1.len(),beds.0.len(),beds.1.len()].iter().any(|&n| n != a.len()) {
            return Err("Несовместимые слои перехода".into());
        }
        let rms = |pcm: &[f32]| (pcm.iter().map(|x| x*x).sum::<f32>()/pcm.len().max(1) as f32).sqrt();
        let bed_gain = 0.30*(rms(a)/rms(beds.1).max(0.003)).clamp(0.6,3.0);
        let alpha = |hz: f32| 1.0-(-std::f32::consts::TAU*hz/rate as f32).exp();
        let bass_alpha = alpha(160.0);
        let bed_alpha = alpha(if self.clash { 1800.0 } else { 180.0 });
        let bed_top = alpha(6000.0_f32.min(rate as f32*0.4));
        let mut bass = [0.0;2];
        let mut low_a = [0.0;2];
        let mut low_b = [0.0;2];
        let mut filtered_a = [0.0;2];
        let mut filtered_b = [0.0;2];
        let tail = (self.length-self.cut).max(0.2);
        let delay_frames = (self.period*0.5*rate as f32).round().max(1.0) as usize;
        let mut echo = vec![0.0;delay_frames*channels];
        let mut echo_pos = 0;
        let echo_feedback = 10.0_f32.powf(-0.75*self.period/tail).min(0.90);
        let delays = [0.0297,0.0371,0.0411,0.0437];
        let mut reverb: Vec<Vec<f32>> = delays.iter().map(|delay| vec![0.0;(rate as f32*delay).round().max(1.0) as usize*channels]).collect();
        let reverb_feedback: [f32;4] = std::array::from_fn(|i| 10.0_f32.powf(-3.0*delays[i]/tail.min(4.0)));
        let mut positions = [0;4];
        let mut result = Vec::with_capacity(a.len());
        for frame in 0..a.len()/channels {
            let time = frame as f32/rate as f32;
            let progress = (time/self.length).min(1.0);
            let handoff = smooth(self.cut-self.width*0.5,self.cut+self.width*0.5,time);
            let vocal_out = smooth(self.cut-self.period*0.45,self.cut+self.period*0.15,time);
            let bass_out = smooth(self.cut-self.period*0.5,self.cut,time);
            let bed_in = smooth(0.0,(self.cut*0.55).max(0.1),time)*(1.0-handoff);
            let tail_gain = handoff*(1.0-smooth((self.length-self.period*2.0).max(self.cut),self.length,time));
            let hp = alpha(if self.clash { 2600.0 } else { 160.0+1040.0*progress });
            let lp = alpha((12_000.0*0.07_f32.powf(progress)).min(rate as f32*0.4));
            for ch in 0..channels {
                let i = frame*channels+ch;
                bass[ch] += bass_alpha*(a[i]-bass[ch]);
                low_a[ch] += hp*(beds.0[i]-low_a[ch]);
                low_b[ch] += bed_alpha*(beds.1[i]-low_b[ch]);
                filtered_a[ch] += lp*(beds.0[i]-low_a[ch]-filtered_a[ch]);
                filtered_b[ch] += bed_top*(beds.1[i]-low_b[ch]-filtered_b[ch]);
                let feed = filtered_a[ch]*(1.0-handoff);
                let at = (echo_pos+ch)%echo.len();
                let repeated = echo[at];
                echo[at] = feed+repeated*echo_feedback;
                let mut wet = 0.0;
                for (n,line) in reverb.iter_mut().enumerate() {
                    let at = (positions[n]+ch)%line.len();
                    wet += line[at]*0.25;
                    line[at] = feed*0.22+line[at]*reverb_feedback[n];
                }
                let old = (a[i]-vocals.0[i]-bass[ch]*bass_out)*(1.0-handoff)+vocals.0[i]*(1.0-vocal_out);
                let sample = if time >= self.length { b[i] } else {
                    old+b[i]*handoff+filtered_b[ch]*bed_gain*bed_in+0.55*tail_gain*(repeated*0.7+wet*0.5)
                };
                if !sample.is_finite() { return Err("Некорректный звук перехода с эффектами".into()); }
                result.push(sample);
            }
            echo_pos = (echo_pos+channels)%echo.len();
            for (n,line) in reverb.iter().enumerate() { positions[n] = (positions[n]+channels)%line.len(); }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_tempos_keep_a_long_bridge_and_align_both_beats_at_the_cut() {
        for (outgoing,incoming) in [(102.0,125.0),(125.0,102.0),(90.0,125.0),(125.0,90.0),(80.0,110.0),(160.0,110.0)] {
            let mut original = Plan::basic(2,60.0,120.0);
            original.beat = Some(60.0/outgoing);
            original.incoming_beat = Some(60.0/incoming);
            original.tempo_mismatch = true;
            original.cue = 7.2;
            original.mix.swap = 0.29;
            let old_cut = original.start+2.0*original.mix.swap;
            let old_in = original.cue+2.0*original.mix.swap;
            let mut revised = original;
            let bridge = plan(&mut revised,12,40.0,120.0,|_| 0.0).unwrap();
            assert!(bridge.length > 9.0 && bridge.length <= 12.0);
            assert_eq!(revised.end,original.end);
            assert!(revised.tempo.is_none());
            let a = (revised.start+bridge.cut-old_cut)/original.beat.unwrap();
            let b = (revised.cue+bridge.cut-old_in)/original.incoming_beat.unwrap();
            assert!((a-a.round()).abs()<0.0001);
            assert!((b-b.round()).abs()<0.0001);
            assert!(bridge.width < original.beat.unwrap().min(original.incoming_beat.unwrap())*0.3);
            let mut matching = original;
            matching.tempo_mismatch = false;
            assert!(plan(&mut matching,12,40.0,120.0,|_| 0.0).is_none());
            assert_eq!(matching.start,original.start);
            assert!(plan(&mut original,12,58.5,120.0,|_| 0.0).is_none());
        }
    }

    #[test]
    fn long_effect_mix_has_two_musical_layers_and_keeps_drum_patterns_apart() {
        let rate = 8000;
        let frames = rate as usize*12;
        let bridge = Bridge { length: 11.8, cut: 5.2, width: 0.1, period: 0.6, clash: false };
        let tone = |hz: f32, amp: f32| (0..frames).map(|i| amp*(std::f32::consts::TAU*hz*i as f32/rate as f32).sin()).collect::<Vec<_>>();
        let a = tone(440.0,0.20);
        let b = tone(660.0,0.18);
        let zero = vec![0.0;frames];
        let mixed = bridge.render(&a,&b,(&zero,&zero),(&a,&b),rate,1).unwrap();
        let error = |from: f32,until: f32,reference: &[f32]| {
            let first = (from*rate as f32) as usize;
            let last = (until*rate as f32) as usize;
            (mixed[first..last].iter().zip(&reference[first..last]).map(|(x,y)| (x-y).powi(2)).sum::<f32>()/(last-first) as f32).sqrt()
        };
        assert!(error(1.0,3.0,&a)>0.01,"no incoming music before the beat swap");
        assert!(error(6.5,8.5,&b)>0.001,"no outgoing effect tail after the beat swap");
        assert!(error(11.9,12.0,&b)<1e-7);
        assert!((mixed[0]-a[0]).abs()<1e-7);
        assert!(mixed.iter().all(|x| x.is_finite()));
        let pulse = |bpm: f32| (0..frames).map(|i| {
            let t = i as f32/rate as f32;
            let phase = (t*bpm/60.0).fract()*60.0/bpm;
            0.4*(-phase*70.0).exp()*(std::f32::consts::TAU*80.0*phase).sin()
        }).collect::<Vec<_>>();
        let drums_a = pulse(100.0);
        let drums_b = pulse(127.0);
        let old = bridge.render(&drums_a,&zero,(&zero,&zero),(&zero,&zero),rate,1).unwrap();
        let new = bridge.render(&zero,&drums_b,(&zero,&zero),(&zero,&zero),rate,1).unwrap();
        assert!(old[(5.3*rate as f32) as usize..].iter().all(|x| x.abs()<1e-7));
        assert!(new[..(5.1*rate as f32) as usize].iter().all(|x| x.abs()<1e-7));
        assert!(new[(5.3*rate as f32) as usize..].iter().zip(&drums_b[(5.3*rate as f32) as usize..]).all(|(x,y)| (x-y).abs()<1e-7));
    }
}
