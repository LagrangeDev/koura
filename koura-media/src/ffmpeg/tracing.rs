use std::{
    cell::Cell,
    ffi::CStr,
    os::raw::{c_char, c_int, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::OnceLock,
};

use ffmpeg_next as ffmpeg;

use crate::{
    error::Result,
    ffmpeg::{FfmpegLogLevel, ensure_initialized},
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
type FfmpegVaList = *mut ffmpeg::ffi::__va_list_tag;
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
type FfmpegVaList = ffmpeg::ffi::va_list;

/// Routes `FFmpeg`'s C `av_log` output into the `tracing` subscriber under target `"ffmpeg"`.
///
/// Safe to call multiple times; subsequent calls update `FFmpeg`'s configured log level.
///
/// # Errors
///
/// Returns an error if `FFmpeg` global initialization fails.
pub fn install_ffmpeg_tracing(level: FfmpegLogLevel) -> Result<()> {
    static FFMPEG_TRACING_INIT: OnceLock<()> = OnceLock::new();

    ensure_initialized()?;
    FFMPEG_TRACING_INIT.get_or_init(|| unsafe {
        ffmpeg::ffi::av_log_set_callback(Some(ffmpeg_tracing_callback));
    });
    ffmpeg::log::set_level(level.into());
    Ok(())
}

thread_local! {
    static FFMPEG_LOG_PREFIX_STATE: Cell<c_int> = const { Cell::new(1) };
}

unsafe extern "C" fn ffmpeg_tracing_callback(
    avcl: *mut c_void,
    level: c_int,
    fmt: *const c_char,
    vl: FfmpegVaList,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if fmt.is_null() {
            return;
        }

        let configured_level = match ffmpeg::log::get_level() {
            Ok(configured) => c_int::from(configured),
            Err(_) => c_int::from(ffmpeg::log::Level::Error),
        };
        if level > configured_level {
            return;
        }

        let mut line = [0 as c_char; 4096];

        let formatted = FFMPEG_LOG_PREFIX_STATE.with(|print_prefix| {
            let mut prefix = print_prefix.get();
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let buf_len = line.len() as c_int;
            unsafe {
                ffmpeg::ffi::av_log_format_line2(
                    avcl,
                    level,
                    fmt,
                    vl,
                    line.as_mut_ptr(),
                    buf_len,
                    &raw mut prefix,
                );
            }
            print_prefix.set(prefix);
            unsafe { CStr::from_ptr(line.as_ptr()) }
                .to_string_lossy()
                .trim()
                .to_owned()
        });

        if formatted.is_empty() {
            return;
        }

        match ffmpeg::log::Level::try_from(level).unwrap_or(ffmpeg::log::Level::Trace) {
            ffmpeg::log::Level::Quiet => {}
            ffmpeg::log::Level::Panic | ffmpeg::log::Level::Fatal | ffmpeg::log::Level::Error => {
                tracing::error!(target: "ffmpeg", "{formatted}");
            }
            ffmpeg::log::Level::Warning => {
                tracing::warn!(target: "ffmpeg", "{formatted}");
            }
            ffmpeg::log::Level::Info => {
                tracing::info!(target: "ffmpeg", "{formatted}");
            }
            ffmpeg::log::Level::Verbose | ffmpeg::log::Level::Debug => {
                tracing::debug!(target: "ffmpeg", "{formatted}");
            }
            ffmpeg::log::Level::Trace => {
                tracing::trace!(target: "ffmpeg", "{formatted}");
            }
        }
    }));
}
