use std::path::Path;

use koura_media::{FfmpegLogLevel, MediaSource, install_ffmpeg_tracing, video};
use tracing::info;
use tracing_subscriber::FmtSubscriber;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let subscriber = FmtSubscriber::builder()
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;
    install_ffmpeg_tracing(FfmpegLogLevel::Warning)?;

    let input_file = "test.mp4";
    let output_file = "first-frame.png";

    if !Path::new(input_file).exists() {
        eprintln!("input file not found: {input_file}");
        return Ok(());
    }

    let cover = video::inspect(MediaSource::path(input_file)).png().run()?;
    info!("video: {input_file}");
    info!("width: {}", cover.metadata.width);
    info!("height: {}", cover.metadata.height);
    if let Some(duration) = cover.metadata.duration {
        info!("duration: {:.3}s", duration.as_secs_f64());
    }

    cover.image.save(output_file)?;
    info!(
        "first frame saved to: {output_file} ({}x{}, {} bytes)",
        cover.image.width,
        cover.image.height,
        cover.image.data.len()
    );

    Ok(())
}
