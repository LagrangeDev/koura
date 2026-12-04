use bytes::Bytes;
use ffmpeg_next as ffmpeg;

use crate::{
    error::{MediaError, Result},
    video::{CoverOptions, EncodedImage, ImageFormat},
};

pub(crate) fn decode_next_video_frame(
    format_context: &mut ffmpeg::format::context::Input,
    decoder: &mut ffmpeg::codec::decoder::Video,
    stream_index: usize,
) -> Result<ffmpeg::util::frame::Video> {
    let mut frame_buf = ffmpeg::util::frame::Video::empty();

    for (stream, packet) in format_context.packets() {
        if stream.index() != stream_index {
            continue;
        }

        decoder.send_packet(&packet)?;
        if receive_one_frame(decoder, &mut frame_buf)? {
            return Ok(frame_buf);
        }
    }

    decoder.send_eof()?;
    if receive_one_frame(decoder, &mut frame_buf)? {
        Ok(frame_buf)
    } else {
        Err(MediaError::FrameNotFound)
    }
}

fn receive_one_frame(
    decoder: &mut ffmpeg::codec::decoder::Video,
    frame_buf: &mut ffmpeg::util::frame::Video,
) -> Result<bool> {
    match decoder.receive_frame(frame_buf) {
        Ok(()) => Ok(true),
        Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::util::error::EAGAIN => Ok(false),
        Err(ffmpeg::Error::Eof) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn encode_video_frame(
    frame: &ffmpeg::util::frame::Video,
    options: CoverOptions,
) -> Result<EncodedImage> {
    options.validate()?;

    let (codec_id, codec_name) = match options.format {
        ImageFormat::Png => (ffmpeg::codec::Id::PNG, "png"),
        ImageFormat::Jpeg => (ffmpeg::codec::Id::MJPEG, "mjpeg"),
    };

    let codec = ffmpeg::encoder::find(codec_id).ok_or(MediaError::EncoderNotFound(codec_name))?;
    let pixel_format = select_pixel_format(codec, options.format, codec_name)?;

    let (target_width, target_height) = compute_target_dimensions(
        frame.width(),
        frame.height(),
        options.max_width,
        options.max_height,
        matches!(options.format, ImageFormat::Jpeg),
    )?;

    let converted_buf;
    let source_frame = if frame.format() == pixel_format
        && frame.width() == target_width
        && frame.height() == target_height
    {
        frame
    } else {
        converted_buf = scale_frame(frame, target_width, target_height, pixel_format)?;
        &converted_buf
    };

    let mut codec_ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
    if matches!(options.format, ImageFormat::Jpeg)
        && let Some(quality) = options.jpeg_quality
    {
        codec_ctx.set_flags(ffmpeg::codec::Flags::QSCALE);
        let qscale = jpeg_quality_to_qscale(quality);
        let mut video_enc = codec_ctx.encoder().video()?;
        video_enc.set_qmin(qscale);
        video_enc.set_qmax(qscale);
        video_enc.set_global_quality(qscale * ffmpeg::ffi::FF_QP2LAMBDA);
        return run_image_encoder(video_enc, codec, source_frame, pixel_format, options.format);
    }

    let video_enc = codec_ctx.encoder().video()?;
    run_image_encoder(video_enc, codec, source_frame, pixel_format, options.format)
}

fn run_image_encoder(
    mut video_enc: ffmpeg::codec::encoder::video::Video,
    codec: ffmpeg::Codec,
    source_frame: &ffmpeg::util::frame::Video,
    pixel_format: ffmpeg::format::Pixel,
    format: ImageFormat,
) -> Result<EncodedImage> {
    video_enc.set_width(source_frame.width());
    video_enc.set_height(source_frame.height());
    video_enc.set_format(pixel_format);
    video_enc.set_time_base((1, 1));
    if matches!(format, ImageFormat::Jpeg) {
        video_enc.set_color_range(ffmpeg::color::Range::JPEG);
    }

    let mut enc = video_enc.open_as(codec)?;
    enc.send_frame(source_frame)?;
    enc.send_eof()?;

    let mut packet = ffmpeg::Packet::empty();
    loop {
        match enc.receive_packet(&mut packet) {
            Ok(()) => {
                let data = packet.data().ok_or(MediaError::EmptyEncodedPacket)?;
                if data.is_empty() {
                    return Err(MediaError::EmptyEncodedPacket);
                }
                return Ok(EncodedImage {
                    data: Bytes::copy_from_slice(data),
                    format,
                    width: source_frame.width(),
                    height: source_frame.height(),
                });
            }
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::util::error::EAGAIN => {}
            Err(ffmpeg::Error::Eof) => return Err(MediaError::EmptyEncodedPacket),
            Err(err) => return Err(err.into()),
        }
    }
}

fn jpeg_quality_to_qscale(quality: u8) -> i32 {
    // Map quality 1..=100 linearly onto FFmpeg MJPEG quantizer scale 31..=2 (lower qscale = higher quality).
    let clamped = i32::from(quality.clamp(1, 100));
    31 - ((clamped - 1) * 29) / 99
}

fn select_pixel_format(
    codec: ffmpeg::Codec,
    format: ImageFormat,
    codec_name: &'static str,
) -> Result<ffmpeg::format::Pixel> {
    let preferred: &[ffmpeg::format::Pixel] = match format {
        ImageFormat::Png => &[ffmpeg::format::Pixel::RGB24],
        ImageFormat::Jpeg => &[
            ffmpeg::format::Pixel::YUVJ420P,
            ffmpeg::format::Pixel::YUV420P,
        ],
    };

    let Some(formats) = codec.video()?.formats() else {
        return Ok(preferred[0]);
    };
    let supported: Vec<_> = formats.collect();
    for &candidate in preferred {
        if supported.contains(&candidate) {
            return Ok(candidate);
        }
    }

    Err(MediaError::UnsupportedPixelFormat(codec_name))
}

pub(crate) fn compute_target_dimensions(
    src_width: u32,
    src_height: u32,
    max_width: Option<u32>,
    max_height: Option<u32>,
    align_even: bool,
) -> Result<(u32, u32)> {
    if src_width == 0 || src_height == 0 {
        return Err(MediaError::MissingDimensions);
    }

    if let Some(0) = max_width {
        return Err(MediaError::invalid_config(
            "cover max_width must be greater than zero",
        ));
    }
    if let Some(0) = max_height {
        return Err(MediaError::invalid_config(
            "cover max_height must be greater than zero",
        ));
    }
    if align_even && (max_width == Some(1) || max_height == Some(1)) {
        return Err(MediaError::invalid_config(
            "jpeg cover max dimensions must be at least 2 pixels",
        ));
    }

    let width_scale = max_width.map_or(1.0, |limit| f64::from(limit) / f64::from(src_width));
    let height_scale = max_height.map_or(1.0, |limit| f64::from(limit) / f64::from(src_height));
    let scale = width_scale.min(height_scale).min(1.0);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (mut dst_width, mut dst_height) = if scale >= 1.0 {
        (src_width, src_height)
    } else {
        let mut w = (f64::from(src_width) * scale).round().max(1.0) as u32;
        let mut h = (f64::from(src_height) * scale).round().max(1.0) as u32;
        if let Some(limit) = max_width {
            w = w.min(limit);
        }
        if let Some(limit) = max_height {
            h = h.min(limit);
        }
        (w, h)
    };

    if align_even {
        dst_width = (dst_width & !1).max(2);
        dst_height = (dst_height & !1).max(2);
    }

    Ok((dst_width, dst_height))
}

fn scale_frame(
    frame: &ffmpeg::util::frame::Video,
    dst_width: u32,
    dst_height: u32,
    dst_format: ffmpeg::format::Pixel,
) -> Result<ffmpeg::util::frame::Video> {
    let mut ctx = ffmpeg::software::scaling::context::Context::get(
        frame.format(),
        frame.width(),
        frame.height(),
        dst_format,
        dst_width,
        dst_height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )?;
    let mut out = ffmpeg::util::frame::Video::empty();
    ctx.run(frame, &mut out)?;
    out.set_pts(frame.pts());
    Ok(out)
}
