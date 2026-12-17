mod workloads;

use super::*;
use winit::platform::windows::EventLoopBuilderExtWindows;

#[repr(C)]
#[derive(Default)]
struct MemoryCounters {
    size: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    peak_paged_pool: usize,
    paged_pool: usize,
    peak_nonpaged_pool: usize,
    nonpaged_pool: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_commit: usize,
    private_working_set: usize,
    shared_commit: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> H;
    fn K32GetProcessMemoryInfo(process: H, counters: *mut MemoryCounters, size: u32) -> i32;
}

fn read_memory() -> MemoryCounters {
    let mut counters = MemoryCounters {
        size: std::mem::size_of::<MemoryCounters>() as u32,
        ..Default::default()
    };
    assert_ne!(
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.size) },
        0
    );
    counters
}

fn sample(stage: &str, app: &App) {
    let counters = read_memory();
    let gpu = app.gpu.as_ref().and_then(|gpu| gpu.memory_probe_cache());
    println!(
        "{}",
        serde_json::json!({
            "stage": stage,
            "private_ram": counters.private_working_set,
            "private_commit": counters.private_commit,
            "working_set": counters.working_set,
            "gpu_cache": gpu.map(|(used, _, _)| used),
            "gpu_purgeable": gpu.map(|(_, purgeable, _)| purgeable),
            "gpu_cache_limit": gpu.map(|(_, _, limit)| limit),
            "cpu_cache": skia_safe::graphics::resource_cache_total_bytes_used(),
            "font_cache": skia_safe::graphics::font_cache_used(),
        })
    );
}

#[derive(Clone, Copy, Default)]
struct FrameTiming {
    update: Duration,
    draw: Duration,
    submit: Duration,
    present: Duration,
}

thread_local! {
    static FRAME_TIMING: std::cell::Cell<Option<FrameTiming>> = const { std::cell::Cell::new(None) };
}

fn begin_frame_timing() {
    FRAME_TIMING.set(Some(FrameTiming::default()));
}

fn take_frame_timing() -> FrameTiming {
    FRAME_TIMING.take().unwrap_or_default()
}

pub(super) fn record_frame_draw(update: Duration, draw: Duration) {
    FRAME_TIMING.with(|slot| {
        if let Some(mut timing) = slot.get() {
            timing.update = update;
            timing.draw = draw;
            slot.set(Some(timing));
        }
    });
}

pub(super) fn record_frame_present(submit: Duration, present: Duration) {
    FRAME_TIMING.with(|slot| {
        if let Some(mut timing) = slot.get() {
            timing.submit = submit;
            timing.present = present;
            slot.set(Some(timing));
        }
    });
}

struct Probe {
    app: App,
    mode: String,
}

impl Probe {
    fn draw_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.app.last = Instant::now() - Duration::from_millis(16);
            self.app.render();
        }
    }

    fn warm(&mut self) {
        let app = &mut self.app;
        let image = skia_safe::Image::from_encoded(skia_safe::Data::new_copy(include_bytes!(
            "../assets/claude-icon.png"
        )))
        .unwrap();
        app.playback.cover = Some(image_with_mipmaps(image.clone()));
        app.playback.blurred_cover = blurred_cover(&image);
        app.file_icon = Some(image_with_mipmaps(image));
        app.dropped_files
            .push(std::path::PathBuf::from("memory-probe.png"));
        app.playback.track = Some(media::Track {
            source: "memory-probe".into(),
            title: "Memory probe".into(),
            album: String::new(),
            artist: "Window Island".into(),
            playing: true,
            cover: None,
            position: 20_000_000,
            start: 0,
            end: 1_200_000_000,
            seekable: true,
        });
        self.draw_frames(45);
        sample("music_and_file", &self.app);

        self.app.notification = Some((
            notifications::Item {
                id: 1,
                created_at: 0,
                app_id: String::new(),
                title: "Проверка памяти".into(),
                body: "Тестовый баннер. Смена состояния островка.".into(),
            },
            Instant::now(),
        ));
        self.app.notification_slide.value = 0.0;
        self.draw_frames(35);
        sample("notification", &self.app);
        self.app.clear_notification_banner();

        self.app.expanded = true;
        self.draw_frames(48);
        sample("expanded", &self.app);
        self.app.expanded = false;
        self.app.playback.track.as_mut().unwrap().playing = false;
        self.draw_frames(55);
    }

    fn run(&mut self) {
        if self.mode == "tucked" {
            self.warm();
            self.app.playback.track.as_mut().unwrap().playing = true;
            self.app.music_mode = Some(MusicStyle::Classic);
            self.app.tucked = true;
            self.draw_frames(70);
            assert_eq!(self.app.tuck.value, 1.0);
            let start = Instant::now();
            self.draw_frames(300);
            println!("tucked_300_ms={:.3}", start.elapsed().as_secs_f64() * 1000.0);
            sample("tucked", &self.app);
            assert!(self.app.grip_presented);
            let grip = self.app.window_region.take().unwrap();
            self.draw_frames(1);
            assert_eq!(self.app.window_region, Some(grip));
            assert!(self.app.grip_presented);
            drop(self.app.gpu.take());
            self.draw_frames(1);
            assert!(self.app.gpu.is_some() && self.app.grip_presented);
            self.app.tucked = false;
            self.draw_frames(70);
            assert_eq!(self.app.tuck.value, 0.0);
            assert!(self.app.window_region.unwrap().bottom > 30);
            return;
        }
        self.draw_frames(1);
        sample("first_frame", &self.app);
        if self.mode == "limit" {
            self.app
                .gpu
                .as_mut()
                .expect("first frame initializes the GPU renderer")
                .memory_probe_limit(8 * 1024 * 1024);
        }
        self.warm();
        for index in 0..4 {
            self.app.expanded = false;
            self.draw_frames(48);
            std::thread::sleep(Duration::from_millis(900));
            sample(&format!("idle_before_{index}"), &self.app);

            let cleanup = Instant::now();
            if matches!(self.mode.as_str(), "gpu" | "all") {
                self.app
                    .gpu
                    .as_mut()
                    .unwrap()
                    .memory_probe_cleanup(Duration::from_millis(600));
            }
            if self.mode == "all" {
                skia_safe::graphics::purge_resource_cache();
                skia_safe::graphics::purge_font_cache();
            }
            let cleanup_ms = cleanup.elapsed().as_secs_f64() * 1e3;
            sample(&format!("idle_after_{index}"), &self.app);

            self.app.expanded = true;
            // Start at the first frame that reveals panel content.
            self.app.opening.value = 0.28;
            self.app.opening.velocity = 0.0;
            self.app.last = Instant::now() - Duration::from_millis(16);
            let start = Instant::now();
            self.app.render();
            println!(
                "{}",
                serde_json::json!({
                    "stage": format!("reopen_{index}"),
                    "cleanup_ms": cleanup_ms,
                    "frame_ms": start.elapsed().as_secs_f64() * 1e3,
                })
            );
            self.draw_frames(48);
        }
    }
}

impl ApplicationHandler for Probe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        sample("before_gpu", &self.app);
        self.app.resumed(event_loop);
        self.app
            .window
            .as_ref()
            .unwrap()
            .set_title("Window Island memory probe");
        sample("after_gpu_init", &self.app);
        self.run();
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

#[test]
#[ignore = "runs the real Windows renderer in a diagnostic window"]
fn measure_memory_and_reopen() {
    let mut builder = EventLoop::<()>::with_user_event();
    builder.with_any_thread(true);
    let event_loop = builder.build().unwrap();
    let mut app = App::new(event_loop.create_proxy());
    app.startup_proxy = None;
    app.clipboard_enabled.store(false, Ordering::Relaxed);
    app.reduce = false;
    let mode = std::env::var("WINDOW_ISLAND_MEMORY_PROBE").unwrap_or_else(|_| "control".into());
    assert!(matches!(
        mode.as_str(),
        "control" | "gpu" | "all" | "raster" | "limit" | "tucked"
    ));
    app.renderer = if matches!(mode.as_str(), "raster" | "tucked") { RendererMode::Light } else { RendererMode::Gpu };
    event_loop.run_app(&mut Probe { app, mode }).unwrap();
}

const PROBE_ENV: &str = "WINDOW_ISLAND_MEMORY_PROBE";

pub(super) fn enabled() -> bool {
    std::env::var_os(PROBE_ENV).is_some()
}
