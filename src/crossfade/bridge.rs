use super::{advanced::Style, Plan};

#[derive(Clone, Copy, Debug)]
pub(super) struct Bridge {
    length: f32,
    cut: f32,
    width: f32,
    period: f32,
    style: Style,
    clash: bool,
}

pub(super) fn plan(plan: &Plan, style: Style) -> Option<Bridge> {
    let (Some(period),Some(_)) = (plan.beat,plan.incoming_beat) else { return None };
    let length = plan.end-plan.start;
    if plan.tempo_mismatch || length < 3.0 { return None; }
    let cut = plan.lead_in+(length-plan.lead_in)*plan.mix.swap.clamp(0.35,0.65);
    Some(Bridge { length, cut, width: (period*8.0).min(length*0.70), period, style, clash: plan.key_clash })
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x-a)/(b-a)).clamp(0.0,1.0);
    t*t*(3.0-2.0*t)
}

impl Bridge {
    pub fn render(self, a: &[f32], b: &[f32], vocals: (&[f32],&[f32]), beds: (&[f32],&[f32]), rate: u32, channels: usize) -> Result<Vec<f32>,String> {
        if rate == 0 || !(1..=2).contains(&channels) || self.length <= 0.0 { return Err("Неверные параметры сведения".into()); }
        if [b.len(),vocals.0.len(),vocals.1.len(),beds.0.len(),beds.1.len()].iter().any(|&n| n != a.len()) || !a.len().is_multiple_of(channels) {
            return Err("Несовместимые слои сведения".into());
        }
        let rms = |pcm: &[f32]| (pcm.iter().map(|x| x*x).sum::<f32>()/pcm.len().max(1) as f32).sqrt();
        let incoming_gain = (rms(a)/rms(b).max(0.003)).clamp(0.5,2.0);
        let alpha = |hz: f32| 1.0-(-std::f32::consts::TAU*hz/rate as f32).exp();
        let bass_alpha = alpha(160.0);
        let mut bass_a = [0.0;2];
        let mut bass_b = [0.0;2];
        let mut harmonic_bass_a = [0.0;2];
        let mut harmonic_bass_b = [0.0;2];
        let delay_frames = (self.period*0.5*rate as f32).round().max(1.0) as usize;
        let mut echo = vec![0.0;delay_frames*channels];
        let mut echo_pos = 0;
        let delays = [0.0297,0.0371,0.0411,0.0437];
        let mut reverb: Vec<Vec<f32>> = delays.iter().map(|delay| vec![0.0;(rate as f32*delay).round().max(1.0) as usize*channels]).collect();
        let mut positions = [0;4];
        let mut filtered_a = [0.0;2];
        let mut result = Vec::with_capacity(a.len());
        for frame in 0..a.len()/channels {
            let time = frame as f32/rate as f32;
            let t = time/self.length;
            let handoff = smooth(self.cut-self.width*0.5,self.cut+self.width*0.5,time);
            let bass = smooth(self.cut-self.period*3.0,self.cut+self.period*3.0,time);
            let main = smooth(0.0,1.0,t);
            let finish = smooth(0.78,1.0,t);
            let gain_b = incoming_gain+(1.0-incoming_gain)*smooth(0.60,1.0,t);
            let (voice_a,voice_b) = match self.style {
                Style::VocalA => (1.0-smooth(0.48,0.82,t),smooth(0.68,0.98,t)),
                Style::VocalB => (1.0-smooth(0.04,0.34,t),smooth(0.20,0.52,t)),
                _ => (1.0-smooth(0.14,0.52,t),smooth(0.48,0.88,t)),
            };
            let (harmonic_a,harmonic_b) = if self.clash {
                (1.0-smooth(0.0,0.48,t),smooth(0.52,1.0,t))
            } else { (1.0-main,main) };
            let drum_a = (handoff*std::f32::consts::FRAC_PI_2).cos();
            let drum_b = (handoff*std::f32::consts::FRAC_PI_2).sin();
            let wet_gain = if matches!(self.style,Style::FilterReverb|Style::BeatFade) { 0.12 } else { 0.035 };
            for ch in 0..channels {
                let i = frame*channels+ch;
                let x = a[i]-vocals.0[i];
                let y = b[i]-vocals.1[i];
                bass_a[ch] += bass_alpha*(x-bass_a[ch]);
                bass_b[ch] += bass_alpha*(y-bass_b[ch]);
                harmonic_bass_a[ch] += bass_alpha*(beds.0[i]-harmonic_bass_a[ch]);
                harmonic_bass_b[ch] += bass_alpha*(beds.1[i]-harmonic_bass_b[ch]);
                let ha = beds.0[i]-harmonic_bass_a[ch];
                let hb = beds.1[i]-harmonic_bass_b[ch];
                let drums_a = x-bass_a[ch]-ha;
                let drums_b = y-bass_b[ch]-hb;
                let at = (echo_pos+ch)%echo.len();
                let repeated = echo[at];
                echo[at] = ha*(1.0-main)+repeated*0.38;
                let filter_alpha = alpha((18_000.0*0.055_f32.powf(main)).min(rate as f32*0.4));
                filtered_a[ch] += filter_alpha*(ha-filtered_a[ch]);
                let h_out = if matches!(self.style,Style::FilterReverb) { ha+(filtered_a[ch]-ha)*main } else { ha };
                let mut wet = 0.0;
                for (n,line) in reverb.iter_mut().enumerate() {
                    let at = (positions[n]+ch)%line.len();
                    wet += line[at]*0.25;
                    line[at] = h_out*(1.0-main)*0.28+line[at]*0.82;
                }
                let sample = if time >= self.length { b[i] } else {
                    drums_a*drum_a+h_out*harmonic_a+bass_a[ch]*(1.0-bass)+vocals.0[i]*voice_a
                        +gain_b*(drums_b*drum_b+hb*harmonic_b+bass_b[ch]*bass+vocals.1[i]*voice_b)
                        +(repeated+wet*0.7)*wet_gain*smooth(0.0,0.25,t)*(1.0-finish)
                };
                if !sample.is_finite() { return Err("Некорректный звук сведения".into()); }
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
    fn drum_handoff_overlaps_both_decks_for_multiple_beats_without_a_gain_step() {
        let rate = 8000;
        let frames = rate as usize*12;
        let bridge = Bridge { length: 11.8, cut: 5.2, width: 4.0, period: 0.6, style: Style::BassSwap, clash: false };
        let tone = |hz: f32, amp: f32| (0..frames).map(|i| amp*(std::f32::consts::TAU*hz*i as f32/rate as f32).sin()).collect::<Vec<_>>();
        let a = tone(1000.0,0.20);
        let b = tone(1400.0,0.20);
        let zero = vec![0.0;frames];
        let old = bridge.render(&a,&zero,(&zero,&zero),(&zero,&zero),rate,1).unwrap();
        let new = bridge.render(&zero,&b,(&zero,&zero),(&zero,&zero),rate,1).unwrap();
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
        let mixed = bridge.render(&a,&b,(&zero,&zero),(&zero,&zero),rate,1).unwrap();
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
        let bridge = Bridge { length: 11.8, cut: 5.2, width: 4.0, period: 0.6, style: Style::VocalA, clash: false };
        let first = bridge.render(&a,&b,(&va,&vb),(&ha,&hb),rate,1).unwrap();
        let second = Bridge { style: Style::VocalB, ..bridge }.render(&a,&b,(&va,&vb),(&ha,&hb),rate,1).unwrap();
        assert_eq!(first[0],a[0]);
        assert!(first[rate as usize*3..rate as usize*5].iter().zip(&second[rate as usize*3..rate as usize*5]).map(|(a,b)| (a-b).abs()).sum::<f32>()>100.0);
        assert_eq!(&first[frames-400..],&b[frames-400..]);
        assert_eq!(&second[frames-400..],&b[frames-400..]);
    }
}
