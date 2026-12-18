//! Low-latency playback of the model's speech through the default output
//! device. Audio is queued in memory only and can be flushed at once when
//! the user talks over the model.

use super::Resampler;
use anyhow::{Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Output latency above this is treated as a bad reading.
const MAX_LATENCY: Duration = Duration::from_secs(1);

struct Queue {
    /// Mono samples at the device rate.
    samples: VecDeque<f32>,
    resampler: Option<Resampler>,
    /// Bumped by `flush`, so audio resampled across a flush is dropped.
    generation: u64,
    /// When the last sample handed to the device comes out of the speaker.
    /// The device (Bluetooth most of all) plays on after the queue empties.
    audible_until: Option<Instant>,
}

struct Shared {
    queue: Mutex<Queue>,
    device_rate: u32,
}

/// Plays PCM16 through the default output device. Cheap to share across
/// threads (`Send + Sync`); the cpal stream lives on its own thread and
/// stops when the `Player` is dropped.
pub struct Player {
    shared: Arc<Shared>,
    /// Dropping this ends the stream thread.
    _stop: crossbeam_channel::Sender<()>,
}

impl Player {
    pub fn new() -> Result<Self> {
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<Arc<Shared>>>(1);
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(0);
        std::thread::Builder::new()
            .name("realtime-player".into())
            .spawn(move || {
                let stream = match build_stream() {
                    Ok((stream, shared)) => {
                        let _ = ready_tx.send(Ok(shared));
                        stream
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                // Park until the Player is dropped (the sender disconnects).
                let _ = stop_rx.recv();
                drop(stream);
            })?;
        let shared = ready_rx
            .recv()
            .map_err(|_| anyhow!("audio output thread ended unexpectedly"))??;
        Ok(Self { shared, _stop: stop_tx })
    }

    /// Queue PCM16 mono audio recorded at `rate`.
    pub fn play(&self, pcm: &[i16], rate: u32) {
        if pcm.is_empty() || rate == 0 {
            return;
        }
        let input: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        let to = self.shared.device_rate;
        // Resample outside the lock the audio callback takes.
        let (mut resampler, generation) = {
            let mut q = self.shared.queue.lock();
            let r = match q.resampler.take() {
                Some(r) if r.from == rate && r.to == to => r,
                _ => Resampler::new(rate, to),
            };
            (r, q.generation)
        };
        let out = resampler.process(&input);
        let mut q = self.shared.queue.lock();
        if q.generation == generation {
            q.samples.extend(out);
            q.resampler = Some(resampler);
        }
    }

    /// Drop everything queued, immediately.
    pub fn flush(&self) {
        let mut q = self.shared.queue.lock();
        q.samples.clear();
        q.resampler = None;
        q.generation += 1;
        q.audible_until = None;
    }

    /// Whether the speaker is still playing: audio is queued, or the
    /// device hasn't finished what it was given.
    pub fn is_playing(&self) -> bool {
        let q = self.shared.queue.lock();
        !q.samples.is_empty() || q.audible_until.is_some_and(|t| Instant::now() < t)
    }
}

fn build_stream() -> Result<(cpal::Stream, Arc<Shared>)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no audio output device found"))?;
    let supported = device.default_output_config()?;
    let channels = supported.channels().max(1) as usize;
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue { samples: VecDeque::new(), resampler: None, generation: 0, audible_until: None }),
        device_rate: supported.sample_rate(),
    });
    let config = supported.config();
    let err = |e| log::warn!("speaker: {e}");
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            let s = shared.clone();
            device.build_output_stream(
                config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    fill(&s, data, channels, latency(info), |x| x)
                },
                err,
                None,
            )?
        }
        cpal::SampleFormat::I16 => {
            let s = shared.clone();
            device.build_output_stream(
                config,
                move |data: &mut [i16], info: &cpal::OutputCallbackInfo| {
                    fill(&s, data, channels, latency(info), super::f32_to_i16)
                },
                err,
                None,
            )?
        }
        cpal::SampleFormat::U16 => {
            let s = shared.clone();
            device.build_output_stream(
                config,
                move |data: &mut [u16], info: &cpal::OutputCallbackInfo| {
                    fill(&s, data, channels, latency(info), |x| ((x.clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16)
                },
                err,
                None,
            )?
        }
        other => bail!("unsupported speaker sample format {other:?}"),
    };
    stream.play()?;
    Ok((stream, shared))
}

/// How long until what this callback writes is heard: the device's buffer,
/// its reported latency and safety offset.
fn latency(info: &cpal::OutputCallbackInfo) -> Duration {
    let t = info.timestamp();
    t.playback.duration_since(t.callback).min(MAX_LATENCY)
}

/// Audio callback: pop queued samples into the interleaved buffer, silence
/// when the queue runs dry. Holds the lock only for the copy.
fn fill<T: Copy>(shared: &Shared, data: &mut [T], channels: usize, latency: Duration, conv: impl Fn(f32) -> T) {
    let mut q = shared.queue.lock();
    let mut played = 0usize;
    for frame in data.chunks_mut(channels) {
        let v = match q.samples.pop_front() {
            Some(x) => {
                played += 1;
                x
            }
            None => 0.0,
        };
        frame.fill(conv(v));
    }
    if played > 0 {
        let rate = f64::from(shared.device_rate.max(1));
        q.audible_until = Some(Instant::now() + latency + Duration::from_secs_f64(played as f64 / rate));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(rate: u32) -> Shared {
        Shared {
            queue: Mutex::new(Queue { samples: VecDeque::new(), resampler: None, generation: 0, audible_until: None }),
            device_rate: rate,
        }
    }

    #[test]
    fn fill_duplicates_channels_and_pads_with_silence() {
        let s = shared(48_000);
        s.queue.lock().samples.extend([0.5, -0.5]);
        let mut out = [9.0f32; 6];
        fill(&s, &mut out, 2, Duration::ZERO, |x| x);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5, 0.0, 0.0]);
        assert!(s.queue.lock().samples.is_empty());
    }

    #[test]
    fn still_playing_until_the_speaker_catches_up() {
        // The queue is empty once the device has the samples, but the
        // speaker plays them a little later: the microphone must stay muted.
        let p = Player {
            shared: Arc::new(shared(1_000)),
            _stop: crossbeam_channel::bounded(0).0,
        };
        p.shared.queue.lock().samples.extend([0.1; 10]);
        let mut out = [0.0f32; 10];
        fill(&p.shared, &mut out, 1, Duration::from_millis(200), |x| x);
        assert!(p.shared.queue.lock().samples.is_empty());
        assert!(p.is_playing(), "the device is still playing what it was given");
        let until = p.shared.queue.lock().audible_until.expect("set");
        let ahead = until.saturating_duration_since(Instant::now());
        assert!(ahead > Duration::from_millis(150) && ahead <= Duration::from_millis(210), "{ahead:?}");
        // Silence afterwards doesn't push the end out.
        fill(&p.shared, &mut out, 1, Duration::from_millis(200), |x| x);
        assert_eq!(p.shared.queue.lock().audible_until, Some(until));
        // Cutting the model off unmutes at once.
        p.flush();
        assert!(!p.is_playing());
    }

    #[test]
    fn queue_resamples_to_device_rate_and_flushes() {
        // Exercise play/flush without opening a device.
        let p = Player {
            shared: Arc::new(shared(48_000)),
            _stop: crossbeam_channel::bounded(0).0,
        };
        p.play(&[1000; 2400], 24_000);
        let n = p.shared.queue.lock().samples.len();
        assert!((n as i64 - 4800).abs() <= 2, "{n}");
        assert!(p.is_playing());
        p.flush();
        assert!(!p.is_playing());
    }
}
