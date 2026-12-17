use super::*;

fn swipe_up(start: (f64, f64), end: (f64, f64)) -> bool {
    let up = start.1 - end.1;
    up >= 16.0 && up > (end.0 - start.0).abs() * 1.2
}

#[test]
fn swipe_distinguishes_click_diagonal_and_upward_drag() {
    let start = (240.0, 22.0);
    assert!(swipe_up(start, (246.0, -10.0)));
    assert!(!swipe_up(start, (241.0, 19.0)));
    assert!(!swipe_up(start, (278.0, 0.0)));
    assert!(!swipe_up(start, (240.0, 55.0)));
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let monitor = el.primary_monitor();
        self.display = monitor.as_ref().and_then(DisplayLayout::for_monitor).unwrap_or_default();
        let attrs = WindowAttributes::default()
            .with_title("Window Island")
            .with_position(self.display.position)
            .with_inner_size(self.display.size)
            .with_decorations(false)
            .with_transparent(false)
            .with_no_redirection_bitmap(self.renderer == RendererMode::Gpu)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true);
        #[cfg(test)]
        let attrs = if memory_probe::enabled() {
            attrs.with_visible(false)
        } else {
            attrs
        };
        let window = match el.create_window(attrs) {
            Ok(window) => window,
            Err(error) => {
                log_island_exit(&format!("window creation failed: {error}"), None);
                el.exit();
                return;
            }
        };
        let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw()) else {
            log_island_exit("window handle unavailable", None);
            el.exit();
            return;
        };
        self.hwnd = handle.hwnd.get() as H;
        unsafe {
            SetWindowSubclass(self.hwnd, Some(hit_test), 1, 0);
        }
        shelf::start(
            self.hwnd,
            self.search_proxy.clone(),
            self.clipboard_enabled.clone(),
            self.clipboard_history.clone(),
        );
        self.window = Some(window);
        self.sync_display();
        self.last = Instant::now();
        self.window.as_ref().unwrap().request_redraw();
    }
    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {
        let next = self.discord_local.as_ref().and_then(discord_local::Observer::call);
        if self.discord_call.is_some() != next.is_some() {
            discord_local::trace(if next.is_some() { "UI received call" } else { "UI cleared call" });
        }
        self.discord_call = next;
        if self.quick_view == Some(quick_access::Shortcut::Discord) {
            let next = self.discord.as_ref().map(discord::Service::snapshot);
            if let Some(snapshot) = next.as_ref().filter(|snapshot| snapshot.ready && !snapshot.status.is_empty()) {
                if self.discord_snapshot.as_ref().is_none_or(|old| old.status != snapshot.status) {
                    self.search_status = Some((snapshot.status.into(), Instant::now()));
                }
            }
            self.discord_snapshot = next;
        }
        if self.airplay.as_ref().is_some_and(|receiver| !receiver.ready()) {
            self.update_airplay_state();
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                log_island_exit("close requested by Windows", None);
                el.exit();
            }
            WindowEvent::HoveredFile(_) => {
                if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                    let mut point = WinPoint { x: 0, y: 0 };
                    let mut bounds = WinRect { left: 0, top: 0, right: 0, bottom: 0 };
                    if unsafe { GetCursorPos(&mut point) != 0 && GetWindowRect(self.hwnd, &mut bounds) != 0 } {
                        self.file_side = if point.x < (bounds.left + bounds.right) / 2 { -1 } else { 1 };
                    }
                    if !self.file_hover { self.file_hover_started = Some(Instant::now()); }
                    self.file_hover = true;
                    self.kick();
                }
            }
            WindowEvent::HoveredFileCancelled => { self.file_hover = false; self.file_hover_started = None; self.kick(); }
            WindowEvent::DroppedFile(path) => {
                self.file_hover = false;
                self.file_hover_started = None;
                if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                    self.add_file_to_shelf(path);
                    if self.codex_reply_id.is_none() {
                        self.expanded = false;
                    }
                    self.page = 0; self.kick();
                }
            }
            WindowEvent::ScaleFactorChanged { mut inner_size_writer, .. } => {
                if let Some(layout) = self.window.as_ref()
                    .and_then(|window| window.current_monitor())
                    .as_ref()
                    .and_then(DisplayLayout::for_monitor)
                {
                    let _ = inner_size_writer.request_inner_size(layout.size);
                }
                self.display_dirty = true;
                self.kick();
            }
            WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                self.display_dirty = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let logical = self.display.logical_position(position);
                let previous = std::mem::replace(&mut self.cursor, logical);
                if let Some(start) = self.file_press {
                    if (logical.0 - start.0).hypot(logical.1 - start.1) >= 6.0 {
                        self.file_press = None;
                        if let Some(path) = self.dropped_files.first().cloned() {
                            unsafe { ReleaseCapture(); }
                            if shelf::drag_file(&path).is_err() {
                                self.search_status = Some(("Не удалось перетащить файл".into(), Instant::now()));
                            }
                            self.hovered = false;
                            self.kick();
                        }
                    }
                }
                if self.drag.is_some() {
                    self.set_drag_value(false);
                } else if self.reorder_selected.is_some()
                    || (self.expanded || self.download_banner_hit.is_some() || self.updates.hit.is_some())
                    && self.hover_regions.changed(previous, self.cursor)
                {
                    self.hover_dirty = true;
                }
            }
            WindowEvent::MouseWheel { .. } if self.tucked || self.tuck.value > 0.0 => {}
            WindowEvent::MouseWheel { delta, .. }
                if !self.expanded && self.opening.value < 0.10 && !self.file_hover
                    && !self.shortcuts.hidden(quick_access::Shortcut::Volume)
                    && pointer_over_capsule(self.hwnd) =>
            {
                let steps = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(position) => (position.y / 40.0) as f32,
                };
                if steps.is_finite() && steps != 0.0 {
                    let points = (steps.abs() * 5.0).round().clamp(1.0, 25.0);
                    self.adjust_foreground_volume((points * steps.signum()) as i16);
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.expanded
                    && !self.updates.open
                    && !self.settings
                    && !self.windows_view
                    && !self.devices_view
                    && self.quick_view.is_none()
                    && self.opening.value >= 0.92
                    && self.drag.is_none() =>
            {
                let direction = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(position) => position.y as f32,
                };
                if direction != 0.0 {
                    let panel = self.panel();
                    let target = if panel.master && row_hover(self.cursor, panel.top()) {
                        self.status.volume.map(|v| (Drag::Master, v.0))
                    } else if panel.brightness && row_hover(self.cursor, panel.brightness_top()) {
                        self.status.brightness.map(|v| (Drag::Brightness, v))
                    } else if panel.mixer_visible {
                        self.status
                            .sessions
                            .iter()
                            .skip(self.page * PAGE_SIZE)
                            .take(PAGE_SIZE)
                            .enumerate()
                            .find(|(i, _)| row_hover(self.cursor, panel.row(*i)))
                            .map(|(_, session)| (Drag::Session(session.id.clone()), session.volume))
                    } else {
                        None
                    };
                    if let Some((target, confirmed)) = target {
                        let current = self
                            .level(&target, Some(confirmed))
                            .unwrap_or(f32::from(confirmed) / 100.0);
                        let next = (current + direction.signum() * 0.05).clamp(0.0, 1.0);
                        let cursor = self.cursor;
                        self.cursor.0 = f64::from(LEFT + next * (TRACK_END - LEFT));
                        self.drag = Some(target);
                        self.sent_level = None;
                        self.set_drag_value(true);
                        self.drag = None;
                        self.sent_level = None;
                        self.cursor = cursor;
                    }
                }
            }
            WindowEvent::CursorEntered { .. } => {
                self.hovered = true;
                if !self.expanded {
                    self.kick();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.hovered = false;
                self.right_pressed_inside = false;
                let previous = std::mem::replace(&mut self.cursor, (-1000.0, -1000.0));
                if !self.expanded {
                    self.kick();
                } else if self.hover_regions.changed(previous, self.cursor) {
                    self.hover_dirty = true;
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                self.swipe_start = None;
                self.reorder_selected = None;
                if self.tucked {
                    self.tucked = false;
                    self.kick();
                } else if self.tuck.value == 0.0 {
                    self.handle_left_press(el);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(start) = self.swipe_start.take() {
                    // The cursor can leave the rounded region before button-up.
                    let mut point = WinPoint { x: 0, y: 0 };
                    let end = if unsafe { GetCursorPos(&mut point) } != 0 {
                        self.display.logical_position(winit::dpi::PhysicalPosition::new(
                            f64::from(point.x - self.display.position.x),
                            f64::from(point.y - self.display.position.y),
                        ))
                    } else { self.cursor };
                    if swipe_up(start, end) {
                        self.tucked = true;
                        self.expanded = false;
                        self.hovered = false;
                    } else if (start.0 - end.0).hypot(start.1 - end.1) < 10.0 {
                        self.expanded = !self.expanded;
                        if self.expanded && self.shortcuts.inline(quick_access::Shortcut::Windows) {
                            self.refresh_windows();
                        }
                    }
                    if !self.expanded { self.close_codex_reply(); }
                    self.reduce = reduced_motion();
                }
                if self.file_press.take().is_some() {
                    self.settings = false; self.windows_view = false; self.devices_view = false;
                    self.quick_view = Some(quick_access::Shortcut::Files);
                    self.downloads_view = false;
                    self.expanded = true; self.page = 0;
                }
                self.finish_placement_drag();
                self.buttons.release();
                self.finish_drag();
                self.kick();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                self.right_pressed_inside = self.hovered;
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => {
                if std::mem::take(&mut self.right_pressed_inside) && self.hovered {
                    log_island_exit("right click inside the island", None);
                    el.exit();
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && self.codex_editing && !self.codex_reply_busy =>
            {
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => self.codex_editing = false,
                    Key::Named(NamedKey::Enter) => self.send_codex_reply(),
                    Key::Named(NamedKey::Backspace) => {
                        self.codex_input.pop();
                    }
                    Key::Character(text) if text.chars().all(|ch| !ch.is_control()) => {
                        let candidate = format!("{}{}", self.codex_input, text);
                        let mut font = self.font.clone();
                        font.set_size(12.0);
                        let fits = self
                            .codex_question
                            .as_ref()
                            .and_then(|q| codex_reply_layout(&self.font, q))
                            .and_then(|l| l.input)
                            .is_some_and(|input| {
                                wrap_reply_input(&font, &candidate, input.width() - 20.0, 3)
                                    .is_some()
                            });
                        if fits && candidate.chars().count() <= 1000 {
                            self.codex_input = candidate;
                        }
                    }
                    _ => {}
                }
                self.kick();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && self.timer_edit.is_some() =>
            {
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => {
                        self.timer_edit = None;
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.commit_timer_edit();
                    }
                    Key::Named(NamedKey::Backspace) => {
                        if let Some(value) = &mut self.timer_edit {
                            value.pop();
                        }
                    }
                    Key::Character(text) if text.chars().all(|ch| ch.is_ascii_digit()) => {
                        if let Some(value) = &mut self.timer_edit {
                            for ch in text.chars() {
                                if value.len() < 3 {
                                    value.push(ch);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.kick();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                if self.quick_view == Some(quick_access::Shortcut::Notifications)
                    && self.codex_reply_id.is_some()
                {
                    self.close_codex_reply();
                } else if self.updates.open {
                    self.updates.close();
                } else if self.settings
                    || self.windows_view
                    || self.devices_view
                    || self.quick_view.is_some()
                {
                    self.settings = false;
                    self.windows_view = false;
                    self.devices_view = false;
                    self.quick_view = None;
                    if self.shortcuts.inline(quick_access::Shortcut::Windows) {
                        self.refresh_windows();
                    }
                } else {
                    self.expanded = false;
                }
                self.finish_drag();
                self.kick();
            }
            WindowEvent::Focused(false) => {
                self.swipe_start = None;
                self.right_pressed_inside = false;
                self.timer_edit = None;
                self.codex_editing = false;
                self.buttons.release();
                self.finish_drag();
                self.kick();
            }
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        let interval = Duration::from_secs(1);
        if self.window.is_some()
            && (self.display_dirty || self.last_visibility_check.is_none_or(|last| now.duration_since(last) >= interval))
        {
            self.sync_display();
            // A covered window may not receive a redraw until its z-order is restored.
            keep_island_above_normal_windows(self.hwnd);
            self.last_visibility_check = Some(now);
        }
        self.poll_airplay(now);
        if self.updates.restart_if_ready(now) {
            el.exit();
            return;
        }
        if let Some(w) = &self.window {
            if let Some(retry) = self.renderer_retry {
                if now >= retry {
                    w.request_redraw();
                }
                el.set_control_flow(ControlFlow::WaitUntil(retry.max(now + self.frame)));
                return;
            }
            let order_deadline = self.last_visibility_check.unwrap_or(now) + interval;
            let mut schedule = self.frame_schedule(now, order_deadline);
            if !schedule.redraw && self.warm_gpu_panel_if_idle(now) {
                schedule = self.frame_schedule(Instant::now(), order_deadline);
            }
            if schedule.redraw {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            el.set_control_flow(ControlFlow::WaitUntil(schedule.wake_at));
        }
    }
}

struct FrameSchedule {
    redraw: bool,
    wake_at: Instant,
}

impl App {
    fn frame_delay(&self, now: Instant) -> Duration {
        if self.tucked && self.tuck.value == 1.0 && self.mirror_reveal.is_none() {
            return Duration::from_secs(1);
        }
        let playing = !self.reduce && self.playback.track.as_ref().is_some_and(|track| track.playing);
        let compact_playback = !self.expanded && playing;
        let download_animating = !self.expanded && !self.reduce && !self.file_hover
            && self.compact_feedback.as_ref().is_some_and(|feedback| {
                matches!(feedback.kind, CompactFeedbackKind::Downloading(_))
            });
        let music_animating = playing && self.music_mode.is_some()
            && !self.shortcuts.hidden(quick_access::Shortcut::Music)
            && ((!self.expanded && self.file_hover_visibility.value < 0.999
                    && self.music_mode_visibility.value > 0.001)
                || (self.expanded && !self.settings
                    && self.quick_view.is_none()
                    && !self.devices_view && !self.windows_view
                    && self.backdrop_visibility.value > 0.001));
        let music_detail = compact_playback
            && (self.visualizer_style.uses_motion() || self.visualizer_style == visualizer::Style::Lyrics);

        if self.moving || self.hover_dirty {
            self.frame
        } else if music_animating || music_detail {
            self.frame.max(Duration::from_micros(16_667))
        } else if compact_playback || download_animating {
            Duration::from_millis(33)
        } else if self.notification.is_some() || self.timers.any_running() || self.focus.visible(now) {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(1)
        }
    }

    fn frame_schedule(&self, now: Instant, order_deadline: Instant) -> FrameSchedule {
        let delay = self.frame_delay(now);
        let feedback = self.compact_feedback.as_ref().filter(|_| !self.tucked)
            .map(|feedback| feedback.next_frame_at(self.last, self.reduce));
        let deadline = [
            self.playback.cover_wait_until,
            self.lyrics_track_hold_until,
            self.lyrics_retry.iter().flatten().map(|(retry, _)| *retry).min(),
            self.next_lyric_at,
            feedback,
        ].into_iter().flatten().fold(self.last + delay, Instant::min);
        let redraw = now >= deadline;
        // A deferred paint must not leave the event loop waiting on a past deadline.
        let frame_wake = if redraw { now + delay } else { deadline };
        let wake_at = [
            self.updates.deadline().filter(|due| *due > now),
            self.airplay_check_at,
            self.panel_warm_deadline().filter(|due| !redraw || *due > now),
        ].into_iter().flatten().fold(frame_wake.min(order_deadline), Instant::min);
        FrameSchedule { redraw, wake_at }
    }
}

impl CompactFeedback {
    fn next_frame_at(&self, last: Instant, reduce: bool) -> Instant {
        let fade = self.expires - FEEDBACK_OUT;
        let wake = if !reduce && last < fade { fade } else { self.expires };
        if matches!(self.kind, CompactFeedbackKind::Downloading(_)) && self.show_details.is_none() {
            let dock_start = self.started + DOWNLOAD_START_HOLD;
            if last < dock_start {
                return wake.min(dock_start);
            }
        }
        wake
    }
}
