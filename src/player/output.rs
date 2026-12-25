use rodio::Source;
use std::time::Duration;

pub(super) struct Stream {
    queue: rodio::queue::SourcesQueueOutput<f32>,
    channels: u16,
    rate: u32,
    priming: u16,
}

impl Stream {
    pub(super) fn new(
        queue: rodio::queue::SourcesQueueOutput<f32>,
        format: &impl Source<Item = f32>,
    ) -> Self {
        Self {
            queue,
            channels: format.channels(),
            rate: format.sample_rate(),
            priming: 2 * format.channels(),
        }
    }
}

impl Iterator for Stream {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.priming != 0 {
            self.priming -= 1;
            return Some(0.0);
        }
        self.queue.next()
    }
}

impl Source for Stream {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

use crate::audio_decoder::Decoder;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{sync_channel, Receiver, TryRecvError},
    Arc,
};

#[derive(Clone, Default)]
pub(super) struct Health {
    silence: Arc<AtomicU64>,
    rate: u64,
    pub(super) speed: f32,
    failed: Arc<AtomicBool>,
}

impl Health {
    pub(super) fn gap(&self) -> f32 {
        self.silence.load(Ordering::Relaxed) as f32 / self.rate.max(1) as f32
    }
    pub(super) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

struct Block {
    data: [f32; 1024],
    len: usize,
}

pub(super) struct Buffered {
    queue: Receiver<Block>,
    current: Block,
    offset: usize,
    channels: u16,
    rate: u32,
    duration: Option<Duration>,
    health: Health,
    silent: usize,
    fade: usize,
}

fn stretch_stream(
    src: &mut impl Iterator<Item = f32>,
    channels: usize,
    rate: u32,
    speed: f32,
    mut emit: impl FnMut(&[f32]) -> bool,
) {
    let mut stretch = signalsmith_stretch::Stretch::preset_default(channels as u32, rate);
    let mut skip = stretch.output_latency();
    let mut input = vec![0.0; stretch.input_latency() * channels];
    let mut output = vec![0.0; 512 * channels];
    let mut read = |dst: &mut [f32]| {
        let mut n = 0;
        for x in dst.iter_mut() {
            let Some(v) = src.next() else { break };
            *x = v;
            n += 1;
        }
        dst[n..].fill(0.0);
        n / channels
    };
    let mut total = read(&mut input) as u64;
    stretch.seek(&input, f64::from(speed));
    input.resize((512.0 * speed) as usize * channels, 0.0);
    let mut written = 0;
    loop {
        let frames = read(&mut input);
        total += frames as u64;
        let limit = (total as f64 / f64::from(speed)).round() as u64;
        if written >= limit && frames == 0 {
            break;
        }
        stretch.process(&input, &mut output);
        let start = skip.min(512);
        skip -= start;
        let n = (512 - start).min(limit.saturating_sub(written) as usize);
        if n > 0 && !emit(&output[start * channels..(start + n) * channels]) {
            break;
        }
        written += n as u64;
    }
}

impl Buffered {
    pub(super) fn new(mut src: Decoder, health: &mut Health, speed: f32) -> Self {
        let channels = src.channels();
        let rate = src.sample_rate();
        let duration = src.total_duration().map(|d| d.div_f32(speed));
        *health = Health {
            speed,
            rate: u64::from(rate) * u64::from(channels),
            ..Default::default()
        };
        let failed = health.failed.clone();
        let (send, queue) = sync_channel(32);
        std::thread::spawn(move || {
            let count = 1024 / usize::from(channels) * usize::from(channels);
            if speed != 1.0 {
                stretch_stream(&mut src, usize::from(channels), rate, speed, |samples| {
                    for chunk in samples.chunks(count) {
                        let mut block = Block {
                            data: [0.0; 1024],
                            len: chunk.len(),
                        };
                        block.data[..chunk.len()].copy_from_slice(chunk);
                        if send.send(block).is_err() {
                            return false;
                        }
                    }
                    true
                });
                if src.failed() {
                    failed.store(true, Ordering::Release);
                }
                return;
            }
            loop {
                let mut block = Block {
                    data: [0.0; 1024],
                    len: 0,
                };
                for x in &mut block.data[..count] {
                    let Some(v) = src.next() else { break };
                    *x = v;
                    block.len += 1;
                }
                let last = block.len < count;
                if last && src.failed() {
                    failed.store(true, Ordering::Release);
                }
                if block.len == 0 || send.send(block).is_err() || last {
                    break;
                }
            }
        });
        Self {
            queue,
            current: Block {
                data: [0.0; 1024],
                len: 0,
            },
            offset: 0,
            channels,
            rate,
            duration,
            health: health.clone(),
            silent: 0,
            fade: 0,
        }
    }
}

impl Iterator for Buffered {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.offset == self.current.len && self.silent == 0 {
            match self.queue.try_recv() {
                Ok(block) => {
                    self.current = block;
                    self.offset = 0;
                }
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => {
                    self.silent = usize::from(self.channels) * 32;
                    self.health
                        .silence
                        .fetch_add(self.silent as u64, Ordering::Relaxed);
                    self.fade = self.silent;
                }
            }
        }
        if self.silent > 0 {
            self.silent -= 1;
            return Some(0.0);
        }
        let mut value = self.current.data[self.offset];
        self.offset += 1;
        if self.fade > 0 {
            self.fade -= 1;
            value *= 1.0 - (self.fade / usize::from(self.channels)) as f32 / 32.0;
        }
        Some(value)
    }
}

impl Source for Buffered {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        self.duration
    }
}

#[cfg(test)]
mod speed_tests {
    use super::*;
    #[test]
    fn preserves_pitch_stereo_and_track_length() {
        for speed in [0.75, 1.25, 1.5, 2.0] {
            let frames = 88_337;
            let mut input = (0..frames).flat_map(|i| {
                let x = (i as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin() * 0.5;
                [x, x]
            });
            let mut audio = Vec::new();
            stretch_stream(&mut input, 2, 44100, speed, |block| {
                audio.extend_from_slice(block);
                true
            });
            assert_eq!(
                audio.len(),
                (frames as f64 / f64::from(speed)).round() as usize * 2
            );
            assert!(audio
                .as_chunks::<2>()
                .0
                .iter()
                .all(|p| p[0].is_finite() && (p[0] - p[1]).abs() < 0.01));
            let middle = &audio[10000..audio.len() - 10000];
            let hz = middle
                .windows(3)
                .step_by(2)
                .filter(|v| v[0] <= 0.0 && v[2] > 0.0)
                .count() as f32
                * 88200.0
                / middle.len() as f32;
            assert!((hz - 440.0).abs() < 4.0, "{speed}×: {hz} Hz");
        }
    }

    #[test]
    fn partial_blocks_drain_and_cancel() {
        let mut len = 0;
        stretch_stream(&mut [0.1; 99].into_iter(), 1, 48000, 0.75, |data| {
            len += data.len();
            true
        });
        assert_eq!(len, 132);
        let mut called = 0;
        stretch_stream(&mut std::iter::repeat(0.0), 1, 48000, 2.0, |_| {
            called += 1;
            false
        });
        assert_eq!(called, 1);
    }
}
