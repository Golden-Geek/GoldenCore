use std::path::Path;

use super::{asset::decode_error, decoder::DecodingSession};
use crate::AudioError;

/// A peak waveform in source time. Each bin stores the minimum and maximum
/// sample across all channels, including zero. The last bin may be partial.
#[derive(Debug)]
pub struct AudioFilePeaks {
    pub bin_seconds: f64,
    pub bins: Vec<[f32; 2]>,
}

/// Decode off the realtime thread and retain at most 2048 peak bins, not PCM.
pub fn audio_file_peaks(path: impl AsRef<Path>) -> Result<AudioFilePeaks, AudioError> {
    const LIMIT: usize = 2048;
    let path = path.as_ref();
    let mut decoder = DecodingSession::open(path)?;
    let mut bins = Vec::<[f32; 2]>::with_capacity(LIMIT);
    let mut bin_frames = 32;
    let mut frames = 0;
    let mut peak = [0.0_f32; 2];
    while let Some(chunk) = decoder.next_planar_chunk()? {
        for frame in 0..chunk.first().map_or(0, Vec::len) {
            for channel in &chunk {
                let sample = channel[frame].clamp(-1.0, 1.0);
                peak = [peak[0].min(sample), peak[1].max(sample)];
            }
            frames += 1;
            if frames == bin_frames {
                bins.push(peak);
                frames = 0;
                peak = [0.0; 2];
                if bins.len() == LIMIT {
                    // Coarsen already decoded peaks without seeking or dropping transients.
                    for i in 0..LIMIT / 2 {
                        let (a, b) = (bins[2 * i], bins[2 * i + 1]);
                        bins[i] = [a[0].min(b[0]), a[1].max(b[1])];
                    }
                    bins.truncate(LIMIT / 2);
                    bin_frames *= 2;
                }
            }
        }
    }
    if frames > 0 {
        bins.push(peak);
    }
    if bins.is_empty() {
        return Err(decode_error("audio source decoded no frames", path));
    }
    Ok(AudioFilePeaks {
        bin_seconds: bin_frames as f64 / f64::from(decoder.probe.sample_rate.get()),
        bins,
    })
}
