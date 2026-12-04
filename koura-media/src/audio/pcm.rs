use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

use ffmpeg_next as ffmpeg;

use crate::{
    audio::{AudioMetadata, PcmSpec},
    error::{MediaError, Result},
    ffmpeg::{format_duration_to_duration, open_input, stream_duration_to_duration},
    source::MediaSource,
};

const TARGET_SAMPLE_FORMAT: ffmpeg::format::Sample =
    ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Packed);
const PCM_BYTES_PER_SAMPLE: usize = 2;
const RESAMPLE_HEADROOM_SAMPLES: usize = 64;

struct AudioInput {
    format_context: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::codec::decoder::Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResamplerInputKey {
    format: ffmpeg::format::Sample,
    channel_layout: ffmpeg::ChannelLayout,
    rate: u32,
}

struct AudioResampler {
    context: Option<ffmpeg::software::resampling::Context>,
    current_input: Option<ResamplerInputKey>,
    target_layout: ffmpeg::ChannelLayout,
    spec: PcmSpec,
}

impl AudioResampler {
    fn new(spec: PcmSpec, target_layout: ffmpeg::ChannelLayout) -> Self {
        Self {
            context: None,
            current_input: None,
            target_layout,
            spec,
        }
    }

    fn process_frame<W: Write>(
        &mut self,
        decoder: &ffmpeg::codec::decoder::Audio,
        frame: &mut ffmpeg::util::frame::Audio,
        output: &mut W,
    ) -> Result<()> {
        if frame.samples() == 0 {
            return Ok(());
        }

        let src_format = match frame.format() {
            ffmpeg::format::Sample::None => decoder.format(),
            fmt => fmt,
        };
        let src_rate = if frame.rate() > 0 {
            frame.rate()
        } else {
            decoder.rate()
        };
        let src_layout = resolve_frame_channel_layout(frame, decoder);
        if frame.channel_layout().is_empty() {
            frame.set_channel_layout(src_layout);
        }

        let key = ResamplerInputKey {
            format: src_format,
            channel_layout: src_layout,
            rate: src_rate,
        };

        if self.current_input != Some(key) {
            self.flush(output)?;
            let context = ffmpeg::software::resampling::Context::get(
                src_format,
                src_layout,
                src_rate,
                TARGET_SAMPLE_FORMAT,
                self.target_layout,
                self.spec.sample_rate,
            )?;
            self.context = Some(context);
            self.current_input = Some(key);
        }

        let Some(resampler) = self.context.as_mut() else {
            return Ok(());
        };

        let delay_out = resampler
            .delay()
            .and_then(|d| usize::try_from(d.output).ok())
            .unwrap_or(0);
        let scaled = u64::try_from(frame.samples())
            .unwrap_or(u64::MAX)
            .saturating_mul(u64::from(self.spec.sample_rate))
            .div_ceil(u64::from(src_rate.max(1)));
        let out_capacity = usize::try_from(scaled)
            .unwrap_or(frame.samples())
            .saturating_add(delay_out)
            .saturating_add(RESAMPLE_HEADROOM_SAMPLES);

        let mut out_frame =
            ffmpeg::util::frame::Audio::new(TARGET_SAMPLE_FORMAT, out_capacity, self.target_layout);
        resampler.run(frame, &mut out_frame)?;
        write_pcm_frame(output, &out_frame, self.spec)?;
        Ok(())
    }

    fn flush<W: Write>(&mut self, output: &mut W) -> Result<()> {
        let Some(resampler) = self.context.as_mut() else {
            return Ok(());
        };

        loop {
            let flush_capacity = resampler
                .delay()
                .and_then(|d| usize::try_from(d.output).ok())
                .unwrap_or(0)
                .max(RESAMPLE_HEADROOM_SAMPLES);
            let mut flushed = ffmpeg::util::frame::Audio::new(
                TARGET_SAMPLE_FORMAT,
                flush_capacity,
                self.target_layout,
            );
            resampler.flush(&mut flushed)?;
            if flushed.samples() == 0 {
                break;
            }
            write_pcm_frame(output, &flushed, self.spec)?;
        }

        Ok(())
    }
}

pub(crate) fn probe_audio(source: &MediaSource) -> Result<AudioMetadata> {
    let format_context = open_input(source)?;
    let input_stream = format_context
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .ok_or(MediaError::NoAudioStream)?;

    let codec_context =
        ffmpeg::codec::context::Context::from_parameters(input_stream.parameters())?;
    let decoder = codec_context.decoder().audio()?;

    let duration = stream_duration_to_duration(&input_stream)
        .or_else(|| format_duration_to_duration(format_context.duration()));
    let bit_rate = u64::try_from(decoder.bit_rate())
        .ok()
        .filter(|&rate| rate > 0);
    let codec = decoder.codec().map(|c| c.name().to_owned());

    Ok(AudioMetadata {
        duration,
        sample_rate: decoder.rate(),
        channels: decoder.channels(),
        bit_rate,
        codec,
    })
}

pub(crate) fn convert_to_writer<W: Write>(
    source: &MediaSource,
    spec: PcmSpec,
    output: &mut W,
) -> Result<()> {
    spec.validate()?;

    let target_layout = target_channel_layout(spec.channels)?;
    let mut input = open_audio_input(source)?;
    let mut resampler = AudioResampler::new(spec, target_layout);
    let mut frame_buf = ffmpeg::util::frame::Audio::empty();

    for (stream, packet) in input.format_context.packets() {
        if stream.index() != input.stream_index {
            continue;
        }

        input.decoder.send_packet(&packet)?;
        drain_decoded_frames(&mut input.decoder, &mut frame_buf, &mut resampler, output)?;
    }

    input.decoder.send_eof()?;
    drain_decoded_frames(&mut input.decoder, &mut frame_buf, &mut resampler, output)?;
    resampler.flush(output)?;
    output.flush()?;
    Ok(())
}

pub(crate) fn convert_to_file(
    source: &MediaSource,
    spec: PcmSpec,
    output_path: &Path,
) -> Result<()> {
    spec.validate()?;
    let file = File::create(output_path)?;
    let mut writer = BufWriter::new(file);
    convert_to_writer(source, spec, &mut writer)
}

fn open_audio_input(source: &MediaSource) -> Result<AudioInput> {
    let format_context = open_input(source)?;
    let (stream_index, parameters) = {
        let input_stream = format_context
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or(MediaError::NoAudioStream)?;
        (input_stream.index(), input_stream.parameters())
    };

    let codec_context = ffmpeg::codec::context::Context::from_parameters(parameters)?;
    let decoder = codec_context.decoder().audio()?;

    Ok(AudioInput {
        format_context,
        stream_index,
        decoder,
    })
}

fn target_channel_layout(channels: u16) -> Result<ffmpeg::ChannelLayout> {
    let layout = ffmpeg::ChannelLayout::default(i32::from(channels));
    if layout.is_empty() || layout.bits() == 0 {
        return Err(MediaError::invalid_config(format!(
            "unsupported target channel count: {channels}"
        )));
    }
    Ok(layout)
}

fn resolve_frame_channel_layout(
    frame: &ffmpeg::util::frame::Audio,
    decoder: &ffmpeg::codec::decoder::Audio,
) -> ffmpeg::ChannelLayout {
    let frame_layout = frame.channel_layout();
    if !frame_layout.is_empty() && frame_layout.bits() != 0 {
        return frame_layout;
    }

    let decoder_layout = decoder.channel_layout();
    if !decoder_layout.is_empty() && decoder_layout.bits() != 0 {
        return decoder_layout;
    }

    let channels = i32::from(frame.channels().max(decoder.channels()).max(1));
    let fallback = ffmpeg::ChannelLayout::default(channels);
    if !fallback.is_empty() && fallback.bits() != 0 {
        fallback
    } else {
        ffmpeg::ChannelLayout::MONO
    }
}

fn drain_decoded_frames<W: Write>(
    decoder: &mut ffmpeg::codec::decoder::Audio,
    frame_buf: &mut ffmpeg::util::frame::Audio,
    resampler: &mut AudioResampler,
    output: &mut W,
) -> Result<()> {
    loop {
        match decoder.receive_frame(frame_buf) {
            Ok(()) => resampler.process_frame(decoder, frame_buf, output)?,
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::util::error::EAGAIN => break,
            Err(ffmpeg::Error::Eof) => break,
            Err(err) => return Err(err.into()),
        }
    }

    Ok(())
}

fn write_pcm_frame<W: Write>(
    output: &mut W,
    frame: &ffmpeg::util::frame::Audio,
    spec: PcmSpec,
) -> Result<()> {
    let samples = frame.samples();
    if samples == 0 {
        return Ok(());
    }

    let expected_bytes = samples * usize::from(spec.channels) * PCM_BYTES_PER_SAMPLE;
    let pcm_bytes = frame.data(0);
    let byte_len = expected_bytes.min(pcm_bytes.len());
    write_s16le_pcm_bytes(output, &pcm_bytes[..byte_len])
}

fn write_s16le_pcm_bytes<W: Write>(output: &mut W, pcm_bytes: &[u8]) -> Result<()> {
    #[cfg(target_endian = "little")]
    {
        output.write_all(pcm_bytes)?;
    }

    #[cfg(target_endian = "big")]
    {
        let mut scratch = [0u8; 4096];
        for chunk in pcm_bytes.chunks(scratch.len()) {
            for (dst, src) in scratch.chunks_exact_mut(2).zip(chunk.chunks_exact(2)) {
                dst[0] = src[1];
                dst[1] = src[0];
            }
            let aligned_len = chunk.len() & !1;
            output.write_all(&scratch[..aligned_len])?;
        }
    }

    Ok(())
}
