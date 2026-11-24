use anyhow::{anyhow, bail, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

use super::capture::capture_hwnd_bgra;
use super::encoder::{
    analyze_motion, crop_and_scale_bgra, encode_mp4_with_preset, resolve_output_stem,
    save_individual_frames, write_filmstrip, OutputMode, QualityPreset, RawFrame, RecordResult,
    RecordedSample,
};
use super::window::{find_window, get_window_rect};

#[derive(Debug, Clone)]
pub struct RecordOptions {
    pub fps: u32,
    pub max_edge: u32,
    pub quality: QualityPreset,
    pub crop_region: Option<[i32; 4]>,
    pub output_mode: OutputMode,
    pub filmstrip_frames: usize,
    pub save_dir: Option<String>,
    pub save_prefix: Option<String>,
    pub backend: CaptureBackend,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            fps: QualityPreset::Medium.default_fps(),
            max_edge: QualityPreset::Medium.default_max_edge(),
            quality: QualityPreset::Medium,
            crop_region: None,
            output_mode: OutputMode::Auto,
            filmstrip_frames: 9,
            save_dir: None,
            save_prefix: None,
            backend: CaptureBackend::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureBackend {
    #[default]
    Auto,
    Wgc,
    Gdi,
}

fn ensure_winrt_mta_anchor() {
    static MTA_ANCHOR: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    MTA_ANCHOR.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = thread::Builder::new()
            .name("winpilot-mta".to_string())
            .spawn(move || {
                unsafe {
                    let _ = RoInitialize(RO_INIT_MULTITHREADED);
                }
                let _ = tx.send(());
                loop {
                    thread::park();
                }
            });
        let _ = rx.recv();
    });
}

struct RoGuard(bool);
impl RoGuard {
    fn init() -> Result<Self> {
        ensure_winrt_mta_anchor();
        unsafe {
            match RoInitialize(RO_INIT_MULTITHREADED) {
                Ok(()) => Ok(Self(true)),
                Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self(false)),
                Err(e) => Err(anyhow!("RoInitialize failed: {e}")),
            }
        }
    }
}
impl Drop for RoGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                RoUninitialize();
            }
        }
    }
}

struct CaptureThreadOutput {
    backend: &'static str,
    original_size: [u32; 2],
    samples: Vec<RecordedSample>,
    notes: Vec<String>,
}

pub struct RecordingSession {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<CaptureThreadOutput>>>,
    opts: RecordOptions,
}

impl RecordingSession {
    /// Start background recording of `hwnd` and block briefly (<= 600ms) until the baseline frame
    /// is captured so subsequent GUI actions never miss the initial state.
    pub fn start(hwnd: HWND, opts: RecordOptions) -> Result<Self> {
        if unsafe { IsIconic(hwnd).as_bool() } {
            bail!("Target window is minimized. Focus/restore it first before recording.");
        }
        let [_, _, w, h] = get_window_rect(hwnd)?;
        if w <= 0 || h <= 0 {
            bail!("Target window has invalid size ({w}x{h})");
        }
        if let Some([_, _, cw, ch]) = opts.crop_region {
            if cw <= 0 || ch <= 0 {
                bail!("crop_region width and height must be positive");
            }
        }

        let hwnd_raw = hwnd.0 as isize;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let ready = Arc::new(Mutex::new(Option::<Result<()>>::None));
        let ready_clone = ready.clone();
        let opts_clone = opts.clone();

        let handle = thread::Builder::new()
            .name("winpilot-rec".to_string())
            .spawn(move || capture_loop(hwnd_raw, opts_clone, stop_clone, ready_clone))
            .map_err(|e| anyhow!("Failed to spawn recording thread: {e}"))?;

        let wait_start = Instant::now();
        loop {
            if let Some(res) = ready.lock().unwrap().take() {
                res?;
                break;
            }
            if wait_start.elapsed() > Duration::from_millis(1200) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        Ok(Self {
            stop_flag,
            handle: Some(handle),
            opts,
        })
    }

    pub fn stop_and_encode(mut self) -> Result<RecordResult> {
        self.stop_flag.store(true, Ordering::Release);
        let handle = self
            .handle
            .take()
            .ok_or_else(|| anyhow!("Recording session already stopped"))?;
        let output = handle
            .join()
            .map_err(|_| anyhow!("Recording thread panicked"))??;

        finalize_recording(output, &self.opts)
    }
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn record_window(window_title: &str, duration_ms: u64, opts: RecordOptions) -> Result<RecordResult> {
    let info = find_window(window_title)?;
    let hwnd = HWND(info.hwnd_raw as *mut _);
    if unsafe { IsIconic(hwnd).as_bool() } {
        bail!(
            "Target window '{}' is minimized. Focus/restore it first before recording.",
            info.title
        );
    }

    let clamped_ms = duration_ms.clamp(150, 15_000);
    let session = RecordingSession::start(hwnd, opts)?;
    thread::sleep(Duration::from_millis(clamped_ms));
    session.stop_and_encode()
}

fn finalize_recording(output: CaptureThreadOutput, opts: &RecordOptions) -> Result<RecordResult> {
    let mut notes = output.notes;
    if output.samples.is_empty() {
        bail!("Recording captured 0 frames");
    }

    let first_frame = &output.samples[0].frame;
    let out_w = first_frame.width;
    let out_h = first_frame.height;

    let (motion, step_changes) = analyze_motion(&output.samples);
    let prefix = opts
        .save_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("record");
    let stem = resolve_output_stem(opts.save_dir.as_deref(), prefix)?;

    let effective_mode = match opts.output_mode {
        OutputMode::Auto => OutputMode::Mp4,
        other => other,
    };

    let want_mp4 = matches!(effective_mode, OutputMode::Both | OutputMode::Mp4);
    let want_strip = matches!(effective_mode, OutputMode::Both | OutputMode::Filmstrip);
    let want_frames = matches!(effective_mode, OutputMode::Frames);

    let mut mp4_path = None;
    let mut mp4_size_bytes = None;
    let mut filmstrip_path = None;
    let mut frame_paths = Vec::new();

    if want_mp4 {
        let path = stem.with_extension("mp4");
        match encode_mp4_with_preset(&output.samples, opts.fps.clamp(5, 60), opts.quality, &path) {
            Ok(p) => {
                mp4_size_bytes = std::fs::metadata(&path).ok().map(|m| m.len());
                mp4_path = Some(p);
            }
            Err(e) => {
                notes.push(format!("MP4 encoding failed ({e}); degrading to filmstrip output"));
            }
        }
    }

    if want_strip || (want_mp4 && mp4_path.is_none()) {
        let path = stem.with_extension("jpg");
        filmstrip_path = Some(write_filmstrip(
            &output.samples,
            &step_changes,
            opts.filmstrip_frames,
            &path,
        )?);
    }

    if want_frames {
        frame_paths = save_individual_frames(&output.samples, opts.filmstrip_frames, &stem)?;
    }

    let final_mode = if want_mp4 && mp4_path.is_none() {
        OutputMode::Filmstrip
    } else {
        effective_mode
    };

    Ok(RecordResult {
        status: "ok",
        backend: output.backend,
        quality: opts.quality,
        output_mode: final_mode,
        width: out_w,
        height: out_h,
        original_size: output.original_size,
        mp4_path,
        mp4_size_bytes,
        filmstrip_path,
        frame_paths,
        motion,
        notes,
    })
}

fn capture_loop(
    hwnd_raw: isize,
    opts: RecordOptions,
    stop_flag: Arc<AtomicBool>,
    ready: Arc<Mutex<Option<Result<()>>>>,
) -> Result<CaptureThreadOutput> {
    let hwnd = HWND(hwnd_raw as *mut _);
    let [_, _, init_w, init_h] = get_window_rect(hwnd)?;
    let original_size = [init_w.max(1) as u32, init_h.max(1) as u32];
    let even_dims = matches!(
        opts.output_mode,
        OutputMode::Auto | OutputMode::Both | OutputMode::Mp4
    );
    let fps = opts.fps.clamp(5, 60);
    let interval = Duration::from_secs_f64(1.0 / fps as f64);

    let mut notes = Vec::new();

    if opts.backend != CaptureBackend::Gdi {
        match run_wgc_loop(hwnd, &opts, even_dims, interval, &stop_flag, &ready) {
            Ok(samples) if !samples.is_empty() => {
                return Ok(CaptureThreadOutput {
                    backend: "wgc",
                    original_size,
                    samples,
                    notes,
                });
            }
            Ok(_) => {
                if opts.backend == CaptureBackend::Wgc {
                    bail!("WGC produced 0 frames");
                }
                notes.push("WGC returned 0 frames; fell back to GDI memory buffer".to_string());
            }
            Err(e) => {
                if opts.backend == CaptureBackend::Wgc {
                    let mut lock = ready.lock().unwrap();
                    if lock.is_none() {
                        *lock = Some(Err(anyhow!("WGC capture failed: {e}")));
                    }
                    return Err(e);
                }
                notes.push(format!("WGC unavailable ({e}); fell back to GDI memory buffer"));
            }
        }
    }

    let samples = run_gdi_loop(hwnd, &opts, even_dims, interval, &stop_flag, &ready)?;
    Ok(CaptureThreadOutput {
        backend: "gdi",
        original_size,
        samples,
        notes,
    })
}

struct WgcState {
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item_size: SizeInt32,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    frame_arrived: Arc<AtomicBool>,
    scratch_bgra: Vec<u8>,
    prev_raw_bgra: Vec<u8>,
    prev_raw_dims: (u32, u32),
}

impl Drop for WgcState {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}

fn create_d3d11_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    let levels = [D3D_FEATURE_LEVEL_11_0];
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;

    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let hr = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                None,
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if hr.is_ok() {
            if let (Some(d), Some(c)) = (device.take(), context.take()) {
                return Ok((d, c));
            }
        }
    }
    bail!("Failed to create D3D11 hardware or WARP device")
}

fn init_wgc(hwnd: HWND) -> Result<WgcState> {
    if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
        bail!("Windows Graphics Capture is not supported on this OS");
    }

    let (d3d_device, d3d_context) = create_d3d11_device()?;
    let dxgi_device: IDXGIDevice = d3d_device.cast()?;
    let inspectable: IInspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)? };
    let winrt_device: IDirect3DDevice = inspectable.cast()?;

    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
    let item_size = item.Size()?;
    if item_size.Width <= 0 || item_size.Height <= 0 {
        bail!("WGC item has zero size");
    }

    let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        3,
        item_size,
    )?;

    let frame_arrived = Arc::new(AtomicBool::new(false));
    let arrived_clone = frame_arrived.clone();
    let _ = frame_pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
        move |_, _| {
            arrived_clone.store(true, Ordering::Release);
            Ok(())
        },
    ));

    let session = frame_pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsBorderRequired(false);
    let _ = session.SetIsCursorCaptureEnabled(true);
    session.StartCapture()?;

    Ok(WgcState {
        d3d_device,
        d3d_context,
        frame_pool,
        session,
        item_size,
        staging: None,
        frame_arrived,
        scratch_bgra: Vec::new(),
        prev_raw_bgra: Vec::new(),
        prev_raw_dims: (0, 0),
    })
}

/// Read WGC frame into reusable `scratch_bgra`; returns `Ok(None)` if pixels are byte-identical
/// to the previous raw frame (skipping CPU resampling completely on static repaints).
fn read_wgc_frame_bgra(
    state: &mut WgcState,
    frame: &Direct3D11CaptureFrame,
    opts: &RecordOptions,
    even_dims: bool,
) -> Result<Option<RawFrame>> {
    let surface = frame.Surface()?;
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };

    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut desc) };
    let content_size = frame.ContentSize().unwrap_or(SizeInt32 {
        Width: desc.Width as i32,
        Height: desc.Height as i32,
    });

    let copy_w = (content_size.Width.max(1) as u32).min(desc.Width);
    let copy_h = (content_size.Height.max(1) as u32).min(desc.Height);

    let need_new_staging = match &state.staging {
        Some((sw, sh, _)) => *sw != desc.Width || *sh != desc.Height,
        None => true,
    };

    if need_new_staging {
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: desc.SampleDesc,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging_tex: Option<ID3D11Texture2D> = None;
        unsafe {
            state
                .d3d_device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))?;
        }
        let staging_tex = staging_tex.ok_or_else(|| anyhow!("CreateTexture2D staging returned null"))?;
        state.staging = Some((desc.Width, desc.Height, staging_tex));
    }

    let (_, _, staging_tex) = state.staging.as_ref().unwrap();
    let row_bytes = (copy_w as usize) * 4;
    let total_bytes = row_bytes * (copy_h as usize);
    state.scratch_bgra.resize(total_bytes, 0);

    unsafe {
        state.d3d_context.CopyResource(staging_tex, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        state
            .d3d_context
            .Map(staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;

        let src_ptr = mapped.pData as *const u8;
        let pitch = mapped.RowPitch as usize;
        for row in 0..copy_h as usize {
            let src_row = std::slice::from_raw_parts(src_ptr.add(row * pitch), row_bytes);
            let dst_off = row * row_bytes;
            state.scratch_bgra[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
        }
        state.d3d_context.Unmap(staging_tex, 0);
    }

    if content_size.Width != state.item_size.Width || content_size.Height != state.item_size.Height {
        state.item_size = content_size;
    }

    if state.prev_raw_dims == (copy_w, copy_h) && state.prev_raw_bgra == state.scratch_bgra {
        return Ok(None);
    }

    let scaled = crop_and_scale_bgra(
        &state.scratch_bgra,
        copy_w,
        copy_h,
        opts.crop_region,
        opts.max_edge,
        even_dims,
    )?;

    state.prev_raw_dims = (copy_w, copy_h);
    std::mem::swap(&mut state.prev_raw_bgra, &mut state.scratch_bgra);
    Ok(Some(scaled))
}

fn drain_latest_wgc_frame(state: &mut WgcState) -> Option<Direct3D11CaptureFrame> {
    let mut latest = None;
    while let Ok(frame) = state.frame_pool.TryGetNextFrame() {
        latest = Some(frame);
    }
    state.frame_arrived.store(false, Ordering::Release);
    latest
}

fn run_wgc_loop(
    hwnd: HWND,
    opts: &RecordOptions,
    even_dims: bool,
    interval: Duration,
    stop_flag: &AtomicBool,
    ready: &Mutex<Option<Result<()>>>,
) -> Result<Vec<RecordedSample>> {
    let _ro = RoGuard::init()?;
    let mut state = init_wgc(hwnd)?;

    // Wait up to 450ms for the initial WGC frame before deciding whether WGC is responsive
    let init_deadline = Instant::now() + Duration::from_millis(450);
    let mut latest_frame: Option<Arc<RawFrame>> = None;
    while Instant::now() < init_deadline && !stop_flag.load(Ordering::Acquire) {
        if let Some(frame) = drain_latest_wgc_frame(&mut state) {
            if let Some(raw) = read_wgc_frame_bgra(&mut state, &frame, opts, even_dims)? {
                latest_frame = Some(Arc::new(raw));
                break;
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    let first_arc = match latest_frame {
        Some(f) => f,
        None => bail!("Timed out waiting for initial WGC frame"),
    };

    let target_w = first_arc.width;
    let target_h = first_arc.height;

    let start = Instant::now();
    let mut samples = Vec::new();
    samples.push(RecordedSample {
        timestamp_ms: 0,
        frame: first_arc.clone(),
    });

    {
        let mut lock = ready.lock().unwrap();
        if lock.is_none() {
            *lock = Some(Ok(()));
        }
    }

    let mut current = first_arc;
    let mut next_tick = start + interval;

    while !stop_flag.load(Ordering::Acquire) {
        let now = Instant::now();
        if now < next_tick {
            let sleep_for = (next_tick - now).min(Duration::from_millis(10));
            thread::sleep(sleep_for);
            continue;
        }

        if let Some(frame) = drain_latest_wgc_frame(&mut state) {
            if let Ok(Some(raw)) = read_wgc_frame_bgra(&mut state, &frame, opts, even_dims) {
                if raw.width == target_w && raw.height == target_h {
                    current = Arc::new(raw);
                }
            }
        }

        samples.push(RecordedSample {
            timestamp_ms: start.elapsed().as_millis() as u64,
            frame: current.clone(),
        });
        next_tick += interval;
        if Instant::now() > next_tick + interval {
            next_tick = Instant::now() + interval;
        }
    }

    Ok(samples)
}

fn run_gdi_loop(
    hwnd: HWND,
    opts: &RecordOptions,
    even_dims: bool,
    interval: Duration,
    stop_flag: &AtomicBool,
    ready: &Mutex<Option<Result<()>>>,
) -> Result<Vec<RecordedSample>> {
    let [left, top, w, h] = get_window_rect(hwnd)?;
    let first_bgra = capture_hwnd_bgra(hwnd, left, top, w, h)?;
    let first_scaled = crop_and_scale_bgra(
        &first_bgra,
        w as u32,
        h as u32,
        opts.crop_region,
        opts.max_edge,
        even_dims,
    )?;
    let target_w = first_scaled.width;
    let target_h = first_scaled.height;
    let mut prev_raw_bgra = first_bgra;
    let mut prev_raw_dims = (w, h);
    let mut current = Arc::new(first_scaled);

    let start = Instant::now();
    let mut samples = vec![RecordedSample {
        timestamp_ms: 0,
        frame: current.clone(),
    }];

    {
        let mut lock = ready.lock().unwrap();
        if lock.is_none() {
            *lock = Some(Ok(()));
        }
    }

    let mut next_tick = start + interval;
    while !stop_flag.load(Ordering::Acquire) {
        let now = Instant::now();
        if now < next_tick {
            let sleep_for = (next_tick - now).min(Duration::from_millis(10));
            thread::sleep(sleep_for);
            continue;
        }

        if let Ok([l, t, cw, ch]) = get_window_rect(hwnd) {
            if cw > 0 && ch > 0 {
                if let Ok(bgra) = capture_hwnd_bgra(hwnd, l, t, cw, ch) {
                    if prev_raw_dims != (cw, ch) || prev_raw_bgra != bgra {
                        if let Ok(scaled) = crop_and_scale_bgra(
                            &bgra,
                            cw as u32,
                            ch as u32,
                            opts.crop_region,
                            opts.max_edge,
                            even_dims,
                        ) {
                            if scaled.width == target_w && scaled.height == target_h {
                                current = Arc::new(scaled);
                            }
                            prev_raw_bgra = bgra;
                            prev_raw_dims = (cw, ch);
                        }
                    }
                }
            }
        }

        samples.push(RecordedSample {
            timestamp_ms: start.elapsed().as_millis() as u64,
            frame: current.clone(),
        });
        next_tick += interval;
        if Instant::now() > next_tick + interval {
            next_tick = Instant::now() + interval;
        }
    }

    Ok(samples)
}
