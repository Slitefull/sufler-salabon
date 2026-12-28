//! Listens to what the computer plays, which is the other side of the call.
//! The microphone is never opened.

use std::{
    f64::consts::PI,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::Duration,
};

use cpal::{
    DeviceId, ErrorKind, SampleFormat,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// All that speech recognition needs. The computer's own 48 kHz would triple the traffic, and a
/// slow connection falls behind with that.
pub const SAMPLE_RATE: u32 = 16_000;
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// How often to look whether the sound still comes from the device that plays the call.
const CHECK_EVERY: Duration = Duration::from_millis(500);

pub enum Sound {
    /// One channel, samples from -1 to 1.
    Samples(Vec<f32>),
    /// Nothing can be heard for now. The source keeps trying.
    Failed(String),
    /// Sound comes again after a failure.
    Restored,
}

/// The sound of the computer. It follows the system to other headphones or speakers, and closes
/// when this is dropped.
pub struct Source {
    pub sound: UnboundedReceiver<Sound>,
    /// The thread that owns the stream waits on the other end of this.
    pub _open: Sender<()>,
}

impl Source {
    pub fn open() -> Self {
        let (sender, sound) = unbounded_channel();
        let (open, closed) = mpsc::channel();
        // Streams can't move between threads on every system, so one thread opens and closes them.
        std::thread::spawn(move || keep_open(&sender, &closed));
        Self { sound, _open: open }
    }
}

fn keep_open(sender: &UnboundedSender<Sound>, closed: &Receiver<()>) {
    let mut failed = false;
    loop {
        let pause = match OpenStream::new(sender) {
            Ok(stream) => {
                if std::mem::take(&mut failed) {
                    let _ = sender.send(Sound::Restored);
                }
                while !stream.is_over() {
                    if is_closed(closed, CHECK_EVERY) {
                        return;
                    }
                }
                Duration::ZERO
            }
            Err(reason) => {
                failed = true;
                let _ = sender.send(Sound::Failed(reason));
                RETRY_AFTER
            }
        };
        if is_closed(closed, pause) {
            return;
        }
    }
}

fn is_closed(closed: &Receiver<()>, wait: Duration) -> bool {
    closed.recv_timeout(wait) != Err(RecvTimeoutError::Timeout)
}

struct OpenStream {
    device: Option<DeviceId>,
    failure: Receiver<()>,
    _stream: cpal::Stream,
}

impl OpenStream {
    fn new(sender: &UnboundedSender<Sound>) -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("Не знайшов динаміків чи навушників.")?;
        let id = device.id().ok();
        let config = device
            .default_loopback_config()
            .map_err(|e| format!("Цей пристрій не дає слухати системний звук: {e}"))?;
        if config.sample_format() != SampleFormat::F32 {
            return Err(format!(
                "Непідтримуваний формат звуку: {}",
                config.sample_format()
            ));
        }

        let channels = usize::from(config.channels());
        let mut resampler = Resampler::new(config.sample_rate(), SAMPLE_RATE);
        let sender = sender.clone();
        let (failed, failure) = mpsc::channel();

        let stream = device
            .build_loopback_stream::<f32, _, _>(
                config.into(),
                move |samples, _| {
                    let mono = to_mono(samples, channels);
                    let _ = sender.send(Sound::Samples(resampler.process(&mono)));
                },
                move |error| match error.kind() {
                    ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
                    _ => {
                        let _ = failed.send(());
                    }
                },
                Some(OPEN_TIMEOUT),
            )
            .map_err(|e| format!("Не вдалося відкрити системний звук: {e}"))?;
        stream
            .start()
            .map_err(|e| format!("Не вдалося почати слухати: {e}"))?;
        Ok(Self {
            device: id,
            failure,
            _stream: stream,
        })
    }

    /// The stream broke, or the system now plays through another device. A stream stays with its
    /// device and would hear nothing any more, without an error.
    fn is_over(&self) -> bool {
        let current = cpal::default_host()
            .default_output_device()
            .and_then(|device| device.id().ok());
        self.failure.try_recv().is_ok() || (current.is_some() && current != self.device)
    }
}

/// A call plays through two channels at most. If the device has more, the silent ones must not make
/// it quieter.
fn to_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels.min(2) as f32)
        .collect()
}

/// Changes the sample rate. Sounds that are too high for the new rate are filtered out first,
/// or they would come back as noise.
struct Resampler {
    /// How far the input moves with each output sample: whole samples and parts of one.
    step: (usize, usize),
    /// A filter for every part of a sample where an output sample can lie.
    filters: Vec<Vec<f32>>,
    /// The input that is still needed, the part of a sample reached, and the input to skip.
    input: Vec<f32>,
    part: usize,
    skip: usize,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        let divisor = gcd(from, to);
        let parts = (to / divisor) as usize;
        let step = (from / divisor) as usize;
        let filters = if from == to {
            vec![vec![1.0]]
        } else {
            let cutoff = 0.92 * (f64::from(to) / f64::from(from)).min(1.0);
            (0..parts)
                .map(|part| low_pass(cutoff, part as f64 / parts as f64))
                .collect()
        };
        Self {
            step: (step / parts, step % parts),
            filters,
            input: Vec::new(),
            part: 0,
            skip: 0,
        }
    }

    fn process(&mut self, samples: &[f32]) -> Vec<f32> {
        self.input.extend_from_slice(samples);
        let mut output = Vec::new();
        while let Some(input) = self.input.get(self.skip..)
            && input.len() >= self.filters[self.part].len()
        {
            let filter = &self.filters[self.part];
            output.push(filter.iter().zip(input).map(|(a, b)| a * b).sum());
            self.skip += self.step.0;
            self.part += self.step.1;
            if self.part >= self.filters.len() {
                self.part -= self.filters.len();
                self.skip += 1;
            }
        }
        let used = self.skip.min(self.input.len());
        self.input.drain(..used);
        self.skip -= used;
        output
    }
}

/// A windowed sinc filter. The cutoff is a share of the highest frequency, and the centre lies
/// `shift` samples after the middle.
fn low_pass(cutoff: f64, shift: f64) -> Vec<f32> {
    let half = (16.0 / cutoff).ceil();
    let taps: Vec<f64> = (1..2 * half as usize)
        .map(|index| {
            let x = index as f64 - half - shift;
            let sinc = if x == 0.0 {
                1.0
            } else {
                (PI * cutoff * x).sin() / (PI * cutoff * x)
            };
            let window = if x.abs() < half {
                0.5 + 0.5 * (PI * x / half).cos()
            } else {
                0.0
            };
            sinc * window
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter().map(|tap| (tap / sum) as f32).collect()
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The loudest sample, from 0 to 1.
pub fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0_f32, |max, sample| max.max(sample.abs()))
        .min(1.0)
}

/// Appends samples as 16-bit little-endian PCM.
pub fn append_pcm(pcm: &mut Vec<u8>, samples: &[f32]) {
    pcm.extend(samples.iter().flat_map(|sample| {
        let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        value.to_le_bytes()
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_is_the_average_of_the_channels() {
        assert_eq!(to_mono(&[1.0, 0.0, -0.5, -0.5], 2), [0.5, -0.5]);
        assert_eq!(to_mono(&[0.25, 0.75], 1), [0.25, 0.75]);
        assert_eq!(to_mono(&[0.5, 0.25, 0.0, 0.0, 0.0, 0.0], 6), [0.375]);
    }

    /// A second of a tone after resampling to 16 kHz in uneven pieces, without its edges.
    fn resampled_tone(rate: u32, frequency: f64) -> Vec<f32> {
        let tone: Vec<f32> = (0..rate)
            .map(|n| (2.0 * PI * frequency * f64::from(n) / f64::from(rate)).sin() as f32)
            .collect();
        let mut resampler = Resampler::new(rate, SAMPLE_RATE);
        let mut output = Vec::new();
        for piece in tone.chunks(479) {
            output.extend(resampler.process(piece));
        }
        assert!(
            (15_900..=16_000).contains(&output.len()),
            "{}",
            output.len()
        );
        output[100..15_800].to_vec()
    }

    #[test]
    fn resampling_keeps_speech_and_drops_what_is_too_high() {
        // A headset plays at 8 kHz while its microphone is on.
        for rate in [8_000, 44_100, 48_000, 96_000] {
            let highest = f64::from(rate).min(16_000.0) * 0.375;
            for frequency in [200.0, 1_000.0, highest] {
                let tone = resampled_tone(rate, frequency);
                assert!((0.95..1.02).contains(&peak(&tone)), "{rate} {frequency}");
                let crossings = tone
                    .windows(2)
                    .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0);
                let expected = frequency * tone.len() as f64 / 16_000.0;
                assert!((crossings.count() as f64 - expected).abs() <= 1.0);
            }
            if rate > SAMPLE_RATE {
                assert!(peak(&resampled_tone(rate, 10_000.0)) < 0.01, "{rate}");
            }
        }
        let samples = [0.1, -0.7, 0.3];
        assert_eq!(Resampler::new(16_000, 16_000).process(&samples), samples);
    }

    #[test]
    fn pcm_is_little_endian_and_clipped() {
        let mut pcm = vec![9];
        append_pcm(&mut pcm, &[0.0, 1.0, -2.0]);
        assert_eq!(pcm, [9, 0x00, 0x00, 0xff, 0x7f, 0x01, 0x80]);
    }

    #[test]
    fn peak_ignores_the_sign() {
        assert_eq!(peak(&[0.1, -0.6, 0.3]), 0.6);
        assert_eq!(peak(&[]), 0.0);
        assert_eq!(peak(&[-3.0]), 1.0);
    }
}
