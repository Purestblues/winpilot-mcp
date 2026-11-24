use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::win32::capture::{default_cache_dir, normalize_path_string};
use crate::win32::encoder::{encode_mp4_with_preset, QualityPreset, RawFrame, RecordedSample};

pub const PROBE_FILENAME: &str = "video_probe.mp4";
pub const PROBE_CHALLENGE_PROMPT: &str = "Watch the video at `video_path` (1.5s MP4) and report the temporal changes you observe by calling `gui_probe_video` with `observed_colors` (e.g. [\"...\", \"...\", \"...\"]), `observed_digits` (e.g. \"...\"), and/or `observed_direction` (e.g. \"left_to_right\"). If your host/model cannot decode MP4 video, call `gui_probe_video` with `supported: false`.";

// Embedded directly into the single-binary executable (zero external asset dependency).
pub const EMBEDDED_PROBE_VIDEO: &[u8] = include_bytes!("../assets/video_probe.mp4");

pub fn ensure_probe_video_file() -> Result<(PathBuf, usize)> {
    let dir = default_cache_dir();
    fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create cache dir {}", dir.display()))?;
    let path = dir.join(PROBE_FILENAME);

    let bytes = EMBEDDED_PROBE_VIDEO;
    let needs_write = match fs::read(&path) {
        Ok(existing) => existing != bytes,
        Err(_) => true,
    };
    if needs_write {
        fs::write(&path, bytes)
            .with_context(|| format!("Failed to write probe video to {}", path.display()))?;
    }
    Ok((path, bytes.len()))
}

pub fn probe_video_uri(path: &Path) -> String {
    let norm = normalize_path_string(path);
    if norm.starts_with('/') {
        format!("file://{norm}")
    } else {
        format!("file:///{norm}")
    }
}

/// Generate the deterministic 320x180 1.5s H.264 MP4 probe video asset at `path`.
pub fn generate_probe_asset(path: &Path) -> Result<String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let samples = build_probe_samples();
    encode_mp4_with_preset(&samples, 10, QualityPreset::Medium, path)
}

pub fn build_probe_samples() -> Vec<RecordedSample> {
    const W: u32 = 320;
    const H: u32 = 180;

    // 3 distinct temporal phases (500ms each) so static frame-0 inspection cannot guess phase 2 or 3.
    let phase0 = Arc::new(render_probe_phase(W, H, 0)); // Red block on Left, digit '1'
    let phase1 = Arc::new(render_probe_phase(W, H, 1)); // Green block in Center, digit '2'
    let phase2 = Arc::new(render_probe_phase(W, H, 2)); // Blue block on Right, digit '3'

    let phases = [phase0, phase1, phase2];
    let mut samples = Vec::with_capacity(15);
    for idx in 0..15 {
        let phase = &phases[idx / 5];
        samples.push(RecordedSample {
            timestamp_ms: (idx as u64) * 100,
            frame: phase.clone(),
        });
    }
    samples
}

fn render_probe_phase(w: u32, h: u32, phase: usize) -> RawFrame {
    // Nord Polar Night #2E3440 -> BGR (64, 52, 46)
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for px in bgra.chunks_exact_mut(4) {
        px[0] = 64;
        px[1] = 52;
        px[2] = 46;
        px[3] = 255;
    }

    // Progress track at bottom
    fill_rect(&mut bgra, w, h, 24, 146, 272, 12, [59, 66, 82]);
    let fill_w = match phase {
        0 => 90,
        1 => 181,
        _ => 272,
    };
    fill_rect(&mut bgra, w, h, 24, 146, fill_w, 12, [208, 192, 136]); // Nord Frost

    let (bx, color_bgr, digit) = match phase {
        0 => (24u32, [64u8, 64, 224], '1'),   // Left, Red
        1 => (120u32, [87u8, 192, 64], '2'),  // Center, Green
        _ => (216u32, [255u8, 128, 64], '3'), // Right, Blue
    };

    fill_rect(&mut bgra, w, h, bx, 32, 80, 90, color_bgr);
    draw_big_digit(&mut bgra, w, h, bx + 20, 49, 8, digit, [244, 239, 236]);

    RawFrame {
        width: w,
        height: h,
        bgra,
    }
}

fn fill_rect(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    rw: u32,
    rh: u32,
    bgr: [u8; 3],
) {
    let x1 = (x0 + rw).min(w);
    let y1 = (y0 + rh).min(h);
    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y * w + x) * 4) as usize;
            bgra[off] = bgr[0];
            bgra[off + 1] = bgr[1];
            bgra[off + 2] = bgr[2];
            bgra[off + 3] = 255;
        }
    }
}

fn draw_big_digit(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    scale: u32,
    ch: char,
    bgr: [u8; 3],
) {
    let glyph: [u8; 7] = match ch {
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        _ => return,
    };
    for (row, &bits) in glyph.iter().enumerate() {
        for col in 0..5 {
            if (bits >> (4 - col)) & 1 == 1 {
                fill_rect(
                    bgra,
                    w,
                    h,
                    x0 + (col as u32) * scale,
                    y0 + (row as u32) * scale,
                    scale,
                    scale,
                    bgr,
                );
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProbeCheckOutcome {
    pub passed: bool,
    pub reason: String,
}

pub fn verify_probe_observation(
    observed_colors: Option<&[String]>,
    observed_digits: Option<&str>,
    observed_direction: Option<&str>,
    summary: Option<&str>,
) -> ProbeCheckOutcome {
    let mut combined = String::new();
    if let Some(cols) = observed_colors {
        for c in cols {
            combined.push(' ');
            combined.push_str(&c.to_lowercase());
        }
    }
    if let Some(d) = observed_digits {
        combined.push(' ');
        combined.push_str(&d.to_lowercase());
    }
    if let Some(dir) = observed_direction {
        combined.push(' ');
        combined.push_str(&dir.to_lowercase());
    }
    if let Some(s) = summary {
        combined.push(' ');
        combined.push_str(&s.to_lowercase());
    }

    let has_red = combined.contains("red") || combined.contains('红');
    let has_green = combined.contains("green") || combined.contains('绿');
    let has_blue = combined.contains("blue") || combined.contains('蓝');

    let has_1 = combined.contains('1');
    let has_2 = combined.contains('2');
    let has_3 = combined.contains('3');

    let has_ltr = combined.contains("left_to_right")
        || combined.contains("left to right")
        || combined.contains("left->right")
        || (combined.contains("left") && combined.contains("right"))
        || combined.contains("从左到右")
        || combined.contains("左到右");

    if has_red && has_green && has_blue {
        return ProbeCheckOutcome {
            passed: true,
            reason: "Observed full temporal color sequence (red -> green -> blue).".into(),
        };
    }
    if has_1 && has_2 && has_3 && (has_green || has_blue || has_ltr) {
        return ProbeCheckOutcome {
            passed: true,
            reason: "Observed full temporal digit progression (1 -> 2 -> 3) with motion/color change.".into(),
        };
    }
    if has_ltr && (has_green || has_blue) && (has_2 || has_3) {
        return ProbeCheckOutcome {
            passed: true,
            reason: "Observed left-to-right temporal transition beyond initial frame.".into(),
        };
    }

    ProbeCheckOutcome {
        passed: false,
        reason: "Observation did not confirm multi-frame temporal progression (expected red/1/left -> green/2/center -> blue/3/right).".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_embedded_probe_video_is_valid_mp4() {
        assert!(
            EMBEDDED_PROBE_VIDEO.len() > 1000 && EMBEDDED_PROBE_VIDEO.len() < 100_000,
            "Unexpected embedded probe video size: {}",
            EMBEDDED_PROBE_VIDEO.len()
        );
        assert_eq!(&EMBEDDED_PROBE_VIDEO[4..8], b"ftyp");
    }

    #[test]
    fn test_verify_probe_observation_rejects_static_and_accepts_temporal() {
        let static_only = verify_probe_observation(
            Some(&["red".to_string()]),
            Some("1"),
            None,
            Some("red square on left"),
        );
        assert!(!static_only.passed, "Frame-0-only observation must fail");

        let full_colors = verify_probe_observation(
            Some(&["red".to_string(), "green".to_string(), "blue".to_string()]),
            None,
            Some("left_to_right"),
            None,
        );
        assert!(full_colors.passed, "Full color progression should pass");

        let digits_and_dir = verify_probe_observation(
            None,
            Some("123"),
            Some("left to right"),
            Some("turns blue at the end"),
        );
        assert!(digits_and_dir.passed, "Digits + direction + blue should pass");
    }
}
