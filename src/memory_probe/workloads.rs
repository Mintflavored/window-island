use super::*;
use std::io::Write;
use windows::Win32::{
    Foundation::FILETIME,
    System::Threading::{
        GetCurrentProcess, GetProcessHandleCount, GetProcessIoCounters, GetProcessTimes,
        IO_COUNTERS,
    },
};

use quick_access::Shortcut;

const FRAME_STEP: Duration = Duration::from_nanos(16_666_667);
const MIB: f64 = 1_048_576.0;

#[derive(Default)]
struct Usage {
    cpu_ticks: u64,
    io: IO_COUNTERS,
    memory: MemoryCounters,
    handles: u32,
}

impl Usage {
    fn read() -> Self {
        let mut usage = Self {
            memory: read_memory(),
            ..Self::default()
        };
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe {
            let process = GetCurrentProcess();
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user).unwrap();
            GetProcessIoCounters(process, &mut usage.io).unwrap();
            GetProcessHandleCount(process, &mut usage.handles).unwrap();
        }
        let ticks = |value: FILETIME| {
            (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
        };
        usage.cpu_ticks = ticks(kernel) + ticks(user);
        usage
    }
}

fn measure(
    renderer: &str,
    name: &str,
    kind: &str,
    count: usize,
    paced: bool,
    mut iteration: impl FnMut(usize) -> Option<usize>,
) {
    let before = Usage::read();
    let mut peaks = read_memory();
    let mut handles = before.handles;
    let mut gpu_peak = None;
    let mut work_ms = Vec::with_capacity(count);
    let mut slowest_frame: Option<(usize, f64, FrameTiming)> = None;
    let elapsed = Instant::now();
    for index in 0..count {
        let start = Instant::now();
        if paced { begin_frame_timing(); }
        if let Some(cache) = iteration(index) {
            gpu_peak = Some(gpu_peak.unwrap_or(0).max(cache));
        }
        let work = start.elapsed().as_secs_f64() * 1_000.0;
        work_ms.push(work);
        if paced {
            let frame = take_frame_timing();
            if slowest_frame.as_ref().is_none_or(|(_, previous, _)| work > *previous) {
                slowest_frame = Some((index, work, frame));
            }
        }
        let sample = Usage::read();
        peaks.private_working_set = peaks
            .private_working_set
            .max(sample.memory.private_working_set);
        peaks.working_set = peaks.working_set.max(sample.memory.working_set);
        peaks.private_commit = peaks.private_commit.max(sample.memory.private_commit);
        handles = handles.max(sample.handles);
        if paced {
            if let Some(remaining) =
                (elapsed + FRAME_STEP * (index as u32 + 1)).checked_duration_since(Instant::now())
            {
                std::thread::sleep(remaining);
            }
        }
    }
    let duration = elapsed.elapsed().as_secs_f64();
    let after = Usage::read();
    let cpu_core = (after.cpu_ticks - before.cpu_ticks) as f64 / 100_000.0 / duration;
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let avg = work_ms.iter().sum::<f64>() / count as f64;
    let over_budget = work_ms
        .iter()
        .filter(|&&ms| ms > FRAME_STEP.as_secs_f64() * 1_000.0)
        .count();
    work_ms.sort_by(f64::total_cmp);
    let p95 = (count * 95).div_ceil(100) - 1;
    let value = |x: usize| x as f64 / MIB;
    let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
    let slowest_frame = slowest_frame.map(|(index, work, frame)| serde_json::json!({
        "index": index,
        "work_ms": work,
        "update_ms": ms(frame.update),
        "draw_ms": ms(frame.draw),
        "submit_ms": ms(frame.submit),
        "present_ms": ms(frame.present),
    }));
    println!(
        "{}",
        serde_json::json!({
            "scenario": name,
            "kind": kind,
            "renderer": renderer,
            "iterations": count,
            "elapsed_ms": duration * 1_000.0,
            "paced_hz": paced.then_some(60),
            "cpu_one_core_pct": (duration >= 1.0).then_some(cpu_core),
            "cpu_system_pct": (duration >= 1.0).then_some(cpu_core / cores as f64),
            "work_avg_ms": avg,
            "work_p95_ms": work_ms[p95],
            "work_max_ms": work_ms[count - 1],
            "slowest_frame": slowest_frame,
            "iterations_over_16_7ms": paced.then_some(over_budget),
            "private_ram_peak_mib": value(peaks.private_working_set),
            "private_commit_peak_mib": value(peaks.private_commit),
            "working_set_peak_mib": value(peaks.working_set),
            "skia_gpu_cache_peak_mib": gpu_peak.map(value),
            "handle_peak": handles,
            "page_faults": after.memory.page_faults.saturating_sub(before.memory.page_faults),
            "read_bytes": after.io.ReadTransferCount - before.io.ReadTransferCount,
            "write_bytes": after.io.WriteTransferCount - before.io.WriteTransferCount,
        })
    );
    let _ = std::io::stdout().flush();
}

fn fixture_image(size: (i32, i32), index: usize) -> skia_safe::Data {
    let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    let canvas = surface.canvas();
    canvas.clear(Color::WHITE);
    let font = Font::from_typeface(
        skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap(),
        28.0,
    );
    let lines = if size.0 > 1000 { 14 } else { 4 };
    for row in 0..lines {
        let y = 52.0 + 51.0 * row as f32;
        let text = if row == lines - 1 {
            format!("The current platform is {}", index + 1)
        } else {
            format!(
                "Please read the instructions before arrival, section {}",
                row + 1
            )
        };
        canvas.draw_str(&text, (20.0, y), &font, &Paint::default());
        if size.0 > 1000 {
            canvas.draw_str(
                format!("Train {} arrives at noon", row + 50),
                (1000.0, y),
                &font,
                &Paint::default(),
            );
        }
    }
    surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, None)
        .unwrap()
}

fn track(index: usize, art: &std::sync::Arc<media::Cover>) -> media::Track {
    media::Track {
        source: "Spotify.exe".into(),
        title: format!("Benchmark Track {}", index + 1),
        artist: "Window Island".into(),
        album: "Synthetic fixtures".into(),
        playing: true,
        cover: Some(art.clone()),
        position: 0,
        start: 0,
        end: 1_800_000_000,
        seekable: true,
    }
}

fn notice(id: u32, app_id: &str) -> notifications::Item {
    notifications::Item {
        id,
        created_at: i64::from(id),
        app_id: app_id.to_owned(),
        title: format!("Проверка уведомлений №{id}"),
        body: "Длинная тестовая строка для проверки переноса текста и анимации баннера.".into(),
    }
}

fn devices(kind: &str) -> Vec<audio_devices::Device> {
    (0..7)
        .map(|id| audio_devices::Device {
            id: format!("{kind}-{id}"),
            name: format!("Тестовое устройство {kind} {id}"),
            selected: id == 0,
        })
        .collect()
}

fn question() -> codex_reply::Question {
    codex_reply::Question {
        question: "Как открыть результаты автоматического замера производительности?".into(),
        options: vec![
            "Открыть отчёт в таблице".into(),
            "Показать только основные цифры".into(),
            "Проверить ещё раз".into(),
        ],
        text: true,
    }
}

fn audio_status() -> system_status::Status {
    system_status::Status {
        volume: Some((68, false)),
        brightness: Some(70),
        microphone_muted: Some(false),
        microphone_active: Some(true),
        camera_active: Some(true),
        sessions: (0..12)
            .map(|id| system_status::Session {
                id: format!("session-{id}"),
                pid: id + 100,
                name: format!("Аудиосессия приложения {id}"),
                volume: 65,
                muted: id == 4,
            })
            .collect(),
        ..Default::default()
    }
}

fn spectrum(app: &mut App, index: usize) {
    app.meter
        .as_ref()
        .unwrap()
        .benchmark_levels(std::array::from_fn(|band| {
            if band < 2 && index % 20 < 3 {
                0.9
            } else {
                0.18 + ((index as f32 * 0.21 + band as f32).sin() + 1.0) * 0.22
            }
        }));
}

struct Workloads {
    app: App,
    renderer: &'static str,
    count: usize,
    scenario: Option<String>,
    completed_scenes: usize,
    media: std::sync::mpsc::Sender<media::Observation>,
    art: [std::sync::Arc<media::Cover>; 2],
}

impl Workloads {
    fn reset(&mut self) {
        let app = &mut self.app;
        app.expanded = false;
        app.opening = Motion::default();
        app.height = Motion {
            value: 46.0 / HT as f32,
            velocity: 0.0,
        };
        app.hovered = false;
        app.settings = false;
        app.settings_placement_open = false;
        app.devices_view = false;
        app.windows_view = false;
        app.quick_view = None;
        app.page = 0;
        app.window_page = 0;
        app.status = Default::default();
        app.drag = None;
        app.preview = None;
        app.shortcuts = quick_access::Shortcuts::benchmark(0);
        app.search_status = None;
        app.timers = Default::default();
        app.timer_edit = None;
        app.focus = Default::default();
        app.focus_options_open = false;
        app.focus_motion = Motion::default();
        app.assistant_tasks.clear();
        app.codex_working_observed = false;
        app.close_codex_reply();
        app.claude_pending = None;
        app.clear_notification_banner();
        app.notification_items.clear();
        app.notification_loaded = true;
        app.notification_access = Some(true);
        app.notifications_enabled = true;
        app.lyrics_enabled = false;
        app.lyrics_requested = None;
        app.lyrics_data = None;
        app.lyrics_visibility = Motion::default();
        app.lyric_line_visibility = Motion::default();
        app.lyrics_transition = LyricTransition::default();
        app.music_mode = None;
        app.visualizer_style = crate::visualizer::Style::Bars;
        app.visualizer_motion = Default::default();
        app.music_mode_visibility = Motion::default();
        app.media_visibility = Motion::default();
        app.backdrop_visibility = Motion::default();
        app.playback.spotify_state = spotify::State::Disconnected;
        app.playback.track = None;
        app.playback.cover = None;
        app.playback.previous_cover = None;
        app.playback.blurred_cover = None;
        app.playback.previous_blurred_cover = None;
        app.dropped_files.clear();
        app.file_icon = None;
        app.file_hover = false;
        app.file_hover_visibility = Motion::default();
        app.file_visibility = Motion::default();
        app.compact_feedback = None;
        app.active_downloads.clear();
        app.recent_downloads.clear();
        app.pending_downloads.clear();
        app.download_presented = None;
        app.downloads_view = false;
        app.mirror_reveal = None;
        app.airplay_error = None;
        app.reduce = false;
        app.windows.clear();
        app.clipboard_history.lock().unwrap().entries.clear();
    }

    fn scene(
        &mut self,
        name: &str,
        setup: impl FnOnce(&mut App),
        mut frame: impl FnMut(&mut App, usize),
    ) {
        if self.scenario.as_deref().is_some_and(|selected| selected != name) {
            return;
        }
        self.completed_scenes += 1;
        self.reset();
        if name == "combined_music_lyrics_files_downloads_notifications" && self.renderer == "gpu"
            && std::env::var_os("WINDOW_ISLAND_GPU_WARM_NOTICES").is_some()
        {
            for _ in 0..60 {
                self.app.last = Instant::now() - FRAME_STEP;
                self.app.assistant_status_read = Some(Instant::now());
                self.app.render();
                if !self.app.moving { break; }
            }
            self.warm_gpu_panel();
        }
        setup(&mut self.app);
        for _ in 0..24 {
            self.app.last = Instant::now() - FRAME_STEP;
            self.app.assistant_status_read = Some(Instant::now());
            self.app.render();
        }
        if name == "expand_collapse" && self.renderer == "gpu" {
            // Let configured startup motions settle before probing the idle warmup path.
            for _ in 0..60 {
                if !self.app.moving {
                    break;
                }
                self.app.last = Instant::now() - FRAME_STEP;
                self.app.assistant_status_read = Some(Instant::now());
                self.app.render();
            }
        }
        if name == "expand_collapse" && self.renderer == "gpu"
            && std::env::var_os("WINDOW_ISLAND_GPU_COLD_PANEL").is_none()
        {
            self.warm_gpu_panel();
        }
        let renderer = self.renderer;
        let count = self.count;
        let app = &mut self.app;
        measure(renderer, name, "ui", count, true, |index| {
            frame(app, index);
            app.assistant_status_read = Some(Instant::now());
            app.render();
            app.gpu
                .as_ref()
                .and_then(|gpu| gpu.memory_probe_cache())
                .map(|(bytes, _, _)| bytes)
        });
    }

    fn warm_gpu_panel(&mut self) {
        let mut stages = Vec::new();
        while let Some(deadline) = self.app.panel_warm_deadline() {
            let start = Instant::now();
            assert!(self.app.warm_gpu_panel_if_idle(start.max(deadline)));
            stages.push(start.elapsed().as_secs_f64() * 1_000.0);
            assert!(stages.len() <= 7, "GPU warmup must terminate");
        }
        assert!(!stages.is_empty(), "expected an idle GPU warmup");
        println!("gpu panel warmup stages in ms: {stages:.2?}");
    }

    fn run(&mut self, event_loop: &ActiveEventLoop) {
        let art = self.art.clone();
        let music = |app: &mut App, mode: bool, with_lyrics: bool| {
            let item = track(0, &art[0]);
            app.playback.cover = Some(art[0].image.clone());
            app.playback.blurred_cover = art[0].blurred.clone();
            app.playback.cover_palette = art[0].palette;
            app.playback.previous_palette = app.playback.cover_palette;
            app.music_mode = mode.then_some(crate::MusicStyle::Classic);
            if with_lyrics {
                let query = media_lyrics_query(&item).unwrap();
                app.lyrics_enabled = true;
                app.lyrics_requested = Some(query.clone());
                app.lyrics_data = Some(lyrics::ResultSet {
                    request: lyrics::Request { query, source: lyrics::Source::Lrclib },
                    lines: lyrics::parse_lrc("[00:00.00]A line of text in the compact island\n[00:04.00]この歌の歌詞はここに表示されます。 A second long line").into(),
                    instrumental: false,
                    retry_after: None,
                });
            }
            app.playback.track = Some(item);
        };
        let music_tick = |app: &mut App, i| {
            spectrum(app, i);
            app.playback.track.as_mut().unwrap().position =
                if i % 36 < 18 { 10_000_000 } else { 48_000_000 };
        };
        self.scene("compact_forced_redraw", |_| {}, |_, _| {});
        self.scene(
            "hover_animation",
            |_| {},
            |app, i| app.hovered = i % 30 < 15,
        );
        self.scene(
            "expand_collapse",
            |app| app.status = audio_status(),
            |app, i| app.expanded = i % 48 < 24,
        );
        self.scene(
            "reduced_motion",
            |app| {
                app.reduce = true;
                app.status = audio_status();
            },
            |app, i| app.expanded = i % 48 < 24,
        );
        self.scene(
            "settings",
            |app| {
                app.expanded = true;
                app.settings = true;
            },
            |_, _| {},
        );
        self.scene(
            "shortcut_grid",
            |app| {
                app.expanded = true;
                app.settings = true;
                app.settings_placement_open = true;
                app.shortcuts = quick_access::Shortcuts::benchmark(
                    Shortcut::ALL
                        .iter()
                        .fold(0, |mask, item| mask | item.mask()),
                );
            },
            |app, i| app.reorder_selected = Some(Shortcut::ALL[(i / 9) % Shortcut::ALL.len()]),
        );
        self.scene(
            "compact_music_spectrum",
            |app| music(app, false, false),
            music_tick,
        );
        for (scenario, style) in [
            ("visualizer_vortex", crate::visualizer::Style::Vortex),
            ("visualizer_eclipse", crate::visualizer::Style::Eclipse),
            ("visualizer_dust", crate::visualizer::Style::Dust),
            ("visualizer_membrane", crate::visualizer::Style::Membrane),
            ("visualizer_lyrics", crate::visualizer::Style::Lyrics),
        ] {
            self.scene(scenario, |app| {
                music(app, true, style == crate::visualizer::Style::Lyrics);
                app.visualizer_style = style;
            }, music_tick);
        }
        self.scene("compact_lyrics", |app| music(app, false, true), music_tick);
        self.scene(
            "music_mode_gradient_bass",
            |app| music(app, true, false),
            music_tick,
        );
        for (scenario, style) in [
            ("music_trajectories_sksl", crate::MusicStyle::Trajectories),
            ("music_red_noise_sksl", crate::MusicStyle::RedNoise),
            ("music_crt_sksl", crate::MusicStyle::Crt),
        ] {
            self.scene(scenario, |app| {
                music(app, true, false);
                app.music_mode = Some(style);
            }, music_tick);
        }
        self.scene(
            "music_mode_lyrics",
            |app| music(app, true, true),
            music_tick,
        );
        self.scene(
            "expanded_player_spotify",
            |app| {
                music(app, false, false);
                app.expanded = true;
                app.quick_view = Some(Shortcut::Music);
                app.playback.spotify_state = spotify::State::Ready {
                    title: "Benchmark Track 1".into(),
                    artists: vec!["Window Island".into()],
                    uri: Some("spotify:track:1VoTe7qVyqyMNLgZpQeugO".into()),
                    saved: Some(false),
                };
            },
            |app, i| app.playback.track.as_mut().unwrap().position = i as i64 * 8_000_000,
        );
        let sender = self.media.clone();
        self.scene(
            "track_change_artwork_swap",
            |app| music(app, true, false),
            |app, i| {
                if i % 18 == 0 {
                    let index = i / 18 % 2;
                    sender.send(media::Observation { track: Some(track(index, &art[index])), sampled_at: Instant::now() }).unwrap();
                }
                spectrum(app, i);
            },
        );
        self.scene(
            "volume_brightness_drag",
            |app| {
                app.expanded = true;
                app.status = audio_status();
                app.status.sessions.clear();
            },
            |app, i| {
                let control = if i % 48 < 24 {
                    Drag::Master
                } else {
                    Drag::Brightness
                };
                app.drag = Some(control.clone());
                app.preview = Some((control, (i % 24) as f32 / 23.0));
            },
        );
        self.scene(
            "mixer_with_page_and_slider",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::Mixer);
                app.status = audio_status();
            },
            |app, i| {
                app.page = i / 24 % 3;
                let control = Drag::Session(format!("session-{}", app.page * 4));
                app.drag = Some(control.clone());
                app.preview = Some((control, (i % 24) as f32 / 23.0));
            },
        );
        self.scene(
            "audio_devices_privacy",
            |app| {
                app.expanded = true;
                app.devices_view = true;
                app.status = audio_status();
                app.status.outputs = Some(devices("вывода"));
                app.status.inputs = Some(devices("ввода"));
            },
            |app, i| {
                app.output_page = i / 24 % 3;
                app.input_page = (i / 24 + 1) % 3;
                app.status.microphone_muted = Some(i / 12 % 2 != 0);
            },
        );
        self.scene(
            "app_volume_banner",
            |_| {},
            |app, i| {
                if i % 10 == 0 {
                    app.show_app_volume(
                        Ok(system_status::AppVolume {
                            name: "Тестовое приложение".into(),
                            path: None,
                            level: (i % 100) as u8,
                            previous_level: i.saturating_sub(10) as u8 % 100,
                            muted: false,
                        }),
                        Instant::now(),
                    );
                }
            },
        );
        let windows: Vec<_> = (0..8)
            .map(|index| {
                event_loop
                    .create_window(
                        WindowAttributes::default()
                            .with_title(format!("Диагностическое окно №{index}"))
                            .with_visible(false),
                    )
                    .unwrap()
            })
            .collect();
        let hwnd = |window: &Window| match window.window_handle().unwrap().as_raw() {
            RawWindowHandle::Win32(raw) => raw.hwnd.get() as H,
            _ => unreachable!(),
        };
        self.scene(
            "window_list_and_paging",
            |app| {
                app.expanded = true;
                app.windows_view = true;
                app.windows = windows.iter().map(hwnd).collect();
            },
            |app, i| app.window_page = i / 24 % 2,
        );
        self.scene(
            "clipboard_history",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::Clipboard);
                app.clipboard_history.lock().unwrap().entries = (0..12)
                    .map(|i| format!("Запись буфера {i}\nВторая строка синтетического текста"))
                    .collect();
            },
            |app, i| app.page = i / 24 % 3,
        );
        self.scene(
            "file_drag_hover",
            |_| {},
            |app, i| {
                app.file_hover = i % 48 < 24;
                app.file_side = if i / 24 % 2 == 0 { -1 } else { 1 };
                if i % 48 == 0 {
                    app.file_hover_started = Some(Instant::now());
                }
            },
        );
        self.scene(
            "file_drop_and_shelf",
            |_| {},
            |app, i| {
                if i == 6 {
                    app.download_tx
                        .send(downloads::Event::PhoneFile("photo-from-phone.jpg".into()))
                        .unwrap();
                }
                if i == 30 {
                    app.expanded = true;
                    app.quick_view = Some(Shortcut::Files);
                }
            },
        );
        self.scene(
            "download_progress_and_completion",
            |_| {},
            |app, i| {
                if i == 0 || i == 15 {
                    app.download_tx
                        .send(downloads::Event::Progress {
                            active: vec![downloads::Transfer {
                                path: "test-archive.zip".into(),
                                bytes: ((i + 1) * 1024 * 1024) as u64,
                            }],
                            canceled: vec![],
                        })
                        .unwrap();
                }
                if i == 35 {
                    app.download_tx
                        .send(downloads::Event::Completed("test-archive.zip".into()))
                        .unwrap();
                }
            },
        );
        self.scene(
            "download_history",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::Files);
                app.downloads_view = true;
                app.recent_downloads = (0..12)
                    .map(|i| format!("browser-download-{i}.zip").into())
                    .collect();
            },
            |app, i| app.page = i / 24 % 3,
        );
        self.scene(
            "windows_notification_banner",
            |_| {},
            |app, i| {
                if i % 22 == 0 {
                    app.notification_tx
                        .send(notifications::Event::Item(notice(
                            i as u32 + 1,
                            "Benchmark",
                        )))
                        .unwrap();
                }
            },
        );
        self.scene(
            "notification_center",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::Notifications);
                app.notification_items = (1..=16).map(|id| notice(id, "Benchmark")).collect();
            },
            |app, i| app.page = i / 24 % 3,
        );
        self.scene(
            "focus_with_notification_burst",
            |app| {
                app.focus.start(Instant::now(), 25);
            },
            |app, i| {
                if i % 4 == 0 {
                    app.notification_tx
                        .send(notifications::Event::Item(notice(
                            i as u32 + 1,
                            "Benchmark",
                        )))
                        .unwrap();
                }
            },
        );
        self.scene(
            "assistant_status",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::Assistants);
                app.assistant_tasks = vec![
                    assistant_status::benchmark_task(false, assistant_status::State::Working),
                    assistant_status::benchmark_task(true, assistant_status::State::Waiting),
                ];
            },
            |app, i| {
                app.assistant_tasks[0].state = if i / 20 % 2 == 0 {
                    assistant_status::State::Working
                } else {
                    assistant_status::State::Done
                };
            },
        );
        for (name, claude) in [("codex_reply", false), ("claude_reply", true)] {
            self.scene(
                name,
                |app| {
                    app.expanded = true;
                    app.quick_view = Some(Shortcut::Notifications);
                    app.codex_reply_id = Some(1);
                    app.codex_question = Some(question());
                    app.claude_reply_active = claude;
                },
                |app, i| {
                    app.codex_editing = i % 40 >= 20;
                    app.codex_choice = (!app.codex_editing).then_some(i / 10 % 3);
                    app.codex_input = if app.codex_editing {
                        format!("Тестовый ответ {}", i / 4)
                    } else {
                        String::new()
                    };
                },
            );
        }
        for (name, mode) in [
            ("timer_running", timers::Mode::Timer),
            ("stopwatch_running", timers::Mode::Stopwatch),
        ] {
            self.scene(
                name,
                |app| {
                    app.expanded = true;
                    app.quick_view = Some(Shortcut::Timer);
                    app.timers.mode = mode;
                    app.timers.toggle(Instant::now());
                },
                |_, _| {},
            );
        }
        self.scene(
            "translation_mode_selection",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::ScreenTranslate);
            },
            |app, i| {
                let rect = translation_buttons()[(i / 12) % 3].1;
                app.cursor = (f64::from(rect.center_x()), f64::from(rect.center_y()));
            },
        );
        self.scene(
            "search_and_ocr_feedback",
            |app| {
                app.expanded = true;
            },
            |app, i| {
                if i % 16 == 0 {
                    let state = [
                        "Выдели область",
                        "Распознаём текст…",
                        "Открываем Google Lens…",
                    ];
                    app.search_tx
                        .send(state[(i / 16) % state.len()].into())
                        .unwrap();
                }
            },
        );
        self.scene(
            "airplay_panel",
            |app| {
                app.expanded = true;
                app.quick_view = Some(Shortcut::ScreenMirror);
            },
            |app, i| {
                app.airplay_error = (i / 18 % 2 == 1).then_some("Приёмник AirPlay не запущен");
            },
        );
        let video = event_loop
            .create_window(
                WindowAttributes::default()
                    .with_visible(false)
                    .with_title("AirPlay benchmark fixture")
                    .with_inner_size(winit::dpi::PhysicalSize::new(240_u32, 430_u32)),
            )
            .unwrap();
        let video =
            airplay_window::VideoWindow::benchmark(windows::Win32::Foundation::HWND(hwnd(&video)));
        self.scene(
            "airplay_reveal_animation",
            |_| {},
            |app, i| {
                if i == 0 {
                    app.mirror_reveal = Some(airplay_window::Reveal::new(video, Instant::now()));
                }
            },
        );
        self.scene(
            "combined_music_lyrics_files_downloads_notifications",
            |app| {
                music(app, true, true);
                app.dropped_files.push("synthetic-photo.jpg".into());
                app.file_icon = app.playback.cover.clone();
            },
            |app, i| {
                music_tick(app, i);
                if i % 24 == 0 {
                    app.notification_tx
                        .send(notifications::Event::Item(notice(
                            i as u32 + 1,
                            "Benchmark",
                        )))
                        .unwrap();
                }
                if i == 3 {
                    app.download_tx
                        .send(downloads::Event::Progress {
                            active: vec![downloads::Transfer {
                                path: "test-video.mp4".into(),
                                bytes: 42_000_000,
                            }],
                            canceled: vec![],
                        })
                        .unwrap();
                }
            },
        );
    }
}

impl ApplicationHandler for Workloads {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.app.resumed(event_loop);
        let requested = if self.renderer == "light" {
            RendererMode::Light
        } else {
            RendererMode::Gpu
        };
        assert_eq!(
            self.app.renderer == requested,
            true,
            "requested renderer did not initialize"
        );
        self.run(event_loop);
        assert!(self.completed_scenes > 0, "unknown workload scenario");
        self.reset();
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

#[test]
#[ignore = "renders hidden diagnostic windows and reads synthetic workloads"]
fn measure_workloads() {
    assert!(
        enabled(),
        "set WINDOW_ISLAND_MEMORY_PROBE to raster or control"
    );
    let mode = std::env::var("WINDOW_ISLAND_MEMORY_PROBE").unwrap();
    let renderer = match mode.as_str() {
        "raster" => "light",
        "control" => "gpu",
        _ => panic!("set renderer to raster or control"),
    };
    let count = std::env::var("WINDOW_ISLAND_WORKLOAD_FRAMES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(72);
    assert!((48..=600).contains(&count));
    let mut builder = EventLoop::<()>::with_user_event();
    builder.with_any_thread(true);
    let loop_ = builder.build().unwrap();
    let mut app = App::new(loop_.create_proxy());
    app.startup_proxy = None;
    app.clipboard_enabled.store(false, Ordering::Relaxed);
    app.renderer = if renderer == "light" {
        RendererMode::Light
    } else {
        RendererMode::Gpu
    };
    app.preferred_renderer = app.renderer;
    app.meter = Some(audio_meter::Meter::benchmark());
    let (media, media_rx) = std::sync::mpsc::channel();
    app.playback.set_test_receiver(media_rx);
    let art = [0, 1].map(|index| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((1024, 1024)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(if index == 0 {
            Color::from_rgb(125, 29, 68)
        } else {
            Color::from_rgb(18, 87, 107)
        });
        let mut paint = Paint::default();
        for stripe in 0..28 {
            paint.set_color(Color::from_rgb(
                ((stripe * 7 + 41 * index) % 255) as u8,
                ((stripe * 11 + 12 * index) % 255) as u8,
                ((stripe * 13 + 19 * index) % 255) as u8,
            ));
            canvas.draw_circle(
                (stripe as f32 * 37.0, 160.0 + stripe as f32 * 27.0),
                180.0,
                &paint,
            );
        }
        let bytes = surface
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .unwrap();
        media::Cover::decode(bytes.as_bytes(), None).expect("generated cover decodes")
    });
    loop_
        .run_app(&mut Workloads {
            app,
            renderer,
            count,
            scenario: std::env::var("WINDOW_ISLAND_WORKLOAD_SCENARIO").ok(),
            completed_scenes: 0,
            media,
            art,
        })
        .unwrap();
}

struct FixtureDirectory {
    path: std::path::PathBuf,
    files: Vec<std::path::PathBuf>,
}

impl FixtureDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("window-island-load-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self {
            path,
            files: Vec::new(),
        }
    }

    fn fixture(&mut self, name: String) -> std::path::PathBuf {
        let path = self.path.join(name);
        std::fs::write(&path, [0; 128]).unwrap();
        self.files.push(path.clone());
        path
    }
}

impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[test]
#[ignore = "reads Windows OCR and audio APIs and writes temporary fixtures"]
fn measure_workers() {
    let worker = |name, count, operation: &mut dyn FnMut(usize)| {
        measure("n/a", name, "worker_synthetic", count, false, |index| {
            operation(index);
            None
        });
    };
    audio_meter::benchmark_fft(|operation| worker("audio_spectrum_fft", 300, &mut |_| operation()));
    system_status::benchmark_read(|operation| {
        measure(
            "n/a",
            "windows_audio_and_brightness_read",
            "worker_read_only",
            12,
            false,
            |_| {
                operation();
                None
            },
        );
    });

    let mut downloads = FixtureDirectory::new();
    let files: Vec<_> = (0..256)
        .map(|id| {
            let suffix = if id % 4 == 0 { "zip.crdownload" } else { "zip" };
            downloads.fixture(format!("download-{id}.{suffix}"))
        })
        .collect();
    downloads::benchmark_snapshot(&downloads.path, false, |operation| {
        worker("downloads_folder_256", 24, &mut |index| {
            std::fs::write(&files[index * 4], vec![0; 128 + index * 64]).unwrap();
            operation();
        });
    });
    drop(downloads);
    let mut inbox = FixtureDirectory::new();
    let files: Vec<_> = (0..128)
        .map(|id| inbox.fixture(format!("iphone-{id}.jpg")))
        .collect();
    downloads::benchmark_snapshot(&inbox.path, true, |operation| {
        worker("iphone_inbox_128", 24, &mut |index| {
            std::fs::write(&files[index], vec![0; 128 + index * 64]).unwrap();
            operation();
        });
    });
    worker("file_icons_and_shell_payload", 24, &mut |_| {
        shelf::benchmark_file_icons(&files[..4]);
    });
    worker("file_icons_repeated_and_shell_payload", 24, &mut |_| {
        shelf::benchmark_cached_file_icons(&files[..4]);
    });

    let text = (0..75)
        .map(|i| {
            format!(
                "[{:02}:{:02}.00]Synthetic timed song line {i}\n",
                i / 30,
                (i % 30) * 2
            )
        })
        .collect::<String>();
    worker("lyrics_lrc_parse_and_sync", 150, &mut |i| {
        let data = lyrics::parse_lrc(&text);
        std::hint::black_box(lyrics::current_line(&data, i as u64 * 700));
    });

    let cover = fixture_image((1024, 1024), 0);
    worker("cover_decode_and_prepare", 20, &mut |_| {
        std::hint::black_box(media::Cover::decode(cover.as_bytes(), None).expect("generated cover decodes"));
    });

    let area = [0, 1].map(|index| fixture_image((768, 450), index));
    let monitor = [0, 1].map(|index| fixture_image((1920, 1080), index));
    let scaled_4k = [0, 1].map(|index| fixture_image((2600, 1462), index));
    worker("lens_image_encode_1080p", 8, &mut |i| {
        screen_search::benchmark_image_upload(monitor[i % monitor.len()].as_bytes());
    });
    worker("ocr_area", 12, &mut |i| {
        std::hint::black_box(
            screen_ocr::recognize_for_translation(area[i % area.len()].as_bytes()).unwrap(),
        );
    });
    worker("ocr_monitor_1080p", 12, &mut |i| {
        std::hint::black_box(
            screen_ocr::recognize_for_translation(monitor[i % monitor.len()].as_bytes()).unwrap(),
        );
    });
    screen_translation::benchmark_live_translation((768, 450), &area, |operation| {
        worker("live_translation_area", 10, operation);
    });
    screen_translation::benchmark_live_translation((1920, 1080), &monitor, |operation| {
        worker("live_monitor_1080p", 10, operation);
    });
    screen_translation::benchmark_live_translation((3840, 2160), &scaled_4k, |operation| {
        worker("live_monitor_4k", 10, operation);
    });
}
