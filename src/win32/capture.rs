use anyhow::{anyhow, bail, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, ImageEncoder, RgbImage};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

use super::window::{find_window, get_window_rect};

const MAX_LONG_EDGE: u32 = 1024;
const JPEG_QUALITY: u8 = 80;
const PW_RENDERFULLCONTENT: u32 = 2;

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureDelivery {
    #[default]
    File,
    Inline,
    Both,
}

pub fn default_max_edge() -> u32 {
    MAX_LONG_EDGE
}

pub fn validate_capture_options(
    delivery: CaptureDelivery,
    max_edge: u32,
    save_path: Option<&str>,
) -> Result<()> {
    if !(256..=MAX_LONG_EDGE).contains(&max_edge) {
        bail!("Screenshot max_edge must be 256..1024");
    }
    if delivery == CaptureDelivery::Inline && save_path.is_some() {
        bail!("save_path/save_as requires delivery=file or both");
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct CaptureResult {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub original_size: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_content_index: Option<usize>,
    #[serde(skip)]
    pub inline_image: Option<(&'static str, Vec<u8>)>,
}

struct ScreenDcGuard(HWND, HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseDC(self.0, self.1);
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 .0));
        }
    }
}

struct SelectGuard(HDC, HGDIOBJ);
impl Drop for SelectGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.0, self.1);
        }
    }
}

pub fn default_cache_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(".gui_cache")
}

pub fn timestamp_stem() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

fn timestamp_filename() -> String {
    format!("window_{}.jpg", timestamp_stem())
}

fn resolve_save_path(save_path: Option<&str>) -> Result<PathBuf> {
    let path = match save_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            let candidate = PathBuf::from(p);
            if candidate.is_absolute() || candidate.components().count() > 1 {
                candidate
            } else {
                default_cache_dir().join(candidate)
            }
        }
        None => default_cache_dir().join(timestamp_filename()),
    };

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create directory {}", parent.display()))?;
        }
    }
    Ok(path)
}

pub fn normalize_path_string(path: &Path) -> String {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").unwrap_or(&s).to_string()
}

pub fn capture_window(
    window_title: &str,
    save_path: Option<&str>,
    crop_region: Option<[i32; 4]>,
    delivery: CaptureDelivery,
    max_edge: u32,
) -> Result<CaptureResult> {
    validate_capture_options(delivery, max_edge, save_path)?;
    let info = find_window(window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);

    if unsafe { IsIconic(hwnd).as_bool() } {
        bail!(
            "Target window '{}' is minimized. Focus/restore it first (e.g. via gui_act) before capturing.",
            info.title
        );
    }

    let [left, top, width, height] = get_window_rect(hwnd)?;
    let orig_w = width as u32;
    let orig_h = height as u32;

    let rgb_image = capture_hwnd_rgb(hwnd, left, top, width, height)?;

    let cropped = if let Some([cx, cy, cw, ch]) = crop_region {
        if cw <= 0 || ch <= 0 {
            bail!("crop_region width and height must be positive");
        }
        let x0 = cx.max(0) as u32;
        let y0 = cy.max(0) as u32;
        if x0 >= orig_w || y0 >= orig_h {
            bail!("crop_region origin ({x0}, {y0}) is outside window bounds ({orig_w}x{orig_h})");
        }
        let x1 = (x0.saturating_add(cw as u32)).min(orig_w);
        let y1 = (y0.saturating_add(ch as u32)).min(orig_h);
        let actual_w = x1.saturating_sub(x0);
        let actual_h = y1.saturating_sub(y0);
        if actual_w == 0 || actual_h == 0 {
            bail!("crop_region results in zero area");
        }
        image::imageops::crop_imm(&rgb_image, x0, y0, actual_w, actual_h).to_image()
    } else {
        rgb_image
    };

    let cur_w = cropped.width();
    let cur_h = cropped.height();
    let long_edge = cur_w.max(cur_h);
    let final_img = if long_edge > max_edge {
        let scale = max_edge as f64 / long_edge as f64;
        let new_w = ((cur_w as f64) * scale).round().max(1.0) as u32;
        let new_h = ((cur_h as f64) * scale).round().max(1.0) as u32;
        image::imageops::resize(&cropped, new_w, new_h, FilterType::Triangle)
    } else {
        cropped
    };

    let out_w = final_img.width();
    let out_h = final_img.height();
    let out_path = if delivery == CaptureDelivery::Inline {
        None
    } else {
        Some(resolve_save_path(save_path)?)
    };
    let is_png = out_path
        .as_ref()
        .and_then(|path| path.extension())
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    let mut encoded = Vec::new();
    if is_png {
        PngEncoder::new(&mut encoded).write_image(
            final_img.as_raw(),
            out_w,
            out_h,
            ColorType::Rgb8.into(),
        )?;
    } else {
        JpegEncoder::new_with_quality(&mut encoded, JPEG_QUALITY).encode(
            final_img.as_raw(),
            out_w,
            out_h,
            ColorType::Rgb8.into(),
        )?;
    }
    if let Some(path) = &out_path {
        fs::write(path, &encoded)
            .with_context(|| format!("Failed to write image {}", path.display()))?;
    }
    let mime_type = if is_png { "image/png" } else { "image/jpeg" };
    Ok(CaptureResult {
        status: "ok",
        image_path: out_path.as_deref().map(normalize_path_string),
        width: out_w,
        height: out_h,
        original_size: [orig_w, orig_h],
        image_content_index: None,
        inline_image: (delivery != CaptureDelivery::File).then_some((mime_type, encoded)),
    })
}

pub fn capture_hwnd_bgra(
    hwnd: HWND,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Result<Vec<u8>> {
    unsafe {
        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.0.is_null() {
            bail!("GetDC(NULL) failed");
        }
        let _screen_guard = ScreenDcGuard(HWND::default(), hdc_screen);

        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.0.is_null() {
            bail!("CreateCompatibleDC failed");
        }
        let _mem_guard = MemDcGuard(hdc_mem);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let hbitmap = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            .map_err(|e| anyhow!("CreateDIBSection failed: {e}"))?;
        if hbitmap.0.is_null() || bits_ptr.is_null() {
            bail!("CreateDIBSection returned null");
        }
        let _bmp_guard = BitmapGuard(hbitmap);

        let old_obj = SelectObject(hdc_mem, HGDIOBJ(hbitmap.0));
        let _select_guard = SelectGuard(hdc_mem, old_obj);

        // Try PrintWindow with PW_RENDERFULLCONTENT first (captures occluded or DWM/DirectComposition windows)
        let printed =
            PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        if !printed {
            BitBlt(hdc_mem, 0, 0, width, height, hdc_screen, left, top, SRCCOPY)
                .map_err(|e| anyhow!("PrintWindow and BitBlt fallback both failed: {e}"))?;
        }

        let byte_len = (width as usize) * (height as usize) * 4;
        let bgra = std::slice::from_raw_parts(bits_ptr as *const u8, byte_len);
        Ok(bgra.to_vec())
    }
}

fn capture_hwnd_rgb(hwnd: HWND, left: i32, top: i32, width: i32, height: i32) -> Result<RgbImage> {
    let bgra = capture_hwnd_bgra(hwnd, left, top, width, height)?;
    let pixel_count = (width as usize) * (height as usize);
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in bgra.chunks_exact(4) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }

    RgbImage::from_raw(width as u32, height as u32, rgb)
        .ok_or_else(|| anyhow!("Failed to construct RgbImage from captured pixels"))
}
