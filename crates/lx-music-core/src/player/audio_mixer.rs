//! Mix output in device-sized blocks. Pending queues and finished sources are
//! handled once per callback, instead of moving a Vec for every audio sample.
use rodio::{queue::SourcesQueueOutput, source::UniformSourceIterator};
use std::sync::mpsc::{self, Receiver, Sender};

type Samples = UniformSourceIterator<SourcesQueueOutput<f32>, f32>;

pub(super) struct MixerInput {
    sender: Sender<Samples>,
    channels: u16,
    sample_rate: u32,
}

impl MixerInput {
    pub(super) fn add(&self, source: SourcesQueueOutput<f32>) -> bool {
        self.sender
            .send(UniformSourceIterator::new(
                source,
                self.channels,
                self.sample_rate,
            ))
            .is_ok()
    }
}

struct ActiveSource {
    samples: Samples,
    ended: bool,
}

impl ActiveSource {
    #[inline]
    fn sample(&mut self) -> f32 {
        if !self.ended {
            if let Some(sample) = self.samples.next() {
                return sample;
            }
            self.ended = true;
        }
        0.0
    }
}

pub(super) struct OutputMixer {
    pending: Receiver<Samples>,
    sources: Vec<ActiveSource>,
}

pub(super) fn mixer(channels: u16, sample_rate: u32) -> (MixerInput, OutputMixer) {
    let (sender, pending) = mpsc::channel();
    (
        MixerInput {
            sender,
            channels,
            sample_rate,
        },
        OutputMixer {
            pending,
            sources: Vec::with_capacity(2),
        },
    )
}

impl OutputMixer {
    /// CPAL buffers start at an interleaved frame boundary. New queues therefore
    /// start on their first channel, even when attached during an older callback.
    /// Keep both queues alive during an effects rebuild: the paused replacement
    /// must consume callbacks to acknowledge Sink::try_seek before it takes over.
    pub(super) fn fill<T: Copy>(&mut self, data: &mut [T], convert: impl Fn(f32) -> T) {
        self.sources
            .extend(self.pending.try_iter().map(|samples| ActiveSource {
                samples,
                ended: false,
            }));
        match self.sources.as_mut_slice() {
            [] => data.fill(convert(0.0)),
            [source] => {
                for sample in data {
                    *sample = convert(source.sample());
                }
            }
            sources => {
                for sample in data {
                    let sum = sources.iter_mut().map(ActiveSource::sample).sum();
                    *sample = convert(sum);
                }
            }
        }
        self.sources.retain(|source| !source.ended);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn finite_queue(channels: u16, rate: u32, values: Vec<f32>) -> SourcesQueueOutput<f32> {
        let (input, output) = rodio::queue::queue(false);
        input.append(SamplesBuffer::new(channels, rate, values));
        output
    }

    #[test]
    fn blocks_match_rodio_for_resampling_mixing_and_late_sources() {
        let (input, mut output) = mixer(2, 48_000);
        let (reference_input, mut reference) = rodio::dynamic_mixer::mixer::<f32>(2, 48_000);
        for block in 0..12 {
            if block == 0 || block == 3 {
                // Mono at a different rate, then stereo with distinct channels.
                let channels = if block == 0 { 1 } else { 2 };
                let rate = if block == 0 { 44_100 } else { 48_000 };
                let values: Vec<_> = (0..70).map(|n| (n % 11) as f32 / 16.0 - 0.25).collect();
                assert!(input.add(finite_queue(channels, rate, values.clone())));
                reference_input.add(finite_queue(channels, rate, values));
            }
            let mut actual = [0.0; 24];
            output.fill(&mut actual, |v| v);
            let expected: Vec<_> = (0..24).map(|_| reference.next().unwrap_or(0.0)).collect();
            assert_eq!(actual.as_slice(), expected, "block {block}");
        }
        assert!(output.sources.is_empty());
    }

    #[test]
    fn sink_pause_resume_and_drop_keep_the_output_silent() {
        let (input, mut output) = mixer(2, 48_000);
        let (sink, queue) = rodio::Sink::new_idle();
        sink.append(SamplesBuffer::new(2, 48_000, vec![0.25; 48_000]));
        assert!(input.add(queue));
        let mut block = [0.0; 2048];
        output.fill(&mut block, |v| v);
        assert!(block.iter().any(|&v| v > 0.0));
        sink.pause();
        // Controls and resampling buffers take effect within the next block.
        output.fill(&mut block, |v| v);
        output.fill(&mut block, |v| v);
        assert!(block.iter().all(|&v| v == 0.0));
        sink.play();
        output.fill(&mut block, |v| v);
        assert!(block.iter().any(|&v| v > 0.0));
        drop(sink);
        output.fill(&mut block, |v| v);
        output.fill(&mut block, |v| v);
        assert!(block.iter().all(|&v| v == 0.0));
        assert!(output.sources.is_empty());
    }
}
