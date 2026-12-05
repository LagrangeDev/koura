//! Multimedia processing library for `koura`, providing ergonomic `FFmpeg` audio/video
//! pipelines, lightweight image header probing, RFC 4867 AMR inspection, optional `tracing` log
//! bridging, optional SILK v3 voice encoding/decoding/inspection, and optional `tokio` async
//! execution via [`IntoFuture`](std::future::IntoFuture).
//!
//! # Architecture
//!
//! Domain operations live under dedicated modules:
//!
//! - `amr` (`feature = "voice-inspect"`): inspect RFC 4867 AMR-NB / AMR-WB streams and compute
//!   exact durations without `FFmpeg`.
//! - [`audio`]: PCM specifications ([`audio::PcmSpec`], [`audio::PcmAudio`]), and with
//!   `feature = "ffmpeg"`, probe audio metadata ([`audio::probe`]) and decode/resample to `s16le`
//!   PCM ([`audio::to_pcm`]).
//! - `image` (`feature = "image"`): probe image format and dimensions without decoding pixels.
//! - `silk` (`feature = "voice-inspect"` for pure-Rust frame scanning; `feature = "silk"` for
//!   encoding/decoding via `silk-codec` and arbitrary audio transcoding with `feature = "ffmpeg"`).
//! - `video` (`feature = "ffmpeg"`): probe video metadata ([`video::probe`]), extract covers
//!   ([`video::cover`]), single-pass inspection ([`video::inspect`]), and reusable sessions
//!   ([`video::Video`]).
//! - `voice` (`feature = "voice-inspect"`): unified pure-Rust duration/metadata inspection for
//!   SILK v3 and AMR streams.
//!
//! Every request builder supports synchronous execution via `.run()`, and when the `tokio` feature
//! is enabled, can be directly `.await`ed on a Tokio runtime (dispatched to
//! `tokio::task::spawn_blocking`).

#[cfg(feature = "voice-inspect")]
pub mod amr;
pub mod audio;
pub mod error;
#[cfg(feature = "ffmpeg")]
mod ffmpeg;
#[cfg(feature = "image")]
pub mod image;
#[cfg(feature = "voice-inspect")]
pub mod silk;
pub mod source;
#[cfg(feature = "tokio")]
mod task;
#[cfg(feature = "ffmpeg")]
pub mod video;
#[cfg(feature = "voice-inspect")]
pub mod voice;

pub use error::{MediaError, Result};
#[cfg(all(feature = "ffmpeg", feature = "tracing"))]
pub use ffmpeg::tracing::install_ffmpeg_tracing;
#[cfg(feature = "ffmpeg")]
pub use ffmpeg::{FfmpegLogLevel, set_ffmpeg_log_level};
pub use source::MediaSource;
#[cfg(feature = "tokio")]
pub use task::MediaFuture;

#[cfg(all(test, feature = "ffmpeg"))]
mod tests {
    use std::f64::consts::TAU;

    use ffmpeg_next as ffmpeg;

    use super::*;

    /// Synthesizes a valid RIFF/WAVE `s16le` buffer completely in memory for deterministic tests.
    fn make_wav_bytes(sample_rate: u32, channels: u16, duration_ms: u32, freq_hz: f64) -> Vec<u8> {
        let frames = (u64::from(sample_rate) * u64::from(duration_ms)) / 1000;
        let frames_usize = usize::try_from(frames).unwrap();
        let data_len = u32::try_from(frames_usize * usize::from(channels) * 2).unwrap();
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;

        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());

        for i in 0..frames_usize {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f64 / f64::from(sample_rate);
            #[allow(clippy::cast_possible_truncation)]
            let sample = ((TAU * freq_hz * t).sin() * 10_000.0) as i16;
            for _ in 0..channels {
                wav.extend_from_slice(&sample.to_le_bytes());
            }
        }

        wav
    }

    #[test]
    fn audio_probe_and_downsample_from_memory_wav() {
        let wav = make_wav_bytes(44_100, 2, 200, 440.0);

        let meta = audio::probe(MediaSource::bytes(wav.clone()).with_hint("tone.wav"))
            .run()
            .unwrap();
        assert_eq!(meta.sample_rate, 44_100);
        assert_eq!(meta.channels, 2);
        assert_eq!(meta.codec.as_deref(), Some("pcm_s16le"));

        let pcm = audio::to_pcm(MediaSource::bytes(wav).with_hint("tone.wav"))
            .run()
            .unwrap();
        assert_eq!(pcm.spec, audio::PcmSpec::SILK);
        // 200 ms @ 24 kHz mono s16le = 4800 samples = 9600 bytes (allow small resampler filter delay)
        assert!(
            pcm.data.len() >= 9000 && pcm.data.len() <= 10_200,
            "pcm len={}",
            pcm.data.len()
        );
        assert_eq!(pcm.data.len() % 2, 0);
        assert!(pcm.duration().as_millis() >= 185 && pcm.duration().as_millis() <= 215);
    }

    #[test]
    fn audio_upsample_and_stream_writer() {
        let wav = make_wav_bytes(8_000, 1, 200, 300.0);
        let mut streamed = Vec::new();
        audio::to_pcm(MediaSource::bytes(wav).with_hint("low.wav"))
            .sample_rate(48_000)
            .channels(2)
            .write_to(&mut streamed)
            .unwrap();

        // 200 ms @ 48 kHz stereo s16le = 9600 frames * 4 bytes = 38_400 bytes
        assert!(
            streamed.len() >= 36_000 && streamed.len() <= 40_000,
            "streamed len={}",
            streamed.len()
        );
        assert_eq!(streamed.len() % 4, 0);
    }

    #[test]
    fn pcm_spec_rejects_invalid_values() {
        let wav = make_wav_bytes(16_000, 1, 40, 440.0);

        assert!(matches!(
            audio::to_pcm(MediaSource::bytes(wav.clone()).with_hint("a.wav"))
                .sample_rate(0)
                .run(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            audio::to_pcm(MediaSource::bytes(wav).with_hint("a.wav"))
                .channels(0)
                .run(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            audio::PcmSpec::new(24_000, 9).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
    }

    #[test]
    fn video_dimension_scaling_and_cover_encoding() {
        crate::ffmpeg::ensure_initialized().unwrap();

        assert_eq!(
            video::frame::compute_target_dimensions(1920, 1080, Some(640), Some(640), false)
                .unwrap(),
            (640, 360)
        );
        // Never upscales smaller video.
        assert_eq!(
            video::frame::compute_target_dimensions(320, 240, Some(640), Some(640), false).unwrap(),
            (320, 240)
        );
        // JPEG even alignment handles odd source dimensions and odd limits without exceeding limit.
        assert_eq!(
            video::frame::compute_target_dimensions(63, 47, None, None, true).unwrap(),
            (62, 46)
        );
        assert_eq!(
            video::frame::compute_target_dimensions(100, 100, Some(33), Some(33), true).unwrap(),
            (32, 32)
        );
        assert!(matches!(
            video::frame::compute_target_dimensions(100, 100, Some(1), None, true),
            Err(MediaError::InvalidConfig(_))
        ));

        // Synthetic 64x48 RGB24 frame encoded to PNG and quality-controlled scaled JPEG.
        let mut frame = ffmpeg::util::frame::Video::new(ffmpeg::format::Pixel::RGB24, 64, 48);
        for (idx, byte) in frame.data_mut(0).iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let val = ((idx * 17) % 251) as u8;
            *byte = val;
        }

        let png = video::frame::encode_video_frame(&frame, video::CoverOptions::png()).unwrap();
        assert_eq!(png.width, 64);
        assert_eq!(png.height, 48);
        assert_eq!(png.format, video::ImageFormat::Png);
        assert!(png.data.starts_with(b"\x89PNG\r\n\x1a\n"));

        let jpeg_high = video::frame::encode_video_frame(
            &frame,
            video::CoverOptions::jpeg()
                .max_dimensions(32, 32)
                .jpeg_quality(95),
        )
        .unwrap();
        let jpeg_low = video::frame::encode_video_frame(
            &frame,
            video::CoverOptions::jpeg()
                .max_dimensions(32, 32)
                .jpeg_quality(10),
        )
        .unwrap();
        assert_eq!(jpeg_high.width, 32);
        assert_eq!(jpeg_high.height, 24);
        assert_eq!(jpeg_high.format, video::ImageFormat::Jpeg);
        assert!(jpeg_high.data.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(jpeg_low.data.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(
            jpeg_high.data.len() >= jpeg_low.data.len(),
            "high={} low={}",
            jpeg_high.data.len(),
            jpeg_low.data.len()
        );

        assert!(matches!(
            video::CoverOptions::jpeg().jpeg_quality(0).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            video::CoverOptions::jpeg().jpeg_quality(101).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
    }

    /// Minimal valid 4x4 `GIF89a` image (100 ms frame delay) synthesized purely in memory so
    /// `FFmpeg`'s `gif` demuxer/decoder can be tested deterministically end-to-end.
    fn make_gif_bytes() -> Vec<u8> {
        // GIF89a header + 4x4 LSD (2-color GCT) + GCT (red, blue) + GCE (100ms) + 4x4 image + trailer
        vec![
            b'G', b'I', b'F', b'8', b'9', b'a', // Header
            0x04, 0x00, 0x04, 0x00, // Width=4, Height=4
            0x80, 0x00, 0x00, // GCT flag=1, size=2 entries
            0xFF, 0x00, 0x00, // Color 0: red
            0x00, 0x00, 0xFF, // Color 1: blue
            0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00, // GCE: delay=10 (100 ms)
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x04, 0x00,
            0x00, // Image descriptor 4x4
            0x02, // LZW minimum code size = 2
            0x05, 0x84, 0x8F, 0xA9, 0xCB, 0xED,
            0x00, // LZW compressed 16 pixels + block terminator
            0x3B, // Trailer
        ]
    }

    #[test]
    fn video_session_probe_cover_and_reuse() {
        let gif = make_gif_bytes();

        let meta = video::probe(MediaSource::bytes(gif.clone()).with_hint("clip.gif"))
            .run()
            .unwrap();
        assert_eq!(meta.width, 4);
        assert_eq!(meta.height, 4);
        assert_eq!(meta.codec.as_deref(), Some("gif"));

        // Verify stateful Video session can extract covers repeatedly without failing after EOF.
        let mut session =
            video::Video::open(MediaSource::bytes(gif.clone()).with_hint("clip.gif")).unwrap();
        let first_png = session.extract_cover(video::CoverOptions::png()).unwrap();
        assert!(first_png.data.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!((first_png.width, first_png.height), (4, 4));

        let second_jpeg = session
            .extract_cover(
                video::CoverOptions::jpeg()
                    .max_dimensions(2, 2)
                    .at(std::time::Duration::from_secs(10)),
            )
            .unwrap();
        assert!(second_jpeg.data.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert_eq!((second_jpeg.width, second_jpeg.height), (2, 2));

        let inspected = video::inspect(MediaSource::bytes(gif).with_hint("clip.gif"))
            .png()
            .run()
            .unwrap();
        assert_eq!(inspected.metadata.width, 4);
        assert_eq!(inspected.image.format, video::ImageFormat::Png);
    }

    #[test]
    fn set_log_level_succeeds() {
        set_ffmpeg_log_level(FfmpegLogLevel::Error).unwrap();
    }

    #[cfg(feature = "tracing")]
    #[test]
    fn install_tracing_bridge_succeeds() {
        install_ffmpeg_tracing(FfmpegLogLevel::Warning).unwrap();
        install_ffmpeg_tracing(FfmpegLogLevel::Error).unwrap();
    }

    #[cfg(feature = "silk")]
    #[test]
    fn silk_encode_decode_and_direct_pcm_roundtrip() {
        let wav = make_wav_bytes(16_000, 1, 200, 520.0);
        let encoded = silk::encode(MediaSource::bytes(wav).with_hint("voice.wav"))
            .run()
            .unwrap();

        assert!(silk::is_silk(&encoded.data));
        assert_eq!(encoded.format(), silk::SilkFormat::Tencent);
        assert!(encoded.duration().as_millis() >= 180 && encoded.duration().as_millis() <= 240);

        let info = silk::inspect(&encoded.data).unwrap();
        assert_eq!(info, encoded.info);

        let decoded = silk::decode(encoded.data.clone()).run().unwrap();
        assert_eq!(decoded.spec, audio::PcmSpec::SILK);
        assert!(!decoded.data.is_empty());
        assert_eq!(decoded.data.len() % 2, 0);

        let reencoded = silk::encode_pcm(decoded.data)
            .format(silk::SilkFormat::Standard)
            .run()
            .unwrap();
        assert_eq!(reencoded.format(), silk::SilkFormat::Standard);
        assert!(silk::is_silk(&reencoded.data));

        // Invalid SILK configs are rejected cleanly.
        assert!(matches!(
            silk::SilkEncodeOptions::default()
                .sample_rate(11_025)
                .validate(),
            Err(MediaError::InvalidConfig(_))
        ));
        assert!(matches!(
            silk::SilkEncodeOptions::default().complexity(3).validate(),
            Err(MediaError::InvalidConfig(_))
        ));
    }

    #[cfg(feature = "tokio")]
    #[tokio::test]
    async fn async_audio_into_future_pipeline() {
        let wav = make_wav_bytes(48_000, 2, 160, 440.0);
        let meta = audio::probe(MediaSource::bytes(wav.clone()).with_hint("async.wav"))
            .await
            .unwrap();
        assert_eq!(meta.sample_rate, 48_000);

        let pcm = audio::to_pcm(MediaSource::bytes(wav).with_hint("async.wav"))
            .await
            .unwrap();
        assert_eq!(pcm.spec, audio::PcmSpec::SILK);
        assert!(!pcm.data.is_empty());
    }

    #[cfg(feature = "tokio")]
    #[tokio::test]
    async fn async_video_into_future_pipeline() {
        let gif = make_gif_bytes();
        let cover = video::inspect(MediaSource::bytes(gif).with_hint("async.gif"))
            .jpeg()
            .await
            .unwrap();
        assert_eq!(cover.metadata.width, 4);
        assert_eq!(cover.image.format, video::ImageFormat::Jpeg);
        assert!(cover.image.data.starts_with(&[0xFF, 0xD8, 0xFF]));
    }

    #[cfg(all(feature = "silk", feature = "tokio"))]
    #[tokio::test]
    async fn async_silk_into_future_pipeline() {
        let wav = make_wav_bytes(48_000, 2, 160, 440.0);
        let encoded = silk::encode(MediaSource::bytes(wav).with_hint("async.wav"))
            .bit_rate(24_000)
            .await
            .unwrap();

        assert!(silk::is_silk(&encoded.data));
        assert!(encoded.duration().as_millis() >= 140 && encoded.duration().as_millis() <= 200);

        let decoded = silk::decode(encoded.data)
            .sample_rate(16_000)
            .await
            .unwrap();
        assert_eq!(decoded.spec.sample_rate, 16_000);
        assert!(!decoded.data.is_empty());
    }
}
