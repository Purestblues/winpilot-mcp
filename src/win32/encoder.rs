use anyhow::{anyhow, bail, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, ImageEncoder, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, VARIANT};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_Quality, eAVEncH264VProfile_Main, ICodecAPI, IMFAttributes,
    IMFMediaBuffer, IMFSample, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFFrameRateToAverageTimePerFrame, MFMediaType_Video, MFStartup, MFVideoFormat_H264,
    MFVideoFormat_RGB32, MFVideoInterlace_Progressive, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING,
    MF_SINK_WRITER_ENCODER_CONFIG, MF_VERSION, MFSTARTUP_NOSOCKET,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use super::capture::{default_cache_dir, normalize_path_string, timestamp_stem};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    #[default]
    Auto,
    Both,
    Mp4,
    Filmstrip,
    Frames,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QualityPreset {
    /// High bitrate & resolution (1440px, 60fps, VBR quality 85) for fine UI polish
    High,
    /// Balanced bitrate & resolution (1024px, 30fps, VBR quality 70) for daily development
    #[default]
    Medium,
    /// Compact bitrate & resolution (720px, 15fps, VBR quality 54) for rapid prototyping
    Low,
}

impl QualityPreset {
    pub fn default_fps(self) -> u32 {
        match self {
            QualityPreset::High => 60,
            QualityPreset::Medium => 30,
            QualityPreset::Low => 15,
        }
    }

    pub fn default_max_edge(self) -> u32 {
        match self {
            QualityPreset::High => 1440,
            QualityPreset::Medium => 1024,
            QualityPreset::Low => 720,
        }
    }

    pub fn vbr_quality(self) -> u32 {
        match self {
            QualityPreset::High => 85,
            QualityPreset::Medium => 70,
            QualityPreset::Low => 54,
        }
    }

    pub fn gop_frames(self, fps: u32) -> u32 {
        match self {
            QualityPreset::High => fps.max(15),
            QualityPreset::Medium => ((fps * 3) / 2).max(15),
            QualityPreset::Low => (fps * 2).max(15),
        }
    }

    pub fn bitrates(self, width: u32, height: u32, fps: u32) -> (u32, u32) {
        let pps = (width as u64) * (height as u64) * (fps as u64);
        let (mean, max_cap) = match self {
            QualityPreset::High => ((pps / 7).clamp(2_200_000, 10_000_000), 16_000_000u64),
            QualityPreset::Medium => ((pps / 12).clamp(800_000, 4_500_000), 8_000_000u64),
            QualityPreset::Low => ((pps / 20).clamp(320_000, 1_800_000), 3_200_000u64),
        };
        let peak = (mean * 2).min(max_cap);
        (mean as u32, peak as u32)
    }
}

#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RecordedSample {
    pub timestamp_ms: u64,
    pub frame: Arc<RawFrame>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MotionMetrics {
    pub frames_captured: usize,
    pub unique_frames: usize,
    pub actual_fps: f64,
    pub duration_ms: u64,
    pub first_change_ms: Option<u64>,
    pub last_change_ms: Option<u64>,
    pub peak_motion_ms: Option<u64>,
    pub peak_change_percent: f64,
    pub static_ratio: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordResult {
    pub status: &'static str,
    pub backend: &'static str,
    pub quality: QualityPreset,
    pub output_mode: OutputMode,
    pub width: u32,
    pub height: u32,
    pub original_size: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mp4_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mp4_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filmstrip_path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub frame_paths: Vec<String>,
    pub motion: MotionMetrics,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

struct ComInitGuard(bool);
impl ComInitGuard {
    fn init() -> Result<Self> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_ok() {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(anyhow!("CoInitializeEx failed: {hr:?}"))
            }
        }
    }
}
impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Initialize Media Foundation once for the process lifetime.
/// Calling MFShutdown between tool calls tears down shared RTWorkQ queues used by WinRT/WGC.
fn ensure_mf_started() -> Result<()> {
    static MF_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    let res = MF_INIT.get_or_init(|| unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| format!("MFStartup failed: {e}"))
    });
    res.as_ref().map(|_| ()).map_err(|e| anyhow!("{e}"))
}

/// Crop (optional, window-relative pixels) and downscale BGRA buffer so longest edge <= max_edge.
/// When `even_dimensions` is true, output width & height are rounded down to even integers >= 2
/// as required by H.264 YUV420 encoders.
pub fn crop_and_scale_bgra(
    src_bgra: &[u8],
    src_w: u32,
    src_h: u32,
    crop_region: Option<[i32; 4]>,
    max_edge: u32,
    even_dimensions: bool,
) -> Result<RawFrame> {
    if src_w == 0 || src_h == 0 {
        bail!("Source frame has zero dimension ({src_w}x{src_h})");
    }
    let expected_len = (src_w as usize) * (src_h as usize) * 4;
    if src_bgra.len() < expected_len {
        bail!(
            "Source BGRA buffer too small: got {}, expected at least {expected_len}",
            src_bgra.len()
        );
    }

    let (crop_x, crop_y, crop_w, crop_h) = if let Some([cx, cy, cw, ch]) = crop_region {
        if cw <= 0 || ch <= 0 {
            bail!("crop_region width and height must be positive");
        }
        let x0 = cx.max(0) as u32;
        let y0 = cy.max(0) as u32;
        if x0 >= src_w || y0 >= src_h {
            bail!("crop_region origin ({x0}, {y0}) is outside frame bounds ({src_w}x{src_h})");
        }
        let x1 = x0.saturating_add(cw as u32).min(src_w);
        let y1 = y0.saturating_add(ch as u32).min(src_h);
        let aw = x1.saturating_sub(x0);
        let ah = y1.saturating_sub(y0);
        if aw == 0 || ah == 0 {
            bail!("crop_region results in zero area");
        }
        (x0, y0, aw, ah)
    } else {
        (0, 0, src_w, src_h)
    };

    let long_edge = crop_w.max(crop_h);
    let (mut out_w, mut out_h) = if long_edge > max_edge && max_edge > 0 {
        let scale = max_edge as f64 / long_edge as f64;
        (
            ((crop_w as f64) * scale).round().max(1.0) as u32,
            ((crop_h as f64) * scale).round().max(1.0) as u32,
        )
    } else {
        (crop_w, crop_h)
    };

    if even_dimensions {
        out_w = (out_w & !1).max(2);
        out_h = (out_h & !1).max(2);
    }

    // Fast path: exact copy when no crop/scale needed
    if crop_x == 0 && crop_y == 0 && crop_w == src_w && crop_h == src_h && out_w == src_w && out_h == src_h
    {
        return Ok(RawFrame {
            width: out_w,
            height: out_h,
            bgra: src_bgra[..expected_len].to_vec(),
        });
    }

    let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    let src_stride = (src_w as usize) * 4;

    if out_w == crop_w && out_h == crop_h {
        let row_bytes = (crop_w as usize) * 4;
        for dy in 0..out_h as usize {
            let sy = crop_y as usize + dy;
            let src_off = sy * src_stride + (crop_x as usize) * 4;
            let dst_off = dy * row_bytes;
            out[dst_off..dst_off + row_bytes].copy_from_slice(&src_bgra[src_off..src_off + row_bytes]);
        }
        return Ok(RawFrame {
            width: out_w,
            height: out_h,
            bgra: out,
        });
    }

    // Fast fixed-point bilinear resampling on BGRA
    let x_ratio = ((crop_w as u64) << 16) / (out_w as u64);
    let y_ratio = ((crop_h as u64) << 16) / (out_h as u64);
    let max_sx = (crop_w - 1) as usize;
    let max_sy = (crop_h - 1) as usize;

    for dy in 0..out_h as usize {
        let sy_fp = (dy as u64) * y_ratio;
        let sy0 = ((sy_fp >> 16) as usize).min(max_sy);
        let sy1 = (sy0 + 1).min(max_sy);
        let wy = (sy_fp & 0xFFFF) as u32;
        let wy_inv = 65536 - wy;

        let row0_off = (crop_y as usize + sy0) * src_stride + (crop_x as usize) * 4;
        let row1_off = (crop_y as usize + sy1) * src_stride + (crop_x as usize) * 4;
        let dst_row_off = dy * (out_w as usize) * 4;

        for dx in 0..out_w as usize {
            let sx_fp = (dx as u64) * x_ratio;
            let sx0 = ((sx_fp >> 16) as usize).min(max_sx);
            let sx1 = (sx0 + 1).min(max_sx);
            let wx = (sx_fp & 0xFFFF) as u32;
            let wx_inv = 65536 - wx;

            let p00 = &src_bgra[row0_off + sx0 * 4..row0_off + sx0 * 4 + 4];
            let p01 = &src_bgra[row0_off + sx1 * 4..row0_off + sx1 * 4 + 4];
            let p10 = &src_bgra[row1_off + sx0 * 4..row1_off + sx0 * 4 + 4];
            let p11 = &src_bgra[row1_off + sx1 * 4..row1_off + sx1 * 4 + 4];

            let w00 = ((wx_inv as u64) * (wy_inv as u64)) >> 16;
            let w01 = ((wx as u64) * (wy_inv as u64)) >> 16;
            let w10 = ((wx_inv as u64) * (wy as u64)) >> 16;
            let w11 = ((wx as u64) * (wy as u64)) >> 16;

            let dst = &mut out[dst_row_off + dx * 4..dst_row_off + dx * 4 + 4];
            for c in 0..3 {
                let v = (p00[c] as u64) * w00
                    + (p01[c] as u64) * w01
                    + (p10[c] as u64) * w10
                    + (p11[c] as u64) * w11;
                dst[c] = (v >> 16).min(255) as u8;
            }
            dst[3] = 255;
        }
    }

    Ok(RawFrame {
        width: out_w,
        height: out_h,
        bgra: out,
    })
}

/// Compute per-step pixel change percentages (0.0..=100.0) and summary motion metrics.
pub fn analyze_motion(samples: &[RecordedSample]) -> (MotionMetrics, Vec<f64>) {
    let n = samples.len();
    if n == 0 {
        return (
            MotionMetrics {
                frames_captured: 0,
                unique_frames: 0,
                actual_fps: 0.0,
                duration_ms: 0,
                first_change_ms: None,
                last_change_ms: None,
                peak_motion_ms: None,
                peak_change_percent: 0.0,
                static_ratio: 1.0,
            },
            Vec::new(),
        );
    }

    let mut step_changes = vec![0.0f64; n];
    let mut unique_frames = 1usize;
    let mut first_change_ms = None;
    let mut last_change_ms = None;
    let mut peak_motion_ms = None;
    let mut peak_change_percent = 0.0f64;
    let mut static_steps = 0usize;

    // Noise threshold per RGB channel to ignore minor compression/subpixel jitter
    const CHANNEL_DIFF_THRESHOLD: u8 = 8;
    // Step considered "significant UI motion" (>= 0.05% pixels changed)
    const SIGNIFICANT_STEP_PCT: f64 = 0.05;

    for i in 1..n {
        let prev = &samples[i - 1].frame;
        let curr = &samples[i].frame;

        let pct = if Arc::ptr_eq(prev, curr) {
            0.0
        } else {
            unique_frames += 1;
            frame_diff_percent(prev, curr, CHANNEL_DIFF_THRESHOLD)
        };
        step_changes[i] = pct;

        let ts = samples[i].timestamp_ms;
        if pct >= SIGNIFICANT_STEP_PCT {
            if first_change_ms.is_none() {
                first_change_ms = Some(ts);
            }
            last_change_ms = Some(ts);
            if pct > peak_change_percent {
                peak_change_percent = pct;
                peak_motion_ms = Some(ts);
            }
        } else {
            static_steps += 1;
        }
    }

    let duration_ms = samples
        .last()
        .map(|s| s.timestamp_ms.saturating_sub(samples[0].timestamp_ms))
        .unwrap_or(0);
    let actual_fps = if duration_ms > 0 && n > 1 {
        ((n - 1) as f64 * 1000.0 / duration_ms as f64 * 10.0).round() / 10.0
    } else {
        0.0
    };
    let total_intervals = n.saturating_sub(1);
    let static_ratio = if total_intervals > 0 {
        (static_steps as f64 / total_intervals as f64 * 1000.0).round() / 1000.0
    } else {
        1.0
    };

    (
        MotionMetrics {
            frames_captured: n,
            unique_frames,
            actual_fps,
            duration_ms,
            first_change_ms,
            last_change_ms,
            peak_motion_ms,
            peak_change_percent: (peak_change_percent * 100.0).round() / 100.0,
            static_ratio,
        },
        step_changes,
    )
}

fn frame_diff_percent(a: &RawFrame, b: &RawFrame, threshold: u8) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 100.0;
    }
    let pixel_count = (a.width as usize) * (a.height as usize);
    if pixel_count == 0 {
        return 0.0;
    }

    // Stride-sample large frames for fast analysis (at most ~65k pixels checked)
    let stride_px = (pixel_count / 65_536).max(1);
    let step_bytes = stride_px * 4;
    let mut checked = 0usize;
    let mut changed = 0usize;

    let mut off = 0usize;
    let len = a.bgra.len().min(b.bgra.len());
    while off + 3 < len {
        let db = a.bgra[off].abs_diff(b.bgra[off]);
        let dg = a.bgra[off + 1].abs_diff(b.bgra[off + 1]);
        let dr = a.bgra[off + 2].abs_diff(b.bgra[off + 2]);
        if db > threshold || dg > threshold || dr > threshold {
            changed += 1;
        }
        checked += 1;
        off += step_bytes;
    }

    if checked == 0 {
        0.0
    } else {
        (changed as f64 / checked as f64) * 100.0
    }
}

pub fn resolve_output_stem(save_dir: Option<&str>, prefix: &str) -> Result<PathBuf> {
    let dir = match save_dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => default_cache_dir(),
    };
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create output directory {}", dir.display()))?;
    Ok(dir.join(format!("{}_{}", prefix, timestamp_stem())))
}

/// Encode recorded BGRA samples into an H.264 MP4 using Windows Media Foundation IMFSinkWriter.
/// Zero external binaries required.
#[cfg(test)]
pub fn encode_mp4(samples: &[RecordedSample], fps: u32, out_path: &Path) -> Result<String> {
    encode_mp4_with_preset(samples, fps, QualityPreset::Medium, out_path)
}

/// Encode recorded BGRA samples into an H.264 MP4 tuned by `QualityPreset`,
/// using Quality-based VBR (when supported) and coalescing static frames via variable sample durations.
pub fn encode_mp4_with_preset(
    samples: &[RecordedSample],
    fps: u32,
    preset: QualityPreset,
    out_path: &Path,
) -> Result<String> {
    if samples.is_empty() {
        bail!("Cannot encode MP4 from 0 samples");
    }
    let width = samples[0].frame.width;
    let height = samples[0].frame.height;
    if width < 2 || height < 2 || width % 2 != 0 || height % 2 != 0 {
        bail!("H.264 MP4 requires even dimensions >= 2x2, got {width}x{height}");
    }

    let _com = ComInitGuard::init()?;
    ensure_mf_started()?;

    let fps_clamped = fps.clamp(1, 60);
    let frame_duration_100ns =
        unsafe { MFFrameRateToAverageTimePerFrame(fps_clamped, 1)? } as i64;
    let (mean_bitrate, max_bitrate) = preset.bitrates(width, height, fps_clamped);
    let gop_frames = preset.gop_frames(fps_clamped);
    let vbr_quality = preset.vbr_quality();

    let enc_attrs = unsafe { build_encoder_attrs(vbr_quality, mean_bitrate, max_bitrate, gop_frames) };

    let writer = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 3)
            .map_err(|e| anyhow!("MFCreateAttributes failed: {e}"))?;
        let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned null"))?;
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
        let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
        if let Some(ref ea) = enc_attrs {
            let _ = attrs.SetUnknown(&MF_SINK_WRITER_ENCODER_CONFIG, ea);
        }

        let url = HSTRING::from(out_path.as_os_str());
        MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attrs)
            .map_err(|e| anyhow!("MFCreateSinkWriterFromURL failed: {e}"))?
    };

    let stream_index = unsafe {
        let out_type = MFCreateMediaType()
            .map_err(|e| anyhow!("MFCreateMediaType (out) failed: {e}"))?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, mean_bitrate)?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
        set_mf_pair(&out_type, &MF_MT_FRAME_SIZE, width, height)?;
        set_mf_pair(&out_type, &MF_MT_FRAME_RATE, fps_clamped, 1)?;
        set_mf_pair(&out_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        match writer.AddStream(&out_type) {
            Ok(idx) => idx,
            Err(_) => {
                // Fallback without explicit H.264 Main profile if driver rejects it
                let fallback_type = MFCreateMediaType()?;
                fallback_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                fallback_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                fallback_type.SetUINT32(&MF_MT_AVG_BITRATE, mean_bitrate)?;
                fallback_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                set_mf_pair(&fallback_type, &MF_MT_FRAME_SIZE, width, height)?;
                set_mf_pair(&fallback_type, &MF_MT_FRAME_RATE, fps_clamped, 1)?;
                set_mf_pair(&fallback_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                writer.AddStream(&fallback_type)?
            }
        }
    };

    unsafe {
        let in_type = MFCreateMediaType()
            .map_err(|e| anyhow!("MFCreateMediaType (in) failed: {e}"))?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
        set_mf_pair(&in_type, &MF_MT_FRAME_SIZE, width, height)?;
        set_mf_pair(&in_type, &MF_MT_FRAME_RATE, fps_clamped, 1)?;
        set_mf_pair(&in_type, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        if let Some(ref ea) = enc_attrs {
            if writer.SetInputMediaType(stream_index, &in_type, ea).is_err() {
                writer.SetInputMediaType(stream_index, &in_type, None)?;
            }
        } else {
            writer.SetInputMediaType(stream_index, &in_type, None)?;
        }
        apply_codec_api_best_effort(&writer, stream_index, vbr_quality, mean_bitrate, max_bitrate, gop_frames);
        writer.BeginWriting()?;
    }

    // Coalesce consecutive identical frames (Arc::ptr_eq) up to 500ms per hold chunk.
    // Static UI intervals consume near-zero bytes while dynamic transitions retain full quality.
    let base_ms = samples[0].timestamp_ms;
    let byte_len = (width as usize) * (height as usize) * 4;
    let min_dur_100ns = frame_duration_100ns.max(10_000);
    const MAX_STATIC_HOLD_100NS: i64 = 5_000_000;
    let mut prev_pts: i64 = -1;
    let mut idx = 0usize;

    while idx < samples.len() {
        let start_entry = &samples[idx];
        let start_rel_ms = start_entry.timestamp_ms.saturating_sub(base_ms) as i64;
        let mut pts = start_rel_ms * 10_000;
        if pts <= prev_pts {
            pts = prev_pts + min_dur_100ns;
        }

        let mut next_idx = idx + 1;
        while next_idx < samples.len()
            && Arc::ptr_eq(&samples[next_idx].frame, &start_entry.frame)
        {
            let cand_pts = (samples[next_idx].timestamp_ms.saturating_sub(base_ms) as i64) * 10_000;
            if cand_pts.saturating_sub(pts) >= MAX_STATIC_HOLD_100NS {
                break;
            }
            next_idx += 1;
        }

        let dur = if next_idx < samples.len() {
            let next_rel = samples[next_idx].timestamp_ms.saturating_sub(base_ms) as i64;
            let next_pts = next_rel * 10_000;
            (next_pts - pts).max(min_dur_100ns)
        } else {
            let end_rel = samples[samples.len() - 1].timestamp_ms.saturating_sub(base_ms) as i64;
            let end_pts = end_rel * 10_000;
            (end_pts - pts + frame_duration_100ns).max(min_dur_100ns)
        };

        prev_pts = pts;
        write_bgra_sample(&writer, stream_index, &start_entry.frame.bgra, byte_len, pts, dur)?;
        idx = next_idx;
    }

    unsafe {
        writer
            .Finalize()
            .map_err(|e| anyhow!("IMFSinkWriter::Finalize failed: {e}"))?;
    }

    Ok(normalize_path_string(out_path))
}

unsafe fn build_encoder_attrs(
    vbr_quality: u32,
    mean_bitrate: u32,
    max_bitrate: u32,
    gop_frames: u32,
) -> Option<IMFAttributes> {
    let mut attrs: Option<IMFAttributes> = None;
    if MFCreateAttributes(&mut attrs, 5).is_err() {
        return None;
    }
    let attrs = attrs?;
    let _ = attrs.SetUINT32(
        &CODECAPI_AVEncCommonRateControlMode,
        eAVEncCommonRateControlMode_Quality.0 as u32,
    );
    let _ = attrs.SetUINT32(&CODECAPI_AVEncCommonQuality, vbr_quality.clamp(1, 100));
    let _ = attrs.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, mean_bitrate);
    let _ = attrs.SetUINT32(&CODECAPI_AVEncCommonMaxBitRate, max_bitrate);
    let _ = attrs.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_frames);
    Some(attrs)
}

unsafe fn apply_codec_api_best_effort(
    writer: &IMFSinkWriter,
    stream_index: u32,
    vbr_quality: u32,
    mean_bitrate: u32,
    max_bitrate: u32,
    gop_frames: u32,
) {
    let mut raw_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    if writer
        .GetServiceForStream(stream_index, &GUID::zeroed(), &ICodecAPI::IID, &mut raw_ptr)
        .is_err()
        || raw_ptr.is_null()
    {
        return;
    }
    let codec_api = ICodecAPI::from_raw(raw_ptr);
    let rc_mode = VARIANT::from(eAVEncCommonRateControlMode_Quality.0 as u32);
    let _ = codec_api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc_mode);
    let qual = VARIANT::from(vbr_quality.clamp(1, 100));
    let _ = codec_api.SetValue(&CODECAPI_AVEncCommonQuality, &qual);
    let mean = VARIANT::from(mean_bitrate);
    let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &mean);
    let max_br = VARIANT::from(max_bitrate);
    let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &max_br);
    let gop = VARIANT::from(gop_frames);
    let _ = codec_api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop);
}

#[inline]
unsafe fn set_mf_pair(
    mt: &windows::Win32::Media::MediaFoundation::IMFMediaType,
    key: &windows::core::GUID,
    hi: u32,
    lo: u32,
) -> Result<()> {
    let packed = ((hi as u64) << 32) | (lo as u64);
    mt.SetUINT64(key, packed).map_err(|e| anyhow!("SetUINT64 failed: {e}"))
}

fn write_bgra_sample(
    writer: &IMFSinkWriter,
    stream_index: u32,
    bgra: &[u8],
    byte_len: usize,
    pts_100ns: i64,
    dur_100ns: i64,
) -> Result<()> {
    unsafe {
        let buf: IMFMediaBuffer = MFCreateMemoryBuffer(byte_len as u32)
            .map_err(|e| anyhow!("MFCreateMemoryBuffer failed: {e}"))?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr, byte_len.min(bgra.len()));
        buf.Unlock()?;
        buf.SetCurrentLength(byte_len as u32)?;

        let sample: IMFSample = MFCreateSample()?;
        sample.AddBuffer(&buf)?;
        sample.SetSampleTime(pts_100ns)?;
        sample.SetSampleDuration(dur_100ns)?;
        writer.WriteSample(stream_index, &sample)?;
    }
    Ok(())
}

/// Convert BGRA RawFrame to RgbImage.
fn bgra_to_rgb_image(frame: &RawFrame) -> Result<RgbImage> {
    let pixel_count = (frame.width as usize) * (frame.height as usize);
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in frame.bgra.chunks_exact(4) {
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }
    RgbImage::from_raw(frame.width, frame.height, rgb)
        .ok_or_else(|| anyhow!("Failed to construct RgbImage from RawFrame"))
}

fn save_rgb_image(img: &RgbImage, out_path: &Path) -> Result<String> {
    let file = File::create(out_path)
        .with_context(|| format!("Failed to create image {}", out_path.display()))?;
    let writer = BufWriter::new(file);
    let is_png = out_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));

    if is_png {
        let encoder = PngEncoder::new(writer);
        encoder.write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgb8.into())?;
    } else {
        let mut encoder = JpegEncoder::new_with_quality(writer, 88);
        encoder.encode(img.as_raw(), img.width(), img.height(), ColorType::Rgb8.into())?;
    }
    Ok(normalize_path_string(out_path))
}

/// Write individual keyframes when `output_mode == Frames`.
pub fn save_individual_frames(
    samples: &[RecordedSample],
    max_frames: usize,
    stem: &Path,
) -> Result<Vec<String>> {
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let indices = select_evenly_spaced_indices(samples.len(), max_frames.clamp(1, 30));
    let mut paths = Vec::with_capacity(indices.len());
    for (slot, idx) in indices.into_iter().enumerate() {
        let img = bgra_to_rgb_image(&samples[idx].frame)?;
        let ts = samples[idx].timestamp_ms;
        let path = PathBuf::from(format!("{}_f{:02}_{}ms.jpg", stem.display(), slot, ts));
        paths.push(save_rgb_image(&img, &path)?);
    }
    Ok(paths)
}

/// Select `count` evenly spaced indices always including first (0) and last (len-1).
pub fn select_evenly_spaced_indices(total: usize, count: usize) -> Vec<usize> {
    if total == 0 {
        return Vec::new();
    }
    if total <= count || count <= 1 {
        return (0..total).collect();
    }
    let mut indices = Vec::with_capacity(count);
    for i in 0..count {
        let idx = ((i as f64) * ((total - 1) as f64) / ((count - 1) as f64)).round() as usize;
        indices.push(idx.min(total - 1));
    }
    indices.dedup();
    indices
}

/// Stitch keyframes into an annotated contact sheet (filmstrip) with millisecond timestamps
/// and motion-change badges rendered directly onto each tile.
pub fn write_filmstrip(
    samples: &[RecordedSample],
    step_changes: &[f64],
    tile_count: usize,
    out_path: &Path,
) -> Result<String> {
    if samples.is_empty() {
        bail!("Cannot build filmstrip from 0 samples");
    }

    let indices = select_evenly_spaced_indices(samples.len(), tile_count.clamp(2, 24));
    let n_tiles = indices.len();
    let cols: usize = match n_tiles {
        1..=2 => n_tiles,
        3..=4 => 2,
        5..=9 => 3,
        _ => 4,
    };
    let rows = (n_tiles + cols - 1) / cols;

    let src_w = samples[0].frame.width;
    let src_h = samples[0].frame.height;
    let max_sheet_edge = 1600u32;
    let gutter = 8u32;
    let header_h = 26u32;
    let tile_max_w = (max_sheet_edge.saturating_sub(gutter * (cols as u32 + 1))) / cols as u32;
    let tile_max_h = (max_sheet_edge
        .saturating_sub(gutter * (rows as u32 + 1) + header_h * (rows as u32)))
        / rows as u32;
    let scale = (tile_max_w as f64 / src_w as f64)
        .min(tile_max_h as f64 / src_h as f64)
        .min(1.0);
    let tile_w = ((src_w as f64) * scale).round().max(64.0) as u32;
    let tile_h = ((src_h as f64) * scale).round().max(48.0) as u32;

    let cell_h = header_h + tile_h;
    let canvas_w = gutter + cols as u32 * (tile_w + gutter);
    let canvas_h = gutter + rows as u32 * (cell_h + gutter);
    // Nord Polar Night background (#2E3440)
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, Rgb([46, 52, 64]));

    let base_ms = samples[0].timestamp_ms;

    for (tile_idx, &sample_idx) in indices.iter().enumerate() {
        let col = (tile_idx % cols) as u32;
        let row = (tile_idx / cols) as u32;
        let ox = gutter + col * (tile_w + gutter);
        let oy = gutter + row * (cell_h + gutter);

        let rgb_full = bgra_to_rgb_image(&samples[sample_idx].frame)?;
        let tile = if rgb_full.width() != tile_w || rgb_full.height() != tile_h {
            image::imageops::resize(&rgb_full, tile_w, tile_h, FilterType::Triangle)
        } else {
            rgb_full
        };
        image::imageops::overlay(&mut canvas, &tile, ox as i64, (oy + header_h) as i64);

        // Cumulative change since previous tile to show motion clearly
        let prev_idx = if tile_idx == 0 { 0 } else { indices[tile_idx - 1] };
        let pct = if tile_idx == 0 {
            0.0
        } else {
            let max_step = step_changes
                .get(prev_idx + 1..=sample_idx)
                .map(|s| s.iter().copied().fold(0.0f64, f64::max))
                .unwrap_or(0.0);
            let direct = frame_diff_percent(&samples[prev_idx].frame, &samples[sample_idx].frame, 8);
            max_step.max(direct)
        };

        let rel_ms = samples[sample_idx].timestamp_ms.saturating_sub(base_ms);
        let label = if tile_idx == 0 {
            format!("#{} +{}ms", tile_idx + 1, rel_ms)
        } else if pct >= 0.1 {
            format!("#{} +{}ms +{:.1}%", tile_idx + 1, rel_ms, pct)
        } else {
            format!("#{} +{}ms", tile_idx + 1, rel_ms)
        };
        let active_motion = tile_idx > 0 && pct >= 0.1;
        draw_tile_header(&mut canvas, ox, oy, tile_w, header_h, &label, active_motion);
    }

    save_rgb_image(&canvas, out_path)
}

fn draw_tile_header(
    img: &mut RgbImage,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    text: &str,
    highlight: bool,
) {
    let scale = 2u32;
    let char_w = 5 * scale;
    let char_h = 7 * scale;
    let gap = 1 * scale;
    let pad_x = 6u32;

    let bg = Rgb([24, 28, 36]);
    let accent = if highlight {
        Rgb([136, 192, 208]) // Nord Frost
    } else {
        Rgb([67, 76, 94])
    };
    let fg = if highlight {
        Rgb([163, 190, 140]) // Nord Aurora Green
    } else {
        Rgb([236, 239, 244]) // Nord Snow Storm
    };

    let x_end = (x + width).min(img.width());
    let y_end = (y + height).min(img.height());
    for py in y..y_end {
        for px in x..x_end {
            let is_bottom_accent = py + 2 >= y_end;
            img.put_pixel(px, py, if is_bottom_accent { accent } else { bg });
        }
    }

    let mut cx = x + pad_x;
    let cy = y + height.saturating_sub(char_h + 2) / 2;
    for ch in text.chars() {
        if cx + char_w >= x_end {
            break;
        }
        if let Some(glyph) = glyph_5x7(ch) {
            for (row_idx, &row_bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (row_bits >> (4 - col_idx)) & 1 == 1 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let px = cx + (col_idx as u32) * scale + sx;
                                let py = cy + (row_idx as u32) * scale + sy;
                                if px < x_end && py < y_end {
                                    img.put_pixel(px, py, fg);
                                }
                            }
                        }
                    }
                }
            }
        }
        cx += char_w + gap;
    }
}

fn glyph_5x7(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        'm' | 'M' => [0b00000, 0b00000, 0b11010, 0b10101, 0b10101, 0b10001, 0b10001],
        's' | 'S' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        ' ' => [0b00000; 7],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(w: u32, h: u32, b: u8, g: u8, r: u8) -> Arc<RawFrame> {
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
        Arc::new(RawFrame {
            width: w,
            height: h,
            bgra,
        })
    }

    #[test]
    fn test_crop_and_scale_even_dimensions() {
        let frame = solid_frame(1921, 1081, 10, 20, 30);
        let scaled = crop_and_scale_bgra(&frame.bgra, 1921, 1081, None, 1024, true).unwrap();
        assert_eq!(scaled.width % 2, 0);
        assert_eq!(scaled.height % 2, 0);
        assert!(scaled.width <= 1024 && scaled.height <= 1024);
        assert_eq!(scaled.bgra[0], 10);
        assert_eq!(scaled.bgra[1], 20);
        assert_eq!(scaled.bgra[2], 30);
    }

    #[test]
    fn test_analyze_motion_detects_change_window() {
        let f0 = solid_frame(100, 100, 0, 0, 0);
        let f1 = solid_frame(100, 100, 255, 255, 255);
        let samples = vec![
            RecordedSample { timestamp_ms: 0, frame: f0.clone() },
            RecordedSample { timestamp_ms: 50, frame: f0.clone() },
            RecordedSample { timestamp_ms: 100, frame: f1.clone() },
            RecordedSample { timestamp_ms: 150, frame: f1.clone() },
        ];
        let (metrics, _) = analyze_motion(&samples);
        assert_eq!(metrics.frames_captured, 4);
        assert_eq!(metrics.unique_frames, 2);
        assert_eq!(metrics.first_change_ms, Some(100));
        assert_eq!(metrics.last_change_ms, Some(100));
        assert_eq!(metrics.peak_motion_ms, Some(100));
        assert!(metrics.peak_change_percent > 99.0);
    }

    #[test]
    fn test_mp4_and_filmstrip_output() {
        let mut samples = Vec::new();
        for i in 0..10 {
            let v = (i * 25) as u8;
            samples.push(RecordedSample {
                timestamp_ms: (i * 33) as u64,
                frame: solid_frame(160, 120, v, 80, 255 - v),
            });
        }
        let temp_dir = std::env::temp_dir().join("winpilot_test_encoder");
        let _ = std::fs::create_dir_all(&temp_dir);
        let mp4 = temp_dir.join("test_anim.mp4");
        let strip = temp_dir.join("test_strip.jpg");

        let mp4_res = encode_mp4(&samples, 30, &mp4).expect("MP4 encoding should succeed");
        let (_, changes) = analyze_motion(&samples);
        let strip_res = write_filmstrip(&samples, &changes, 6, &strip).expect("Filmstrip should succeed");

        assert!(std::fs::metadata(&mp4).unwrap().len() > 500, "MP4 too small: {mp4_res}");
        assert!(std::fs::metadata(&strip).unwrap().len() > 500, "Filmstrip too small: {strip_res}");

        let _ = std::fs::remove_file(&mp4);
        let _ = std::fs::remove_file(&strip);
        let _ = std::fs::remove_dir(&temp_dir);
    }

    #[test]
    fn test_mp4_orientation_and_color_roundtrip() {
        use windows::Win32::Media::MediaFoundation::{
            IMFSourceReader, MFCreateSourceReaderFromURL, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        };

        let w = 160u32;
        let h = 120u32;
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                if y < h / 2 {
                    // Top half: RED (B=0, G=0, R=255)
                    bgra[off] = 0;
                    bgra[off + 1] = 0;
                    bgra[off + 2] = 255;
                    bgra[off + 3] = 255;
                } else {
                    // Bottom half: BLUE (B=255, G=0, R=0)
                    bgra[off] = 255;
                    bgra[off + 1] = 0;
                    bgra[off + 2] = 0;
                    bgra[off + 3] = 255;
                }
            }
        }
        let frame = Arc::new(RawFrame { width: w, height: h, bgra });
        let samples = vec![
            RecordedSample { timestamp_ms: 0, frame: frame.clone() },
            RecordedSample { timestamp_ms: 33, frame: frame.clone() },
            RecordedSample { timestamp_ms: 66, frame },
        ];

        let temp_dir = std::env::temp_dir().join("winpilot_test_orient");
        let _ = std::fs::create_dir_all(&temp_dir);
        let mp4 = temp_dir.join("orient.mp4");
        encode_mp4(&samples, 30, &mp4).expect("encode_mp4 failed");

        let _com = ComInitGuard::init().unwrap();
        ensure_mf_started().unwrap();
        unsafe {
            let mut r_attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut r_attrs, 1).unwrap();
            let r_attrs = r_attrs.unwrap();
            r_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).unwrap();

            let url = HSTRING::from(mp4.as_os_str());
            let reader: IMFSourceReader =
                MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &r_attrs)
                    .expect("MFCreateSourceReaderFromURL failed");
            let rgb_type = MFCreateMediaType().unwrap();
            rgb_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            rgb_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
            reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &rgb_type)
                .unwrap();

            let mut sample_opt = None;
            for _ in 0..10 {
                let mut flags = 0u32;
                reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        0,
                        None,
                        Some(&mut flags),
                        None,
                        Some(&mut sample_opt),
                    )
                    .unwrap();
                if sample_opt.is_some() {
                    break;
                }
            }
            let sample = sample_opt.expect("Expected decoded video sample");
            let buf = sample.ConvertToContiguousBuffer().unwrap();
            let mut ptr = std::ptr::null_mut();
            let mut cur_len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut cur_len)).unwrap();
            let decoded = std::slice::from_raw_parts(ptr, cur_len as usize);

            // Sample pixel near top center (y=20, x=80) -> should be RED (R >> B)
            let top_off = ((20 * w + 80) * 4) as usize;
            let (tb, _tg, tr) = (decoded[top_off], decoded[top_off + 1], decoded[top_off + 2]);
            // Sample pixel near bottom center (y=100, x=80) -> should be BLUE (B >> R)
            let bot_off = ((100 * w + 80) * 4) as usize;
            let (bb, _bg, br) = (decoded[bot_off], decoded[bot_off + 1], decoded[bot_off + 2]);

            buf.Unlock().unwrap();

            assert!(
                tr > 180 && tb < 60,
                "Top pixel expected RED, got B={tb}, R={tr} (possible vertical flip or color swap!)"
            );
            assert!(
                bb > 180 && br < 60,
                "Bottom pixel expected BLUE, got B={bb}, R={br} (possible vertical flip or color swap!)"
            );
        }

        let _ = std::fs::remove_file(&mp4);
        let _ = std::fs::remove_dir(&temp_dir);
    }

    #[test]
    fn test_quality_presets_and_coalesced_encoding() {
        let mut samples = Vec::new();
        let f_a = solid_frame(320, 180, 20, 40, 200);
        let f_b = solid_frame(320, 180, 200, 180, 40);
        // 30 samples: 14 static A, 2 transition frames, 14 static B
        for i in 0..30 {
            let frame = if i < 14 {
                f_a.clone()
            } else if i == 14 {
                solid_frame(320, 180, 110, 110, 120)
            } else {
                f_b.clone()
            };
            samples.push(RecordedSample {
                timestamp_ms: (i as u64) * 33,
                frame,
            });
        }

        let temp_dir = std::env::temp_dir().join("winpilot_test_presets");
        let _ = std::fs::create_dir_all(&temp_dir);

        for (name, preset) in [
            ("low", QualityPreset::Low),
            ("medium", QualityPreset::Medium),
            ("high", QualityPreset::High),
        ] {
            let mp4 = temp_dir.join(format!("{name}.mp4"));
            encode_mp4_with_preset(&samples, preset.default_fps(), preset, &mp4)
                .expect("Preset MP4 encoding should succeed");
            let size = std::fs::metadata(&mp4).unwrap().len();
            assert!(size > 500, "{name}.mp4 unexpectedly small: {size}");
            let _ = std::fs::remove_file(&mp4);
        }
        let _ = std::fs::remove_dir(&temp_dir);
    }
}
