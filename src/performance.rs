use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    mem::size_of,
    os::windows::{io::{AsRawHandle, OwnedHandle}, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex},
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{FILETIME, HANDLE},
        System::{
            JobObjects::AssignProcessToJobObject,
            Performance::{
                PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA,
                PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
                PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
            },
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    },
};
use skia_safe::{Canvas, Color, Font, Rect};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_COUNTER_BYTES: u32 = 4 * 1024 * 1024;
pub(super) const ROW_STEP: f32 = 27.0;

pub(super) fn panel_height() -> f32 {
    super::PANEL_TOP + 166.0
}

pub(super) fn controls() -> (skia_safe::Rect, skia_safe::Rect, skia_safe::Rect) {
    use super::*;
    (trailing_button(RIGHT, PANEL_TOP, 2), trailing_button(RIGHT, PANEL_TOP, 1),
        trailing_button(RIGHT, PANEL_TOP, 0))
}

pub(super) const WINDOWS_PER_PAGE: usize = 3;

pub(super) fn service_button() -> Rect {
    Rect::from_xywh(super::RIGHT - 126.0, super::PANEL_TOP + 121.0, 126.0, 28.0)
}

pub(super) fn window_row(index: usize) -> skia_safe::Rect {
    use super::*;
    Rect::from_xywh(LEFT, PANEL_TOP + 42.0 + ROW_STEP * index as f32, RIGHT - LEFT, ROW_STEP - 3.0)
}

#[derive(Default)]
pub(super) struct Overlay {
    pub enabled: bool,
    pub windows: Vec<super::H>,
    pub window: Option<super::H>,
    pub monitor: Option<Monitor>,
    pub reveal: super::Motion,
    pub regions: Option<[super::WindowRegion; 4]>,
    service_setup: Option<Receiver<bool>>,
    pub service_setup_failed: bool,
    pub service_setup_available: bool,
}

impl Overlay {
    pub fn pages(&self) -> usize {
        self.windows.len().div_ceil(WINDOWS_PER_PAGE).max(1)
    }

    pub fn service_setup_running(&self) -> bool {
        self.service_setup.is_some()
    }

    pub fn setup_service(&mut self, proxy: winit::event_loop::EventLoopProxy<()>) {
        if self.service_setup_running() { return; }
        let (send, receive) = mpsc::channel();
        self.service_setup_failed = false;
        match std::thread::Builder::new().name("island-fps-setup".into()).spawn(move || {
            let result = super::fps_service::install();
            if let Err(error) = &result {
                super::log_island_exit(&error.to_string(), None);
            }
            let _ = send.send(result.is_ok());
            let _ = proxy.send_event(());
        }) {
            Ok(_) => self.service_setup = Some(receive),
            Err(_) => self.service_setup_failed = true,
        }
    }

    pub fn drops(&self, capsule: Rect, scale: f32) -> Option<Drops> {
        let progress = self.reveal.value.clamp(0.0, 1.0);
        if progress <= 0.001 {
            return None;
        }
        let frames = std::array::from_fn(|index| {
            let delay = if index == 0 || index == 3 { 0.0 } else { 0.14 };
            let phase = ((progress - delay) / (1.0 - delay)).clamp(0.0, 1.0);
            let ease = super::smooth_unit(phase);
            let inner = index == 1 || index == 2;
            let inset = if inner { 88.0 } else { 29.0 };
            let right = index >= 2;
            let anchor = if right { capsule.right - inset } else { capsule.left + inset };
            let spread = if right { 1.0 } else { -1.0 };
            let drift = if inner { 1.0 } else { 14.0 };
            let x = (anchor + drift * spread * ease).clamp(33.0, super::W as f32 - 33.0);
            let top = capsule.bottom - 34.0 + (if inner { 55.0 } else { 49.0 }) * ease;
            let width = 46.0 + 16.0 * ease;
            let rect = Rect::from_xywh(x - width / 2.0, top, width, 34.0);
            let neck = super::airplay_window::Neck::geometry(capsule.bottom, rect, scale, phase);
            (rect, neck, super::smooth_unit((phase - 0.49) / 0.41))
        });
        Some(Drops { frames, sample: self.monitor.as_ref().map(|monitor| monitor.sample).unwrap_or_default() })
    }

    pub fn select(&mut self, window: super::H) {
        if self.window != Some(window) {
            self.window = Some(window);
            self.monitor = None;
        }
    }

    pub fn update(&mut self, proxy: &winit::event_loop::EventLoopProxy<()>, active: bool) {
        if let Some(result) = self.service_setup.as_ref().and_then(|setup| match setup.try_recv() {
            Ok(success) => Some(success),
            Err(mpsc::TryRecvError::Disconnected) => Some(false),
            Err(mpsc::TryRecvError::Empty) => None,
        }) {
            self.service_setup = None;
            self.service_setup_failed = !result;
            if result {
                self.service_setup_available = super::fps_service::setup_available();
                self.monitor = None;
            }
        }
        if !active {
            self.monitor = None;
            return;
        }
        let pid = self.window.and_then(|window| {
            let mut pid = 0;
            unsafe { super::GetWindowThreadProcessId(window, &mut pid); }
            (pid > 0).then_some(pid)
        });
        if self.monitor.as_ref().is_none_or(|monitor| monitor.pid != pid) {
            self.monitor = Some(Monitor::start(proxy.clone(), pid));
        }
        if let Some(monitor) = &mut self.monitor {
            monitor.update();
        }
    }
}

pub(super) struct Drops {
    frames: [(Rect, Option<super::airplay_window::Neck>, f32); 4],
    sample: Sample,
}

impl Drops {
    pub fn regions(&self, scale: f32) -> [super::WindowRegion; 4] {
        self.frames.each_ref().map(|(rect, _, _)| super::WindowRegion {
            left: (rect.left * scale).floor() as i32,
            top: (rect.top * scale).floor() as i32,
            right: (rect.right * scale).ceil() as i32 + 1,
            bottom: (rect.bottom * scale).ceil() as i32 + 1,
            diameter: (27.0 * scale).round() as i32,
        })
    }

    pub fn has_neck(&self) -> bool {
        self.frames.iter().any(|(_, neck, _)| neck.is_some())
    }

    pub fn extend_region(&self, region: super::H, scale: f32) {
        use windows::Win32::Graphics::Gdi::{CombineRgn, HRGN, RGN_OR};
        for (index, bounds) in self.regions(scale).into_iter().enumerate() {
            let drop = super::make_island_region(bounds);
            if !drop.is_null() {
                unsafe {
                    CombineRgn(Some(HRGN(region)), Some(HRGN(region)), Some(HRGN(drop)), RGN_OR);
                    super::DeleteObject(drop);
                }
            }
            if let Some(neck) = self.frames[index].1 {
                neck.extend_region(HRGN(region), scale);
            }
        }
    }

    pub fn draw(&self, canvas: &Canvas, font: &Font) {
        let percent = |value: Option<f64>| value.map_or_else(|| "—".into(), |value| format!("{value:.0}%"));
        let values = [
            percent(self.sample.cpu),
            percent(self.sample.gpu),
            self.sample.memory.map_or_else(|| "—".into(), |(used, _)| format!("{:.1} ГБ", used as f64 / 1_073_741_824.0)),
            self.sample.fps.map_or_else(|| "—".into(), |fps| format!("{fps:.0}")),
        ];
        let mut label = font.clone();
        label.set_size(9.0);
        let mut value_font = font.clone();
        value_font.set_size(12.0);
        for (index, &(rect, neck, opacity)) in self.frames.iter().enumerate() {
            if let Some(neck) = neck {
                neck.draw(canvas);
            }
            super::rounded(canvas, rect, 14.0, Color::BLACK);
            for (font, text, y, tone) in [
                (&label, ["CPU", "GPU", "ОЗУ", "FPS"][index], 12.0, 166),
                (&value_font, values[index].as_str(), 26.0, 237),
            ] {
                let width = font.measure_str(text, None).0;
                super::draw_label(canvas, font, text, rect.center_x() - width / 2.0, rect.top + y,
                    Color::from_argb((255.0 * opacity) as u8, tone, tone, tone));
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub memory: Option<(u64, u64)>,
    pub fps: Option<f64>,
    pub fps_error: Option<&'static str>,
}

pub(super) struct Monitor {
    _stop: Sender<()>,
    samples: Receiver<Sample>,
    pid: Option<u32>,
    pub sample: Sample,
}

impl Monitor {
    pub fn has_target(&self) -> bool {
        self.pid.is_some()
    }

    fn start(proxy: winit::event_loop::EventLoopProxy<()>, pid: Option<u32>) -> Self {
        let (stop, cancelled) = mpsc::channel();
        let (publish, samples) = mpsc::sync_channel(1);
        let _ = std::thread::Builder::new().name("island-performance".into()).spawn(move || {
            let mut cpu: Option<CpuTimes> = None;
            let mut gpu = GpuCounter::open();
            let service = pid.filter(|_| super::fps_service::installed());
            let native = pid.and_then(|pid| super::dxgi_fps::Capture::start(pid).ok());
            let mut waiting = 0u8;
            let mut last_direct = None;
            let mut capture = None;
            loop {
                let next_cpu = cpu_times();
                let direct = native.as_ref().and_then(super::dxgi_fps::Capture::sample);
                if let Some(value) = direct {
                    last_direct = Some(value);
                    waiting = 0;
                } else {
                    waiting = waiting.saturating_add(1);
                }
                let (fps, fps_error) = if native.is_some() && waiting <= 2 {
                    capture = None;
                    (last_direct, None)
                } else if let Some(pid) = service {
                    match super::fps_service::fps(pid) {
                        Ok(fps) => (fps, None),
                        Err(_) => (None, Some("Служба FPS недоступна")),
                    }
                } else {
                    pid.map_or((None, None), |pid| {
                        capture.get_or_insert_with(|| PresentCapture::start(pid)).sample()
                    })
                };
                let sample = Sample {
                    cpu: cpu.zip(next_cpu).and_then(|(previous, current)| previous.utilization(current)),
                    gpu: gpu.as_mut().and_then(GpuCounter::sample),
                    memory: memory(),
                    fps,
                    fps_error,
                };
                cpu = next_cpu;
                match publish.try_send(sample) {
                    Ok(()) if proxy.send_event(()).is_err() => break,
                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                    _ => {}
                }
                if !matches!(cancelled.recv_timeout(SAMPLE_INTERVAL), Err(mpsc::RecvTimeoutError::Timeout)) {
                    break;
                }
            }
        });
        Self { _stop: stop, samples, pid, sample: Sample::default() }
    }

    fn update(&mut self) {
        if let Ok(sample) = self.samples.try_recv() {
            self.sample = sample;
        }
    }
}

type FrameSamples = HashMap<u64, (u32, f64)>;

struct PresentCapture {
    child: Option<Child>,
    _job: Option<OwnedHandle>,
    tool: std::path::PathBuf,
    session: String,
    frames: Arc<Mutex<FrameSamples>>,
    error: Option<&'static str>,
}

impl PresentCapture {
    fn start(pid: u32) -> Self {
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(0);
        let tool = std::env::current_exe().ok().and_then(|path| path.parent().map(|directory|
            directory.join("tools").join("PresentMon-2.3.1-x64.exe"))).unwrap_or_default();
        let session = format!("WindowIsland-FPS-{}-{}", std::process::id(), NEXT_SESSION.fetch_add(1, Ordering::Relaxed));
        let mut capture = Self { child: None, _job: None, tool, session, frames: Default::default(), error: None };
        if !capture.tool.is_file() {
            capture.error = Some("Служба FPS недоступна");
            return capture;
        }
        let Ok(job) = super::airplay::kill_on_close_job() else {
            capture.error = Some("Не удалось подготовить PresentMon");
            return capture;
        };
        let launch = Command::new(&capture.tool)
            .args(["--process_id", &pid.to_string(), "--session_name", &capture.session,
                "--terminate_on_proc_exit", "--exclude_dropped",
                "--no_console_stats", "--output_stdout", "--no_track_input", "--no_track_gpu"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn();
        let Ok(mut child) = launch else {
            capture.error = Some("PresentMon недоступен");
            return capture;
        };
        if unsafe { AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(child.as_raw_handle())) }.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            capture.error = Some("Не удалось запустить PresentMon");
            return capture;
        }
        if let Some(stdout) = child.stdout.take() {
            let frames = capture.frames.clone();
            let _ = std::thread::Builder::new().name("island-frame-reader".into()).spawn(move || {
                read_present_stream(BufReader::new(stdout), pid, &frames);
            });
        }
        capture.child = Some(child);
        capture._job = Some(job);
        capture
    }

    fn sample(&mut self) -> (Option<f64>, Option<&'static str>) {
        if self.child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(Some(_)) | Err(_))) {
            self.child = None;
            self.error = Some("FPS недоступен · проверь права ETW");
        }
        let fps = self.frames.lock().ok().and_then(|mut frames| {
            frames.drain().map(|(_, values)| values).max_by_key(|&(count, _)| count)
                .map(|(count, millis)| 1000.0 * f64::from(count) / millis)
        });
        (fps, self.error)
    }
}

impl Drop for PresentCapture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = Command::new(&self.tool)
                .args(["--session_name", &self.session, "--terminate_existing_session"])
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .creation_flags(0x0800_0000).status();
        }
    }
}

fn read_present_stream(reader: impl BufRead, pid: u32, frames: &Mutex<FrameSamples>) {
    let mut columns = None;
    for line in reader.lines().map_while(Result::ok) {
        if line.starts_with("Application,ProcessID,SwapChainAddress,") {
            let index = |name| line.rsplit(',').position(|column| column == name);
            columns = index("ProcessID").zip(index("SwapChainAddress"))
                .zip(index("MsBetweenDisplayChange").or_else(|| index("DisplayedTime")));
            continue;
        }
        let Some(((pid_column, chain_column), time_column)) = columns else { continue };
        if line.rsplit(',').nth(pid_column).and_then(|value| value.parse::<u32>().ok()) != Some(pid) {
            continue;
        }
        let chain = line.rsplit(',').nth(chain_column)
            .and_then(|value| u64::from_str_radix(value.trim_start_matches("0x"), 16).ok());
        let time = line.rsplit(',').nth(time_column).and_then(|value| value.parse::<f64>().ok());
        if let (Some(chain), Some(time)) = (chain, time.filter(|time| (0.001..=5000.0).contains(time))) {
            if let Ok(mut frames) = frames.lock() {
                if frames.len() >= 64 && !frames.contains_key(&chain) {
                    continue;
                }
                let entry = frames.entry(chain).or_default();
                if entry.0 < 4096 {
                    entry.0 += 1;
                    entry.1 += time;
                }
            }
        }
    }
}

#[test]
fn present_stream_uses_display_intervals_and_keeps_swap_chains_separate() {
    let rows = b"Application,ProcessID,SwapChainAddress,DisplayedTime\r\n\
app,7,0x100,16.0\r\n\
app,7,0x100,17.0\r\n\
app,7,0x200,32.0\r\n\
app,7,0x200,NA\r\n\
other,8,0x100,10.0\r\n";
    let frames = Mutex::new(HashMap::new());
    read_present_stream(&rows[..], 7, &frames);
    let frames = frames.into_inner().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[&0x100], (2, 33.0));
    assert_eq!(frames[&0x200], (1, 32.0));
}

#[test]
fn detached_drops_fit_the_render_surface_and_leave_a_gap() {
    let mut overlay = Overlay::default();
    overlay.reveal.value = 1.0;
    for width in [240.0, 340.0, 400.0] {
        let capsule = Rect::from_xywh((super::W as f32 - width) / 2.0, 0.0, width, 54.0);
        let drops = overlay.drops(capsule, 1.25).unwrap();
        assert!(!drops.has_neck());
        assert!(drops.frames.iter().all(|(rect, _, opacity)| {
            rect.left >= 0.0 && rect.right <= super::W as f32 && rect.top > capsule.bottom && *opacity == 1.0
        }));
        assert!(drops.frames.windows(2).all(|pair| pair[0].0.right < pair[1].0.left));
    }
}

#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    total: u64,
}

impl CpuTimes {
    fn utilization(self, current: Self) -> Option<f64> {
        let total = current.total.checked_sub(self.total)?;
        let idle = current.idle.checked_sub(self.idle)?;
        (total > 0 && idle <= total).then(|| (total - idle) as f64 * 100.0 / total as f64)
    }
}

fn cpu_times() -> Option<CpuTimes> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    // Kernel time includes idle time.
    Some(CpuTimes { idle: ticks(idle), total: ticks(kernel) + ticks(user) })
}

fn memory() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullTotalPhys.saturating_sub(status.ullAvailPhys), status.ullTotalPhys))
}

struct GpuCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

impl GpuCounter {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut gpu = Self { query, counter: PDH_HCOUNTER::default(), buffer: Vec::new() };
            (PdhAddEnglishCounterW(query, w!(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut gpu.counter) == 0)
                .then_some(gpu)
        }
    }

    fn sample(&mut self) -> Option<f64> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut count = 0;
            let item_size = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut bytes = (self.buffer.len() * item_size) as u32;
            let buffer = (!self.buffer.is_empty()).then(|| self.buffer.as_mut_ptr());
            let mut status = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, buffer);
            if status == PDH_MORE_DATA && bytes > 0 && bytes <= MAX_COUNTER_BYTES {
                self.buffer.resize((bytes as usize).div_ceil(item_size), Default::default());
                bytes = (self.buffer.len() * item_size) as u32;
                status = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(self.buffer.as_mut_ptr()));
            }
            if status != 0 {
                return None;
            }
            let mut engines = HashMap::<String, f64>::new();
            for entry in self.buffer.get(..count as usize)? {
                if !matches!(entry.FmtValue.CStatus, PDH_CSTATUS_NEW_DATA | PDH_CSTATUS_VALID_DATA) || entry.szName.is_null() {
                    continue;
                }
                let Ok(name) = entry.szName.to_string() else { continue };
                let Some((_, engine)) = name.split_once("_luid_") else { continue };
                let value = entry.FmtValue.Anonymous.doubleValue;
                if value.is_finite() {
                    *engines.entry(engine.to_owned()).or_default() += value.max(0.0);
                }
            }
            engines.into_values().reduce(f64::max).map(|load| load.min(100.0))
        }
    }
}

impl Drop for GpuCounter {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query); }
    }
}
