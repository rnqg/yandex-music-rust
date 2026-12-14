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
