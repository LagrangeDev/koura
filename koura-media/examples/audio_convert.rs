use std::{path::Path, time::Instant};

use koura_media::{MediaSource, audio};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input_file = "test.wav";
    if !Path::new(input_file).exists() {
        eprintln!("input file not found: {input_file}");
        return Ok(());
    }

    let output_file = "output_test.pcm";
    let start = Instant::now();
    audio::to_pcm(MediaSource::path(input_file))
        .save(output_file)
        .run()?;
    println!(
        "success: {input_file} -> {output_file} in {:.2?}",
        start.elapsed()
    );
    Ok(())
}
