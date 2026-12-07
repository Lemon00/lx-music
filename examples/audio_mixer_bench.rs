//! Offline CPU comparison: cargo run --profile release-fast --example
//! audio_mixer_bench -- /path/to/audio (at least 120 seconds).
//! This decodes without a device or GUI; it is not a whole-app CPU measurement.
#[path = "../crates/lx-music-core/src/player/audio_mixer.rs"]
mod audio_mixer;

use rodio::{Decoder, Source};
use std::{fs::File, hint::black_box, io::BufReader, time::Instant};

fn measure(path: &str, blocks: bool) -> (f64, f64) {
    let decoder = Decoder::new(BufReader::new(File::open(path).unwrap())).unwrap();
    let (sink, queue) = rodio::Sink::new_idle();
    sink.append(decoder.convert_samples::<f32>());
    let samples = 120 * 48_000 * 2;
    let mut checksum = 0.0;
    let started = Instant::now();
    let mut data = [0.0f32; 4096];
    if blocks {
        let (input, mut output) = audio_mixer::mixer(2, 48_000);
        assert!(input.add(queue));
        for offset in (0..samples).step_by(data.len()) {
            let count = (samples - offset).min(data.len());
            output.fill(&mut data[..count], |v| v);
            checksum += black_box(&data[..count])
                .iter()
                .map(|&v| v as f64)
                .sum::<f64>();
        }
    } else {
        let (input, mut output) = rodio::dynamic_mixer::mixer::<f32>(2, 48_000);
        input.add(queue);
        for offset in (0..samples).step_by(data.len()) {
            let count = (samples - offset).min(data.len());
            for sample in &mut data[..count] {
                *sample = output.next().unwrap_or(0.0);
            }
            checksum += black_box(&data[..count])
                .iter()
                .map(|&v| v as f64)
                .sum::<f64>();
        }
    }
    (started.elapsed().as_secs_f64(), black_box(checksum))
}

fn main() {
    let path = std::env::args().nth(1).expect("audio file path required");
    println!("run,block_mixer,seconds,checksum");
    for run in 0..6 {
        let order = if run % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        };
        let mut sums = Vec::new();
        for blocks in order {
            let (seconds, sum) = measure(&path, blocks);
            println!("{run},{blocks},{seconds:.6},{sum:.12}");
            sums.push(sum);
        }
        assert!((sums[0] - sums[1]).abs() < 1e-9);
    }
}
