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

impl Buffered {
    pub(super) fn new(mut src: Decoder, health: &mut Health) -> Self {
        let channels = src.channels();
        let rate = src.sample_rate();
        let duration = src.total_duration();
        *health = Health {
            rate: u64::from(rate) * u64::from(channels),
            ..Default::default()
        };
        let failed = health.failed.clone();
        let (send, queue) = sync_channel(32);
        std::thread::spawn(move || {
            let count = 1024 / usize::from(channels) * usize::from(channels);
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
