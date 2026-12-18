use super::*;

fn transition_delta(elapsed: Duration, frame: Duration, moving: bool) -> f32 {
    let active = if moving { elapsed } else { elapsed.min(frame) };
    active.as_secs_f32().min(0.05)
}

#[test]
fn idle_time_does_not_skip_transition_start() {
    for hz in [60, 120, 144, 240] {
        let frame = Duration::from_secs_f64(1.0 / hz as f64);
        assert_eq!(transition_delta(Duration::from_secs(1), frame, false), frame.as_secs_f32());
        assert_eq!(transition_delta(frame / 2, frame, false), (frame / 2).as_secs_f32());
        assert_eq!(transition_delta(frame * 2, frame, true), (frame * 2).as_secs_f32());
        assert_eq!(transition_delta(Duration::from_secs(1), frame, true), 0.05);
    }
}

#[test]
fn transition_reversal_matches_across_refresh_rates() {
    let mut reference = Motion::default();
    reference.step(1.0, 0.125, 22.0, false);
    reference.step(0.0, 0.125, 22.0, false);
    for hz in [60, 120, 144, 240] {
        let mut motion = Motion::default();
        for target in [1.0, 0.0] {
            for _ in 0..hz / 8 {
                motion.step(target, 1.0 / hz as f32, 22.0, false);
            }
            if hz % 8 != 0 {
                motion.step(target, 0.125 - (hz / 8) as f32 / hz as f32, 22.0, false);
            }
        }
        assert!((motion.value - reference.value).abs() < 0.00001);
        assert!((motion.velocity - reference.velocity).abs() < 0.0001);
        motion.step(1.0, 0.0, 22.0, true);
        assert_eq!((motion.value, motion.velocity), (1.0, 0.0));
    }
}

impl App {
    pub(super) fn render(&mut self) {
        if self.display_dirty {
            self.sync_display();
        }
        let now = Instant::now();
        if self.gpu.is_none() && (self.renderer_retry.is_some_and(|retry| now < retry)
            || !self.create_renderer())
        {
            return;
        }
        let elapsed = now - self.last;
        self.hover_dirty = false;
        let dt = transition_delta(elapsed, self.frame, self.moving);
        self.last = now;
        let (show_download_banners, mut check_window_order) = self.poll_frame_services(now);
        let performance_shortcut = quick_access::Shortcut::Performance;
        if self.shortcuts.hidden(performance_shortcut) {
            self.performance.enabled = false;
        }
        let performance_active = self.performance.enabled && !self.tucked;
        self.performance.update(&self.search_proxy, performance_active);
        let performance_target = f32::from(performance_active);
        self.performance.reveal.step(performance_target, dt, 15.0, self.reduce || self.tucked);
        let lyric_discontinuity = self.poll_media(now);
        self.poll_search_results(now);
        let (notice_target, slide_target, notification_transition_moving) = self.poll_notifications(now, dt);
        let lyric_visualizer = self.visualizer_style == visualizer::Style::Lyrics;
        let lyrics_allowed = (self.lyrics_enabled || lyric_visualizer)
            && !self.shortcuts.hidden(quick_access::Shortcut::Lyrics);
        let query_track = self.playback.track.as_ref().filter(|_| lyrics_allowed);
        let same_query = match (query_track, self.lyrics_requested.as_ref()) {
            (Some(track), Some(previous)) => {
                let ready = self.lyrics_data.as_ref().is_some_and(|result| !result.lines.is_empty() || result.instrumental);
                let duration = media_lyrics_duration(track);
                let album = track.album.trim();
                let close = previous.duration.abs_diff(duration) <= 2;
                let incomplete = previous.duration == 0 || duration == 0;
                media_lyrics_source(&track.source) && previous.title == track.title.trim()
                    && previous.artist == track.artist.trim()
                    && (previous.album == album || previous.album.is_empty() && ready || album.is_empty())
                    && (close || incomplete && (ready || duration == 0))
            }
            (None, None) => true,
            _ => false,
        };
        if !same_query {
            let query = query_track.and_then(media_lyrics_query);
            if query != self.lyrics_requested {
                self.lyrics_requested = query.clone();
                self.lyrics_data = None;
                self.lyrics_amll_requested = None;
                self.lyrics_retry = [None, None];
                self.lyrics_attempts = [0; 2];
                if let Some(query) = query {
                    let _ = self.lyrics_tx.send(lyrics::Request { query, source: lyrics::Source::Lrclib });
                }
            }
        }
        let amll_id = query_track.filter(|_| self.lyrics_data.as_ref()
            .is_none_or(|data| data.needs_fallback()))
            .and_then(|track| spotify_lyrics_id(track, &self.playback.spotify_state));
        while let Ok(result) = self.lyrics_rx.try_recv() {
            if self.lyrics_requested.as_ref() != Some(&result.request.query) {
                continue;
            }
            let source = match &result.request.source {
                lyrics::Source::Lrclib => 0,
                lyrics::Source::Amll(id) if self.lyrics_amll_requested.as_ref() == Some(id)
                    && amll_id.is_none_or(|current| current == id) => 1,
                _ => continue,
            };
            let ready = !result.lines.is_empty() || result.instrumental;
            if self.lyrics_data.as_ref().is_some_and(|data| !data.lines.is_empty() || data.instrumental) {
                continue;
            }
            if ready {
                self.lyrics_retry = [None, None];
            } else if let Some(delay) = result.retry_after {
                if self.lyrics_attempts[source] < 2 {
                    if let Some(due) = now.checked_add(delay.max(Duration::from_secs(2))) {
                        self.lyrics_retry[source] = Some((due, result.request.clone()));
                    }
                }
            }
            if ready || (source == 0 && self.lyrics_data.as_ref().is_none_or(|data| data.lines.is_empty())) {
                self.lyrics_data = Some(result);
            }
        }
        if let Some(data) = self.lyrics_data.as_ref().filter(|data| data.needs_fallback()) {
            if let Some(id) = amll_id.filter(|id| self.lyrics_amll_requested.as_deref() != Some(id)) {
                self.lyrics_amll_requested = Some(id.to_owned());
                self.lyrics_retry[1] = None;
                self.lyrics_attempts[1] = 0;
                let _ = self.lyrics_tx.send(lyrics::Request {
                    query: data.request.query.clone(),
                    source: lyrics::Source::Amll(id.to_owned()),
                });
            }
        }
        for (source, slot) in self.lyrics_retry.iter_mut().enumerate() {
            if let Some((_, request)) = slot.take_if(|(due, _)| now >= *due) {
                self.lyrics_attempts[source] += 1;
                let _ = self.lyrics_tx.send(request);
            }
        }
        let playing = self.playback.track.as_ref().is_some_and(|track| track.playing);
        let music_mode_available = self.music_mode.is_some() && playing
            && !self.shortcuts.hidden(quick_access::Shortcut::Music);
        let timer_header = (!self.expanded && !self.shortcuts.hidden(quick_access::Shortcut::Timer))
            .then(|| self.timers.compact_display(now)).flatten();
        let music_mode_target = music_mode_available && !self.expanded && timer_header.is_none();
        self.next_lyric_at = None;
        let current_lyric = if !self.tucked && !self.expanded
            && lyrics_allowed
            && !self.shortcuts.hidden(quick_access::Shortcut::Lyrics)
            && !self.shortcuts.hidden(quick_access::Shortcut::Music)
            && (self.notification.is_none() || music_mode_target)
        {
            self.playback.track
                .as_ref()
                .filter(|track| track.playing)
                .and_then(|track| {
                    self.lyrics_data.as_ref().and_then(|data| {
                        let position = track.position_at(self.playback.track_observed_at, now).saturating_sub(track.start) as u64 / 10_000;
                        let duration = track.end.saturating_sub(track.start).max(0) as u64 / 10_000;
                        self.next_lyric_at = lyrics::next_timestamp(&data.lines, position)
                            .and_then(|timestamp| now.checked_add(Duration::from_millis(timestamp.saturating_sub(position))))
                            .filter(|&deadline| deadline <= self.playback.track_observed_at + media::POSITION_HORIZON);
                        lyrics::current_cue(&data.lines, position, duration)
                    })
                })
        } else {
            None
        };
        if let Some((text, _)) = current_lyric {
            if text != self.lyrics_transition.current
                && (self.lyrics_transition.progress >= 0.5 || self.lyrics_transition.previous.is_empty())
            {
                self.lyric_masks.swap(0, 1);
                self.lyric_subtitles.swap(0, 1);
            }
            self.lyrics_transition.set(text, self.reduce || lyric_discontinuity);
        }
        if !lyric_visualizer || (!lyrics_allowed && self.lyric_line_visibility.value == 0.0) {
            self.lyric_masks = Default::default();
        }
        let lyric_cue = current_lyric.map(|(_, cue)| cue);
        let lyric_transition_moving = self.lyrics_transition.step(dt, self.reduce);
        // Keep the header settled while new metadata and artwork arrive.
        let hold_lyrics_layout = !self.tucked && !self.reduce && self.notification.is_none()
            && self.lyrics_track_hold_until.is_some_and(|deadline| now < deadline);
        let lyrics_target = if lyrics_layout_visible(
            self.expanded,
            lyrics_allowed,
            self.playback.track.as_ref().is_some_and(|track| track.playing),
            lyric_cue.is_some() || hold_lyrics_layout,
        ) {
            1.0
        } else {
            0.0
        };
        let line_target = if lyric_cue.is_some() { 1.0 } else { 0.0 };
        if !hold_lyrics_layout || lyric_cue.is_some() || lyrics_target == 0.0 {
            self.lyrics_track_hold_until = None;
        }
        self.lyrics_visibility.step(lyrics_target, dt, 20.0, self.reduce);
        self.lyric_line_visibility
            .step(line_target, dt, 25.0, self.reduce);
        if self.drag.is_none() && self.status.applied_write >= self.write_id {
            self.preview = None;
        }
        let panel = self.panel();
        let watch_mixer = self.expanded && !self.settings && !self.windows_view && !self.devices_view
            && (self.quick_view == Some(quick_access::Shortcut::Mixer)
                || (self.quick_view.is_none() && panel.mixer_visible));
        if watch_mixer != self.watching_mixer
            && self.commands.send(system_status::Command::WatchMixer(watch_mixer)).is_ok()
        {
            self.watching_mixer = watch_mixer;
        }
        let pages = match self.quick_view {
            Some(quick_access::Shortcut::Performance) => self.performance.pages(),
            Some(quick_access::Shortcut::Notifications) => {
                self.notification_items.len().div_ceil(NOTIFICATION_PAGE_SIZE).max(1)
            }
            _ => panel.pages(),
        };
        self.page = self.page.min(pages - 1);
        self.output_page = self
            .output_page
            .min(device_pages(self.status.outputs.as_ref().map_or(0, Vec::len)) - 1);
        self.input_page = self
            .input_page
            .min(device_pages(self.status.inputs.as_ref().map_or(0, Vec::len)) - 1);
        let target = if self.expanded { 1.0 } else { 0.0 };
        let hover_target = if self.hovered && !self.expanded {
            1.0
        } else {
            0.0
        };
        self.music_mode_visibility.step(u8::from(music_mode_target) as f32, dt, 21.0, self.reduce);
        let music_mix = self.music_mode_visibility.value.clamp(0.0, 1.0);
        let light_show_target = if !self.tucked && !self.reduce && music_mode_target
            && self.music_mode == Some(MusicStyle::Spectrum) && !self.file_hover
            && self.notification.is_none() && self.compact_feedback.is_none()
        { 1.0 } else { 0.0 };
        self.light_show_visibility.step(light_show_target, dt, 15.0, self.reduce);
        let style_target = self.music_mode.map_or(0.0, MusicStyle::intensity);
        self.music_style_motion.step(style_target, dt, 18.0, self.reduce);
        let music_intensity = self.music_style_motion.value.clamp(0.0, 1.0);
        let music_height = MUSIC_MODE_EXTRA_HEIGHT + MUSIC_STYLE_EXTRA_HEIGHT * music_intensity;
        let music_width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * music_intensity;
        let circular_target = f32::from(!self.expanded && playing && !self.file_hover
            && (music_mode_target || self.notification.is_none())
            && self.visualizer_style.uses_motion() && !self.shortcuts.hidden(quick_access::Shortcut::Music));
        self.circular_visualizer_size.step(circular_target, dt, 19.0, self.reduce);
        let circular_size = self.circular_visualizer_size.value.clamp(0.0, 1.0);
        let focus_visible = self.focus.visible(now) && self.notifications_enabled
            && !self.shortcuts.hidden(quick_access::Shortcut::Notifications);
        if self.quick_view != Some(quick_access::Shortcut::Notifications) || self.codex_reply_id.is_some() {
            self.focus_options_open = false;
        }
        let focus_target = f32::from(u8::from(!self.expanded && focus_visible));
        self.focus_motion.step(focus_target, dt, 20.0, self.reduce);

        let (shortcut_layout, extra_rows_height) = if self.expanded || self.opening.value > 0.0 {
            self.shortcut_layout()
        } else {
            (Vec::new(), 0.0)
        };
        let height_target = if self.expanded {
            if self.updates.open {
                self.updates.panel_height(&self.font)
            } else if self.devices_view {
                devices_height(
                    self.status.outputs.as_ref().map_or(0, Vec::len),
                    self.status.inputs.as_ref().map_or(0, Vec::len),
                    self.status.device_error.is_some(),
                )
            } else if self.windows_view {
                window_view_height(self.windows.len())
            } else if self.settings && self.music_styles_open {
                music_style_menu_height()
            } else if self.settings {
                settings_height(self.settings_placement_open, extra_rows_height)
            } else if self.quick_view == Some(quick_access::Shortcut::Notifications) {
                if self.codex_reply_id.is_some() {
                    self.codex_question
                        .as_ref()
                        .and_then(|q| codex_reply_layout(&self.font, q))
                        .map_or(PANEL_TOP + 92.0, |layout| layout.height)
                } else {
                    notification_panel_height(self.notification_items.len())
                }
            } else if self.quick_view == Some(quick_access::Shortcut::Clipboard) {
                shelf_height(self.clipboard_history.lock().map(|h| h.entries.len()).unwrap_or(0))
            } else if self.quick_view == Some(quick_access::Shortcut::Files) {
                shelf_height(if self.downloads_view {
                    self.recent_downloads.len()
                } else {
                    self.dropped_files.len()
                })
            } else if let Some(view) = self.quick_view {
                if view == quick_access::Shortcut::Discord {
                    if let Some(call) = self.discord_local_call() {
                        discord_height(call.members.as_ref().map_or(0, Vec::len))
                    } else {
                        discord_height(self.discord_snapshot.as_ref().map_or(1, |snapshot| snapshot.members.len().max(1)))
                    }
                } else {
                    let rows = if view == quick_access::Shortcut::Assistants {
                        self.shortcuts.assistants().count()
                    } else {
                        self.status.sessions.len()
                    };
                    quick_height(view, rows)
                }
            } else {
                let tools = secondary_shortcuts(self.shortcuts, self.notifications_enabled);
                more_tools_height(panel.height(), tools.len(), self.more_tools_open)
            }
        } else {
            46.0 + 48.0 * self.lyrics_visibility.value.clamp(0.0, 1.0)
                + music_height * music_mix + circular_size * (1.0 - music_mix) * CIRCULAR_VISUALIZER_HEIGHT
        };
        let speed = if self.expanded { 22.0 } else { 29.0 };
        self.opening.step(target, dt, speed, self.reduce);
        // Keep the current view until its closing transition has finished.
        if !self.expanded && self.opening.value == 0.0 {
            self.close_codex_reply();
            self.settings = false;
            self.windows_view = false;
            self.devices_view = false;
            self.quick_view = None;
        }
        self.height
            .step(height_target / HT as f32, dt, speed, self.reduce);
        self.highlight.step(hover_target, dt, 42.0, self.reduce);
        let (file_hover_target, file_target) = file_animation_targets(
            self.expanded, self.shortcuts.hidden(quick_access::Shortcut::Files),
            self.file_hover, !self.dropped_files.is_empty(),
            self.notification.is_some() && !music_mode_target);
        self.file_hover_visibility.step(file_hover_target, dt, 22.0, self.reduce);
        self.file_visibility.step(file_target, dt, 16.0, self.reduce);
        let icon_target = if self.file_icon.is_some() { 1.0 } else { 0.0 };
        self.file_icon_visibility.step(icon_target, dt, 18.0, self.reduce);
        let compact_target = if self.quick_view == Some(quick_access::Shortcut::Timer) {
            1.0
        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_some()
        {
            40.0 / 112.0
        } else {
            0.0
        };
        self.compact_width
            .step(compact_target, dt, speed, self.reduce);
        let media_target = if playing && !self.expanded && !self.shortcuts.hidden(quick_access::Shortcut::Music) { 1.0 } else { 0.0 };
        self.media_visibility
            .step(media_target, dt, 19.0, self.reduce);
        let backdrop_target = if playing
            && self.expanded
            && !self.settings
            && !self.windows_view
            && !self.devices_view
            && self.quick_view.is_none()
        {
            1.0
        } else {
            0.0
        };
        self.backdrop_visibility
            .step(backdrop_target, dt, 19.0, self.reduce);
        let cover_progress = self.playback.advance_cover(now, self.reduce);
        let transition = cover_strip::travel_fraction(cover_progress);
        let palette = self.playback.previous_palette.blend(self.playback.cover_palette, transition);
        let wave_color = palette.primary();
        self.moving = self.performance.reveal.value != performance_target || self.playback.cover_slide.is_some()
            || self.media_visibility.value != media_target
            || self.music_mode_visibility.value != u8::from(music_mode_target) as f32
            || self.music_style_motion.value != style_target
            || self.circular_visualizer_size.value != circular_target
            || self.light_show_visibility.value != light_show_target
            || self.backdrop_visibility.value != backdrop_target
            || self.focus_motion.value != focus_target
            || self.opening.value != target
            || self.height.value != height_target / HT as f32
            || self.compact_width.value != compact_target
            || self.highlight.value != hover_target
            || self.file_visibility.value != file_target
            || self.file_icon_visibility.value != icon_target
            || self.file_hover_visibility.value != file_hover_target
            || (self.file_hover && !self.reduce)
            || notification_transition_moving
            || self.notification_retiring
            || (self.notification.is_some()
                && !self.notification_retiring
                && self.notification_slide.value != slide_target)
            || self.notification_visibility.value != notice_target
            || self.lyrics_visibility.value != lyrics_target
            || self.lyric_line_visibility.value != line_target
            || lyric_transition_moving;
        if self.compact_feedback.is_none() && !self.expanded && self.opening.value == 0.0
            && !self.tucked && self.tuck.value == 0.0
            && self.notification.is_none() && !self.file_hover && !self.focus.active()
        {
            let next = self.pending_phone_file.take()
                .map(|path| (CompactFeedbackKind::PhoneFile(path), Duration::from_secs(4)))
                .or_else(|| self.pending_downloads.pop_front()
                    .map(|path| (CompactFeedbackKind::Download(path), Duration::from_secs(4))))
                .or_else(|| {
                    if !show_download_banners {
                        return None;
                    }
                    self.active_downloads.first().cloned()
                        .map(|transfer| (CompactFeedbackKind::Downloading(transfer), Duration::from_secs(3)))
                });
            if let Some((kind, duration)) = next {
                check_window_order = true;
                let mut feedback = CompactFeedback::new(kind, now, duration);
                if let CompactFeedbackKind::Downloading(transfer) = &feedback.kind {
                    if let Some((_, started)) = self.download_presented.as_ref()
                        .filter(|(path, _)| path == &transfer.path)
                    {
                        feedback.started = *started;
                        feedback.dock.value = feedback.download_dock_target(now);
                    } else {
                        self.download_presented = Some((transfer.path.clone(), now));
                    }
                }
                self.compact_feedback = Some(feedback);
            }
        }
        self.moving |= self.compact_feedback.as_mut().is_some_and(|feedback| feedback.step(now, dt, self.reduce));
        let progress = self.opening.value.clamp(0.0, 1.0);
        let hover = self.highlight.value.clamp(0.0, 1.0);
        let update_gate = (1.0 - progress).powi(2) * (1.0 - self.file_hover_visibility.value.clamp(0.0, 1.0));
        let can_announce_update = !self.tucked && !self.expanded && progress < 0.02 && self.notification.is_none()
            && self.compact_feedback.is_none() && !self.file_hover && !self.focus.active();
        let update_compact = self.updates.compact(now, update_gate, can_announce_update, self.reduce);
        self.moving |= update_compact.moving | self.updates.step(now, dt, self.reduce);
        if let Some(window) = self.mirror_observer.as_ref().and_then(airplay_window::Observer::take_window) {
            self.mirror_reveal = Some(airplay_window::Reveal::new(window, now));
        }
        let hidden = self.tucked && self.tuck.value == 1.0;
        let compact_visible = !hidden && !self.expanded && self.file_hover_visibility.value < 0.999;
        let gradient_active = (music_mode_target && compact_visible)
            || (music_mode_available && backdrop_target > 0.0);
        let meter_active = !self.tucked && playing && !self.reduce && (compact_visible || gradient_active);
        let eclipse_active = meter_active && compact_visible && self.visualizer_style == visualizer::Style::Eclipse;
        if let Some(meter) = &self.meter {
            meter.set_eclipse_enabled(eclipse_active);
            meter.set_enabled(meter_active);
        }
        // Continue processing timers, media, notifications and updates above. The
        // compositor retains the grip until a resize, renderer reset or reveal.
        if hidden && self.grip_presented && self.window_region.is_some()
            && self.mirror_reveal.is_none() && self.light_show.is_none()
        {
            self.moving = false;
            return;
        }
        self.grip_presented = false;
        let spectrum = if meter_active {
            self.meter.as_ref().map_or([0.0; 9], |meter| meter.levels())
        } else {
            [0.0; 9]
        };
        // Audio continues at its own cadence even when UI transitions are idle.
        let ui_dt = dt;
        let dt = elapsed.as_secs_f32().min(0.05);
        let (audio_pulse, audio_onset) = if meter_active {
            let percussion = self.meter.as_ref().map_or([0.0; 3], audio_meter::Meter::beat_levels);
            self.bass_pulse.step(percussion, dt)
        } else {
            self.bass_pulse = audio_meter::BassPulse::default();
            (0.0, None)
        };
        let pulse = if gradient_active && !self.reduce {
            self.gradient_motion.step(dt, audio_onset, music_intensity, spectrum);
            if let Some(strength) = audio_onset.filter(|_| light_show_target > 0.0) {
                self.gradient_motion.start_beat_beam(strength);
            }
            audio_pulse
        } else {
            self.gradient_motion.settle(dt);
            0.0
        };
        let visual_bands = if meter_active {
            self.meter.as_ref().map_or([0.0; audio_meter::VISUAL_BANDS], audio_meter::Meter::visual_levels)
        } else {
            [0.0; audio_meter::VISUAL_BANDS]
        };
        for (current, target) in self.visual_levels.iter_mut().zip(visual_bands) {
            let speed = if target > *current { 30.0 } else { 9.0 };
            *current += (target - *current) * (1.0 - (-speed * dt).exp());
        }
        if !self.reduce && compact_visible && self.visualizer_style.uses_motion() {
            let eclipse_level = if eclipse_active {
                self.meter.as_ref().map_or(0.0, audio_meter::Meter::eclipse_level)
            } else {
                0.0
            };
            self.visualizer_motion.step(dt, visual_bands, eclipse_level);
        }
        if meter_active && compact_visible && lyric_visualizer && !self.lyrics_transition.current.is_empty() {
            self.lyric_motion.step(dt, audio_onset, &visual_bands);
        } else {
            self.lyric_motion = Default::default();
        }
        let dt = ui_dt;
        self.buttons.begin_frame(dt, self.reduce);
        self.hover_regions.begin_frame(self.cursor);
        #[cfg(test)]
        let draw_started = Instant::now();
        let mut gpu = self.gpu.take().expect("GPU renderer");
        let main_panel_drawn = progress >= 0.99 && !self.settings && !self.windows_view
            && !self.devices_view && !self.updates.open && self.quick_view.is_none();
        let canvas = gpu.canvas();
        let scale = self.display.scale;
        let (notice_width, notice_opacity) =
            notification_visuals(self.notification_slide.value, self.notification.is_some());
        let ordinary_width = 240.0 + 100.0 * self.lyrics_visibility.value.max(notice_width).clamp(0.0, 1.0);
        let compact_width = ordinary_width + (music_width - ordinary_width) * music_mix
            + circular_size * (1.0 - music_mix) * CIRCULAR_VISUALIZER_WIDTH;
        let compact_base_width = 240.0
            + (160.0 - 112.0 * self.compact_width.value.clamp(0.0, 1.0)) * progress
            + (compact_width - 240.0 + 8.0 * hover) * (1.0 - progress);
        let drag_hint = self.file_hover_visibility.value.clamp(0.0, 1.0);
        let hover_expand = drag_hint * (1.0 - progress);
        let music_strength = music_mix * (1.0 - progress) * (1.0 - hover_expand);
        let detail = music_intensity * music_strength;
        let circular_visible = circular_size * (1.0 - progress) * (1.0 - hover_expand);
        let circular_header = circular_visible * (1.0 - music_strength) * CIRCULAR_VISUALIZER_HEIGHT;
        let music_center_offset = 6.0 * detail + circular_header / 2.0;
        let normal_height = (self.height.value * HT as f32).clamp(46.0, HT as f32);
        let feedback_phase = self.compact_feedback.as_ref()
            .map_or(0.0, |feedback| feedback.phase_visible(now, self.reduce));
        let suppressed_download = self.focus.active() && self.compact_feedback.as_ref()
            .is_some_and(|feedback| !matches!(feedback.kind, CompactFeedbackKind::Volume(_)));
        let feedback_gate = if suppressed_download { 0.0 } else {
            (1.0 - progress).powi(2) * (1.0 - hover_expand)
        };
        let dock = self.compact_feedback.as_ref().map_or(0.0, CompactFeedback::download_dock);
        let feedback_visibility = feedback_ease(feedback_phase) * feedback_gate;
        let feedback_extent = feedback_visibility * (1.0 - dock);
        let footer_fold = dock + (music_download_lift(dock) - dock) * music_strength;
        let feedback_height = feedback_visibility * (1.0 - footer_fold);
        let feedback_alpha = feedback_ease((feedback_phase - 0.18) / 0.82) * feedback_gate * (1.0 - footer_fold);
        let side_reveal = dock + (smooth_unit(dock / 0.50) - dock) * music_strength;
        let download_side = DOWNLOAD_SIDE_WIDTH * side_reveal * feedback_visibility;
        let feedback_width = self.compact_feedback.as_ref().map_or(compact_base_width, CompactFeedback::width);
        let (base_width, height) = file_hover_geometry(
            compact_base_width + (feedback_width - compact_base_width).max(0.0) * feedback_extent,
            (normal_height + FEEDBACK_ROW * feedback_height).min(HT as f32),
            hover_expand,
        );
        let file_visibility = self.file_visibility.value.clamp(0.0, 1.0)
            * (1.0 - progress) * (1.0 - hover_expand);
        let file_reveal = file_island_reveal(
            file_visibility,
            self.lyrics_visibility.value * (1.0 - progress) * (1.0 - music_strength),
        );
        let media_visibility = self.media_visibility.value.clamp(0.0, 1.0) * (1.0 - progress) * (1.0 - hover_expand);
        let focus_opacity = self.focus_motion.value.clamp(0.0, 1.0) * (1.0 - progress) * (1.0 - hover_expand);
        let focus_edge = music_strength.max(notice_opacity);
        let focus_side = FOCUS_SIDE_WIDTH * focus_opacity * focus_edge;
        let right_file = if self.file_side > 0 { file_visibility } else { 0.0 };
        let has_timer = timer_header.is_some();
        let title = timer_header.as_deref().unwrap_or(&self.clock.text);
        let tw = if has_timer { self.font.measure_str(title, None).0 } else { self.clock.width };
        let focus_inline_media = focus_opacity * media_visibility * (1.0 - focus_edge);
        let inline_clearance = 16.0 * (1.0 - self.lyrics_visibility.value.clamp(0.0, 1.0))
            * (right_file + f32::from(u8::from(title.ends_with('%')))) * focus_inline_media;
        let base_width = base_width + inline_clearance;
        let update_side = update_compact.side_width();
        let discord_target = if self.discord_call.is_some() && !self.shortcuts.hidden(quick_access::Shortcut::Discord)
            && !self.file_hover && notice_opacity < 0.1 { 1.0 } else { 0.0 };
        self.discord_badge.step(discord_target, dt, 22.0, self.reduce);
        self.moving |= self.discord_badge.value != discord_target;
        let discord_reveal = self.discord_badge.value.clamp(0.0, 1.0) * (1.0 - progress);
        let discord_width = DISCORD_SIDE_WIDTH * discord_reveal;
        let left_file = self.file_side < 0 && file_reveal >= 0.001;
        let inline_discord = !left_file;
        let compact_lyrics = self.lyrics_visibility.value.clamp(0.0, 1.0) * (1.0 - progress);
        let discord_side = if inline_discord && music_strength < 1.0 && discord_width > 8.0 {
            let (_, content_left, _, _) = island_geometry(
                base_width, file_reveal, self.file_side, download_side + focus_side, update_side,
            );
            let clock_left = (W as f32 - tw) / 2.0;
            let anchor = if media_visibility > 0.001 && (self.playback.cover.is_some() || self.playback.previous_cover.is_some()) {
                let media = compact_media_layout(compact_lyrics, compact_base_width, tw);
                let cover_size = 34.0 + media.cover_extra;
                (media.cover_center_x - cover_size / 2.0).min(clock_left - COMPACT_MEDIA_GAP - cover_size)
            } else {
                clock_left
            };
            let ordinary = discord_extra_width(discord_width, content_left, anchor);
            ordinary + (discord_width - ordinary) * music_strength
        } else {
            discord_width
        };
        let left_side = update_side + discord_side;
        let (base_width, content_left, file_width, content_width) = island_geometry(
            base_width, file_reveal, self.file_side, download_side + focus_side, left_side,
        );
        let left = content_left - left_side;
        let width = content_width + left_side;
        let footer_height = update_compact.footer_height();
        let update_footer = Rect::from_xywh(content_left + 12.0, height + 4.0, content_width - 24.0, update_compact.card_height());
        let height = (height + footer_height).min(HT as f32);
        let mut file_chip = compact_file_chip(content_left, file_width, self.file_side, music_strength);
        file_chip.offset((0.0, music_center_offset));
        self.file_chip_hit = (!self.expanded && !self.file_hover && file_target > 0.0
            && file_visibility > 0.8).then_some(file_chip);
        let main_left = content_left + if self.file_side < 0 { file_width - base_width } else { 0.0 };
        let music_shift = (main_left + base_width / 2.0 - W as f32 / 2.0) * music_strength;
        let rect = Rect::from_xywh(left, 0.0, width, height);
        let radius = (23.0 + 7.0 * progress + 4.0 * music_mix * (1.0 - progress)
            + 2.0 * detail + 6.0 * compact_lyrics)
            .min(width / 2.0).min(height / 2.0);
        let tuck_target = f32::from(self.tucked);
        let previous_position = self.display.tucked_position(self.tuck.value);
        self.tuck.step(tuck_target, dt, 24.0, self.reduce);
        self.moving |= self.tuck.value != tuck_target;
        let tuck = self.tuck.value.clamp(0.0, 1.0);
        let position = self.display.tucked_position(tuck);
        if position != previous_position {
            if let Some(window) = &self.window { window.set_outer_position(position); }
        }
        let lift = ((height + 2.0) * tuck * scale).round() / scale;
        if self.light_show.is_some() || self.light_show_visibility.value > 0.015 {
            let beam_opacity = self.light_show_visibility.value.clamp(0.0, 1.0)
                * (1.0 - progress) * (1.0 - hover_expand) * music_mix
                * self.gradient_motion.spotlight_visibility(pulse) * (1.0 - tuck);
            music_light_show::LightShow::render(
                &mut self.light_show, windows::Win32::Foundation::HWND(self.hwnd),
                self.display, rect, radius, palette, &self.gradient_motion, pulse, beam_opacity, now,
            );
        }
        let (mirror_moving, mirror_neck) = self.mirror_reveal.as_mut()
            .and_then(|reveal| reveal.frame(now, windows::Win32::Foundation::HWND(self.hwnd), self.display, rect, self.reduce || tuck > 0.0))
            .unwrap_or((false, None));
        self.moving |= mirror_moving;
        if !mirror_moving {
            self.mirror_reveal = None;
        }
        let grip = Rect::from_xywh(W as f32 * 0.5 - 38.0, 0.0, 76.0, 6.0);
        let contour = if tuck == 1.0 {
            IslandShape::scaled(grip.left, grip.width(), grip.height(), 3.0, scale)
        } else if tuck > 0.0 {
            IslandShape::scaled(left, width, (height - lift).max(grip.height()), 0.0, scale)
        } else {
            IslandShape::scaled(left, width, height, radius, scale)
        };
        HIT_SHAPE.with(|shape| shape.set(contour));
        let performance_drops = self.performance.drops(rect, scale);
        let drop_regions = performance_drops.as_ref().map(|drops| drops.regions(scale));
        let drop_neck = performance_drops.as_ref().is_some_and(performance::Drops::has_neck);
        let mask_lyrics = compact_lyrics > 0.001 && mirror_neck.is_none();
        let dimensions = contour.window_region(mask_lyrics);
        canvas.save();
        // A layered DIB persists between frames. Limit writes to the visible
        // region and its AA padding, clearing both old and new extents on resize.
        if self.renderer == RendererMode::Light && mirror_neck.is_none() {
            if let Some(old) = self.window_region {
                let mut left = old.left.min(dimensions.left);
                let mut right = old.right.max(dimensions.right);
                let mut bottom = old.bottom.max(dimensions.bottom);
                for drop in self.performance.regions.into_iter().flatten().chain(drop_regions.into_iter().flatten()) {
                    left = left.min(drop.left);
                    right = right.max(drop.right);
                    bottom = bottom.max(drop.bottom);
                }
                canvas.clip_rect(Rect::from_ltrb(
                    left as f32, 0.0, right as f32, bottom as f32,
                ), skia_safe::ClipOp::Intersect, false);
            }
        }
        canvas.clear(Color::TRANSPARENT);
        canvas.scale((scale, scale));
        canvas.translate((0.0, -lift));
        if self.window_region != Some(dimensions) || mirror_neck.is_some()
            || drop_neck || self.performance.regions != drop_regions
        {
            let region = make_island_region(dimensions);
            if !region.is_null() {
                let extended = mirror_neck.is_some_and(|neck| {
                    neck.extend_region(windows::Win32::Graphics::Gdi::HRGN(region), scale)
                });
                if let Some(drops) = &performance_drops {
                    drops.extend_region(region, scale);
                }
                if unsafe { SetWindowRgn(self.hwnd, region, 1) } != 0 {
                    self.window_region = (!extended && !drop_neck).then_some(dimensions);
                    self.performance.regions = drop_regions;
                } else {
                    unsafe {
                        DeleteObject(region);
                    }
                }
            }
        }
        let shape = RRect::new_rect_xy(rect, radius, radius);
        let v = (20.0 + 24.0 * hover + 70.0 * self.file_hover_visibility.value.clamp(0.0, 1.0)) as u8;
        if let Some(drops) = performance_drops.as_ref().filter(|_| !mask_lyrics) {
            drops.draw(canvas, &self.font);
        }
        draw_island_shell(canvas, shape, rect, radius, v, mask_lyrics);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        if let Some(neck) = mirror_neck {
            neck.draw(canvas);
        }
        paint.set_style(skia_safe::PaintStyle::Fill);
        paint.set_color(Color::WHITE);
        let visual = media_visibility > 0.001 && !self.reduce;
        let mut compact_layout = compact_media_layout(compact_lyrics, compact_base_width, tw);
        fit_compact_media(
            &mut compact_layout, tw, main_left + base_width - 8.0 * right_file, focus_inline_media,
        );
        let music_text_max = if self.visualizer_style.uses_motion() {
            MUSIC_CIRCULAR_TEXT_MAX_WIDTH
        } else {
            MUSIC_TEXT_MAX_WIDTH
        };
        let music_labels = self.playback.track.as_ref().filter(|_| music_strength > 0.001).and_then(|track| {
            if self.music_labels.as_ref().is_none_or(|labels| !labels.matches(track, music_text_max)) {
                self.music_labels = Some(MusicLabels::new(&self.font, track, music_text_max));
            }
            self.music_labels.as_ref()
        });
        let music_text_width = music_labels.map_or(music_text_max, |labels| labels.width);
        let mut compact_layout = music_mode_layout(compact_layout, music_strength, music_intensity, music_text_width);
        let header_extra = music_height * music_strength + circular_header;
        grow_circular_visualizer(&mut compact_layout, circular_visible, music_strength, 46.0 + header_extra);
        compact_layout.cover_center_x += music_shift;
        compact_layout.bar_start += music_shift;
        let update_badge = update_slot_badge(content_left - discord_side, update_side, compact_layout.center_y);
        if music_strength > 0.001 || circular_visible > 0.001 {
            let start = compact_layout.bar_start;
            let right = main_left + base_width - COMPACT_MEDIA_GAP -
                (FOCUS_HIT_WIDTH + FOCUS_GAP) * focus_inline_media;
            fit_spectrum(&mut compact_layout, start, right);
        }
        if right_file > 0.0 {
            let start = compact_layout.bar_start;
            let end = start + 8.0 * compact_layout.bar_gap + compact_layout.bar_width;
            let file_end = file_chip.left - COMPACT_MEDIA_GAP;
            let limit = end + (file_end - end).min(0.0) * right_file;
            fit_spectrum(&mut compact_layout, start, limit);
        }
        let focus_bounds = compact_focus_bounds(left + width, focus_edge, tw, &compact_layout, media_visibility);
        let feedback_bounds = compact_feedback_bounds(
            base_width,
            normal_height,
            feedback_phase,
            self.compact_feedback.as_ref().is_some_and(|feedback| now >= feedback.expires - FEEDBACK_OUT),
        );
        let download_badge = download_badge_bounds(
            feedback_bounds, left + width - focus_side, dock, music_strength, compact_layout.center_y,
        );
        self.download_banner_hit = self.compact_feedback.as_ref().and_then(|feedback| {
            if self.expanded || self.file_hover {
                return None;
            }
            match feedback.kind {
                CompactFeedbackKind::Downloading(_) if dock >= 0.9 && feedback_visibility > 0.65 => {
                    let hit = button_rect(download_badge.center_x() - BUTTON_SIZE / 2.0,
                        download_badge.center_y() - BUTTON_SIZE / 2.0);
                    Some(hit)
                }
                CompactFeedbackKind::Downloading(_) | CompactFeedbackKind::Download(_) | CompactFeedbackKind::PhoneFile(_)
                    if feedback_alpha > 0.42 && dock < 0.28 =>
                {
                    let visible = Rect::from_ltrb(
                        feedback_bounds.left, feedback_bounds.top.max(normal_height),
                        feedback_bounds.right, feedback_bounds.bottom.min(height),
                    );
                    (visible.height() > 8.0).then_some(visible)
                }
                _ => None,
            }
        });
        let download_hover = self.compact_feedback.as_mut().map_or(0.0, |feedback| {
            let hovered = self.download_banner_hit.is_some_and(|hit| self.hover_regions.hit(hit));
            let target = f32::from(u8::from(hovered));
            feedback.hover.step(target, dt, 24.0, self.reduce);
            self.moving |= feedback.hover.value != target;
            feedback.hover.value.clamp(0.0, 1.0)
        });
        // Grow the artwork out of the compact cover and into the panel background.
        let expanded_backdrop = self.backdrop_visibility.value.clamp(0.0, 1.0);
        let gradient_backdrop = if self.music_mode.is_some() && !self.shortcuts.hidden(quick_access::Shortcut::Music) {
            expanded_backdrop
        } else {
            0.0
        };
        let backdrop_alpha = (expanded_backdrop - gradient_backdrop) * 0.28;
        if backdrop_alpha > 0.001
            && (self.playback.blurred_cover.is_some() || self.playback.previous_blurred_cover.is_some())
        {
            let artwork_size = 34.0 + compact_layout.cover_extra;
            let start = Rect::from_xywh(
                compact_layout.cover_center_x - artwork_size / 2.0,
                compact_layout.center_y - artwork_size / 2.0,
                artwork_size,
                artwork_size,
            );
            let morph = progress * progress * (3.0 - 2.0 * progress);
            let lerp = |a: f32, b: f32| a + (b - a) * morph;
            let dest = Rect::from_ltrb(
                lerp(start.left, rect.left),
                lerp(start.top, rect.top),
                lerp(start.right, rect.right),
                lerp(start.bottom, rect.bottom),
            );
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let artwork_radius = lerp(artwork_size * 0.29, radius);
            canvas.clip_rrect(
                RRect::new_rect_xy(dest, artwork_radius, artwork_radius),
                skia_safe::ClipOp::Intersect,
                true,
            );
            if let Some(previous) = &self.playback.previous_blurred_cover {
                paint_cover_background(canvas, previous, dest, backdrop_alpha * (1.0 - transition));
            }
            if let Some(current) = &self.playback.blurred_cover {
                paint_cover_background(canvas, current, dest, backdrop_alpha * transition);
            }
            canvas.restore();
        }
        let gradient_opacity = 1.0 - (1.0 - music_strength) * (1.0 - gradient_backdrop);
        if gradient_opacity > 0.001 {
            canvas.save();
            if !mask_lyrics {
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            }
            let still = GradientMotion::default();
            let motion = if self.reduce { &still } else { &self.gradient_motion };
            self.music_backdrop.draw(canvas, rect, radius, scale, now, palette, motion, pulse,
                gradient_opacity, music_intensity, self.music_mode, self.music_cover_color,
                self.renderer == RendererMode::Light && !self.expanded && progress < 0.001 && !self.reduce);
            if !self.music_mode.is_some_and(MusicStyle::has_scene) {
                let mut border = Paint::default();
                border.set_anti_alias(true);
                border.set_stroke(true);
                border.set_stroke_width(1.0 + pulse);
                border.set_color(Color::from_argb(
                    (gradient_opacity * (30.0 + 22.0 * music_intensity + (100.0 + 45.0 * music_intensity) * pulse)) as u8,
                    wave_color[0] as u8, wave_color[1] as u8, wave_color[2] as u8,
                ));
                canvas.draw_rrect(shape, &border);
            }
            canvas.restore();
        } else {
            self.music_backdrop.clear();
        }
        // The file occupies only the newly revealed side of the capsule.
        let file_alpha = (file_visibility * 255.0) as u8;
        if file_alpha > 0 {
            let chip = file_chip;
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            rounded(canvas, chip, 10.0, Color::from_argb(file_alpha / 5, 190, 190, 195));
            let icon_fade = self.file_icon_visibility.value.clamp(0.0, 1.0);
            if icon_fade < 1.0 {
                draw_button_icon(canvas, chip, Icon::File, (file_alpha as f32 * (1.0 - icon_fade)) as u8, 0.9);
            }
            if let Some(icon) = &self.file_icon {
                let fit = (24.0 / icon.width() as f32).min(24.0 / icon.height() as f32);
                let w = icon.width() as f32 * fit;
                let h = icon.height() as f32 * fit;
                let dest = Rect::from_xywh(chip.center_x() - w / 2.0, chip.center_y() - h / 2.0, w, h);
                let mut icon_paint = Paint::default();
                icon_paint.set_anti_alias(true);
                icon_paint.set_alpha((file_alpha as f32 * icon_fade) as u8);
                canvas.save();
                canvas.clip_rrect(RRect::new_rect_xy(dest, 3.0, 3.0), skia_safe::ClipOp::Intersect, true);
                canvas.draw_image_rect_with_sampling_options(icon, None, dest, image_sampling(), &icon_paint);
                canvas.restore();
            }
            canvas.restore();
        }
        let notice_alpha = notice_opacity * (1.0 - hover_expand)
            * if self.notification_retiring {
                self.notification_retire_fade.value.clamp(0.0, 1.0)
            } else {
                1.0 - progress
            };
        let header_height = 46.0 + header_extra;
        let file_inset = 8.0 * file_visibility * music_strength;
        let header_left = main_left + if self.file_side < 0 { file_inset } else { 0.0 };
        let notice_header = Rect::from_xywh(header_left, 0.0, base_width - file_inset, header_height);
        let notice_travel = base_width.max(340.0);
        let slide_x = self.notification_slide.value.clamp(-1.0, 1.0) * notice_travel;
        let music_notice_alpha = notice_alpha * music_strength;
        let notice_panel = Rect::from_xywh(header_left + slide_x, 0.0, notice_travel + file_inset, header_height);
        let mask_media = music_notice_alpha > 0.001;
        if mask_media {
            // Compose only the media row separately so the slide can hide it without hiding the palette.
            canvas.save_layer_alpha_f(Rect::from_xywh(left, 0.0, width, header_height), 1.0);
        }
        // Cover, clock and visualizer occupy independent regions.
        let title_x = (W as f32 - tw) / 2.0;
        let mut discord_cover_left = None;
        if self.expanded && self.search_status.is_some() {
            let mut status_font = self.font.clone();
            status_font.set_size(12.0);
            let status_width = if !self.settings
                && !self.windows_view
                && !self.devices_view
                && self.quick_view.is_none()
            {
                header_message_width(&shortcut_layout)
            } else {
                200.0
            };
            let text = fit_label(
                &status_font,
                &self.search_status.as_ref().unwrap().0,
                status_width,
            );
            let status_width = text_fallback::width(&status_font, &text);
            text_fallback::draw(
                canvas, &status_font, &text, ((W as f32 - status_width) / 2.0, 28.0), &paint,
            );
        } else {
            if has_timer && self.timers.finished {
                paint.set_color(Color::from_rgb(255, 185, 120));
            }
            paint.set_alpha(((1.0 - hover_expand) * (1.0 - music_strength) * 255.0) as u8);
            canvas.draw_str(title, (title_x, 29.0 + circular_header / 2.0), &self.font, &paint);
            paint.set_alpha(255);
            if has_timer {
                draw_button_icon(
                    canvas,
                    Rect::from_xywh(title_x - 20.0, 15.0 + circular_header / 2.0, 16.0, 16.0),
                    Icon::Timer,
                    (220.0 * (1.0 - hover_expand) * (1.0 - music_strength)) as u8,
                    0.7,
                );
            }
        }
        if let Some(labels) = music_labels {
            draw_label(canvas, &labels.title_font, &labels.song, MUSIC_TEXT_LEFT + music_shift, 27.0 + circular_header / 2.0,
                Color::from_argb((music_strength * 245.0) as u8, 246, 246, 246));
            draw_label(canvas, &labels.artist_font, &labels.performer, MUSIC_TEXT_LEFT + music_shift, 45.0 + circular_header / 2.0,
                Color::from_argb((music_strength * 200.0) as u8, 212, 212, 212));
        }
        if media_visibility > 0.001
            && (self.playback.cover.is_some() || self.playback.previous_cover.is_some() || music_strength > 0.001)
        {
            let cover_reveal = (media_visibility / 0.82).clamp(0.0, 1.0);
            let cover_reveal = cover_reveal * cover_reveal * (3.0 - 2.0 * cover_reveal);
            let size = 26.0 + (8.0 + compact_layout.cover_extra) * cover_reveal;
            let cover_center = compact_layout.cover_center_x + 6.0 * (1.0 - cover_reveal);
            let mut cover_rect = Rect::from_xywh(
                cover_center - size / 2.0, compact_layout.center_y - size / 2.0, size, size,
            );
            if left_side > 0.001 && cover_rect.left < main_left + COMPACT_MEDIA_GAP {
                let left_limit = main_left + COMPACT_MEDIA_GAP;
                let music_title_x = MUSIC_TEXT_LEFT + music_shift;
                let right_limit = title_x + (music_title_x - title_x) * music_strength - COMPACT_MEDIA_GAP;
                let fitted = size.min((right_limit - left_limit).max(0.0));
                cover_rect = Rect::from_xywh(left_limit, compact_layout.center_y - fitted / 2.0, fitted, fitted);
            }
            discord_cover_left = Some(cover_rect.left);
            let placeholder = match (self.playback.previous_cover.is_some(), self.playback.cover.is_some()) {
                (false, false) => 1.0,
                (true, false) => transition,
                (false, true) => 1.0 - transition,
                (true, true) => 0.0,
            };
            let alpha = (music_strength * placeholder * 255.0) as u8;
            if alpha > 0 {
                rounded(canvas, cover_rect, cover_rect.width() * 0.29, Color::from_argb(alpha, 27, 27, 27));
                draw_button_icon(canvas, cover_rect, Icon::MusicNote, alpha, 1.25);
            }
            let cover_stage = if !cover_rect.is_empty() {
                let title_edge = title_x + (MUSIC_TEXT_LEFT + music_shift - title_x) * music_strength;
                let left_limit = if left_side > 0.001 || discord_reveal > 0.001 {
                    cover_rect.left
                } else {
                    main_left + COMPACT_MEDIA_GAP
                };
                Rect::from_ltrb(
                    (cover_rect.left - size * 0.48).max(left_limit).min(cover_rect.left),
                    cover_rect.top,
                    (cover_rect.right + size * 0.48).min(title_edge - COMPACT_MEDIA_GAP).max(cover_rect.right),
                    (cover_rect.bottom + size * 0.18).min(header_height - 1.0).max(cover_rect.bottom),
                )
            } else {
                cover_rect
            };
            if let Some(slide) = self.playback.cover_slide.as_ref() {
                slide.draw(canvas, cover_rect, cover_stage, cover_progress, cover_reveal);
            } else if let Some(image) = self.playback.cover.as_ref() {
                cover_strip::paint_front(canvas, image, cover_rect, cover_reveal);
            }
        }

        if visual || music_strength > 0.001 {
            let span = 8.0 * compact_layout.bar_gap + compact_layout.bar_width;
            let count = if self.visualizer_style.uses_motion() {
                audio_meter::VISUAL_BANDS
            } else {
                spectrum_bar_count(span)
            };
            let height = 2.5 + compact_layout.bar_amplitude;
            let text_opacity = if lyric_visualizer && span >= 22.0 && !self.lyrics_transition.current.is_empty() {
                self.lyric_line_visibility.value.clamp(0.0, 1.0) * media_visibility
            } else {
                0.0
            };
            let text_drawn = if text_opacity > 0.001 {
                let viewport = Rect::from_xywh(compact_layout.bar_start, compact_layout.center_y - 16.0, span, 32.0);
                let mut font = self.font.clone();
                font.set_size(14.0);
                let audio = if self.reduce { visualizer::LyricAudio::default() } else {
                    self.lyric_motion.audio(&self.visual_levels)
                };
                let transition = self.lyrics_transition.progress;
                let opacity = (text_opacity * 255.0).max(1.0) as u8;
                let color = palette.spectrum_accent();
                let cue = if self.reduce { -1.0 } else { lyric_cue.unwrap_or(1.0) };
                let shift = if self.lyrics_transition.previous.is_empty() {
                    visualizer::LyricShift::Still
                } else {
                    self.lyric_masks[0].draw(canvas, viewport, &font, &self.lyrics_transition.previous, &audio, color,
                        opacity, 1.0, music_strength > 0.001, visualizer::LyricShift::Outgoing(transition));
                    visualizer::LyricShift::Incoming(transition)
                };
                self.lyric_masks[1].draw(canvas, viewport, &font, &self.lyrics_transition.current, &audio, color,
                    opacity, cue, music_strength > 0.001, shift)
            } else {
                false
            };
            let circular_music = circular_visible * music_strength;
            let visualizer_y = compact_layout.center_y
                + (header_height / 2.0 - compact_layout.center_y) * circular_music;
            if circular_music > 0.001 {
                canvas.save();
                canvas.clip_rect(Rect::from_xywh(main_left, 0.0, base_width, header_height), None, true);
            }
            visualizer::Visualizer {
                style: self.visualizer_style,
                count,
                levels: visualizer::levels(self.visual_levels, count, music_strength, detail, self.reduce),
                accent: palette.spectrum_accent(),
                sheen: palette.spectrum_tint(),
                music: music_strength,
                visibility: media_visibility,
                opacity: if text_drawn { 1.0 - text_opacity } else { 1.0 },
                motion: if self.reduce { [0.0; 4] } else { self.visualizer_motion.uniforms() },
            }.draw(canvas, Rect::from_xywh(compact_layout.bar_start, visualizer_y - height / 2.0,
                span, height));
            if circular_music > 0.001 {
                canvas.restore();
            }
        }
        if mask_media {
            mask_music_notice(canvas, notice_header, notice_panel, music_notice_alpha);
            canvas.restore();
        }
        if !self.expanded
            && (self.status.microphone_active == Some(true)
                || self.status.camera_active == Some(true))
        {
            let mut p = Paint::default();
            p.set_anti_alias(true);
            let microphone = self.status.microphone_active == Some(true);
            let camera = self.status.camera_active == Some(true);
            if microphone {
                p.set_color(Color::from_rgb(255, 172, 84));
                canvas.draw_circle(
                    (W as f32 / 2.0 - if camera { 4.0 } else { 0.0 }, 38.0 + 16.0 * music_strength),
                    2.0,
                    &p,
                );
            }
            if camera {
                p.set_color(Color::from_rgb(117, 225, 157));
                canvas.draw_circle(
                    (W as f32 / 2.0 + if microphone { 4.0 } else { 0.0 }, 38.0 + 16.0 * music_strength),
                    2.0,
                    &p,
                );
            }
        }
        // The whole capsule becomes a large, animated drop target.
        let hint_opacity = drag_hint * (1.0 - progress);
        if hint_opacity > 0.001 {
            let center_x = W as f32 / 2.0;
            let center_y = height / 2.0;
            let elapsed = self.file_hover_started.map_or(0.0, |started| now.duration_since(started).as_secs_f32());
            let phase = drag_hint_phase(elapsed, self.reduce);
            let angle = phase * std::f32::consts::TAU;
            let float_y = if self.reduce { 0.0 } else { angle.sin() * 2.5 };
            let pulse = if self.reduce { 0.0 } else { 0.5 - 0.5 * angle.cos() };
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let mut glow = Paint::default();
            glow.set_anti_alias(true);
            glow.set_color(Color::from_argb((hint_opacity * (20.0 + 14.0 * pulse)) as u8, 190, 195, 205));
            canvas.draw_circle((center_x, center_y), 30.0 + 3.0 * pulse, &glow);
            let mut ring = Paint::default();
            ring.set_anti_alias(true);
            ring.set_style(skia_safe::PaintStyle::Stroke);
            ring.set_stroke_width(1.7);
            ring.set_stroke_cap(skia_safe::paint::Cap::Round);
            ring.set_color(Color::from_argb((hint_opacity * (115.0 + 70.0 * pulse)) as u8, 220, 225, 235));
            let radius = 27.0 + 2.0 * pulse;
            let orbit = Rect::from_xywh(center_x - radius, center_y - radius, radius * 2.0, radius * 2.0);
            canvas.draw_arc(orbit, -70.0 + phase * 360.0, 210.0, false, &ring);
            draw_button_icon(canvas, Rect::from_xywh(center_x - 16.0, center_y - 16.0 + float_y, 32.0, 32.0),
                Icon::File, (hint_opacity * 240.0) as u8, 1.65);
            if !self.reduce {
                let mut dot = Paint::default();
                dot.set_anti_alias(true);
                dot.set_color(Color::from_argb((hint_opacity * 225.0) as u8, 235, 238, 245));
                canvas.draw_circle((center_x + radius * angle.cos(), center_y + radius * angle.sin()), 2.1, &dot);
            }
            canvas.restore();
        }
        let lyric_opacity = self.lyrics_visibility.value.clamp(0.0, 1.0)
            * self.lyric_line_visibility.value.clamp(0.0, 1.0)
            * (1.0 - progress) * (1.0 - hover_expand);
        if lyric_opacity > 0.001 && !self.lyrics_transition.current.is_empty() {
            let mut lyric_font = self.font.clone();
            lyric_font.set_size(13.0);
            let transition = self.lyrics_transition.eased();
            canvas.save();
            if !mask_lyrics {
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            }
            canvas.clip_rect(
                Rect::from_xywh(left, 45.0 + header_extra, width,
                    (normal_height - 45.0 - header_extra).clamp(0.0, 45.0)),
                skia_safe::ClipOp::Intersect,
                true,
            );
            canvas.translate((music_shift, header_extra));
            if !self.lyrics_transition.previous.is_empty() {
                canvas.save();
                canvas.translate((0.0, -6.0 * transition));
                self.lyric_subtitles[0].draw(canvas, &lyric_font, &self.lyrics_transition.previous,
                    (235.0 * lyric_opacity * (1.0 - transition)) as u8);
                canvas.restore();
            }
            canvas.save();
            canvas.translate((
                0.0,
                if self.lyrics_transition.previous.is_empty() {
                    0.0
                } else {
                    6.0 * (1.0 - transition)
                },
            ));
            self.lyric_subtitles[1].draw(canvas, &lyric_font, &self.lyrics_transition.current,
                (235.0 * lyric_opacity * transition) as u8);
            canvas.restore();
            canvas.restore();
        }
        if notice_alpha > 0.001 {
            if let Some((notice, _)) = &self.notification {
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                canvas.clip_rect(notice_header, skia_safe::ClipOp::Intersect, true);
                let colors = FeedbackColors { music: music_strength, accent: wave_color };
                let mut background = Paint::default();
                background.set_anti_alias(true);
                background.set_color(Color::from_argb(
                    (255.0 * notice_alpha * (1.0 - music_strength)) as u8, 0, 0, 0,
                ));
                canvas.draw_rect(notice_panel, &background);
                let notice_layout = compact_notice_layout(notice_header, slide_x, music_strength);
                if mask_media {
                    rounded(canvas, notice_layout.veil, 19.0,
                        colors.tint((25.0 * music_notice_alpha) as u8, [210; 3]));
                    rounded(canvas, notice_layout.tile, 9.0,
                        colors.tint((37.0 * music_notice_alpha) as u8, [210; 3]));
                }
                let transition = self.notification_transition.eased();
                draw_button_icon(
                    canvas,
                    notice_layout.icon,
                    if notifications::is_codex_app(&notice.app_id) {
                        Icon::Codex
                    } else if notifications::is_claude_app(&notice.app_id) {
                        Icon::Claude
                    } else {
                        Icon::Notifications
                    },
                    (notice_alpha * 205.0) as u8,
                    1.0,
                );
                if let Some(previous) = &self.notification_transition.previous {
                    draw_notification_text(
                        canvas,
                        &self.font,
                        previous,
                        notice_layout,
                        notice_alpha * (1.0 - transition),
                        -42.0 * transition,
                    );
                }
                let enter = if self.notification_transition.previous.is_some() {
                    42.0 * (1.0 - transition)
                } else {
                    0.0
                };
                draw_notification_text(
                    canvas,
                    &self.font,
                    notice,
                    notice_layout,
                    notice_alpha * transition,
                    enter,
                );
                canvas.restore();
            }
        }
        self.discord_button_hit = None;
        if discord_width > 8.0 {
            let slot_left = left + update_side;
            let ordinary_x = if inline_discord {
                discord_inline_left(
                    slot_left,
                    discord_cover_left.unwrap_or(title_x),
                    discord_width,
                    if discord_cover_left.is_some() { compact_lyrics } else { 0.0 },
                )
            } else {
                slot_left
            };
            let x = discord_cover_left.filter(|_| music_strength > 0.001).map_or(ordinary_x, |cover_left| {
                let music_x = music_discord_left(slot_left, cover_left, left_file.then_some(file_chip.left), discord_width);
                ordinary_x + (music_x - ordinary_x) * music_strength
            });
            let hit = Rect::from_xywh(x, compact_layout.center_y - 12.0, discord_width, 24.0);
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            compact_discord_icon(canvas, hit, (discord_reveal * 235.0) as u8);
            canvas.restore();
            if !self.expanded && discord_reveal > 0.8 && discord_target > 0.0 {
                self.discord_button_hit = Some(hit);
            }
        }
        self.focus_hit = None;
        if focus_opacity > 0.001 {
            canvas.save();
            canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
            let hit = focus_bounds;
            let (x, y) = (hit.center_x(), hit.center_y());
            let alpha = (focus_opacity * 235.0) as u8;
            if !self.expanded && !self.file_hover && focus_visible && focus_opacity > 0.75 {
                self.focus_hit = Some(hit);
                if self.hover_regions.hit(hit) {
                    rounded(canvas, hit, 10.0, Color::from_argb(alpha / 8, 231, 233, 241));
                }
            }
            let chip = Rect::from_xywh(x - 9.0, y - 9.0, 18.0, 18.0);
            let icon = if self.focus.active() { Icon::NotificationsOff } else { Icon::Check };
            draw_button_icon(canvas, chip, icon, alpha, 0.62);
            if self.focus.active() {
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_style(skia_safe::PaintStyle::Stroke);
                paint.set_stroke_width(1.1);
                paint.set_stroke_cap(skia_safe::paint::Cap::Round);
                paint.set_color(Color::from_argb(alpha / 3, 230, 232, 239));
                let ring = Rect::from_xywh(x - 10.0, y - 10.0, 20.0, 20.0);
                canvas.draw_oval(ring, &paint);
                paint.set_color(Color::from_argb(alpha, 230, 232, 239));
                canvas.draw_arc(ring, -90.0, 360.0 * self.focus.fraction(now), false, &paint);
            }
            canvas.restore();
        }
        if let Some(feedback) = &self.compact_feedback {
            let colors = if music_strength > 0.0 {
                FeedbackColors { music: music_strength, accent: wave_color }
            } else {
                FeedbackColors::ORDINARY
            };
            if feedback_alpha > 0.001 {
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                canvas.clip_rect(
                    Rect::from_xywh(left, normal_height, width, (height - normal_height).max(0.0)),
                    skia_safe::ClipOp::Intersect, true,
                );
                draw_compact_feedback(
                    canvas, feedback, &self.font, feedback_bounds,
                    (255.0 * feedback_alpha) as u8,
                    if self.reduce { 0.5 } else {
                        (now.saturating_duration_since(feedback.started).as_secs_f32() / 1.25).fract()
                    },
                    colors,
                );
                canvas.restore();
            }
            if feedback_visibility > 0.001 && matches!(feedback.kind,
                CompactFeedbackKind::Downloading(_) | CompactFeedbackKind::Download(_) | CompactFeedbackKind::PhoneFile(_))
            {
                let scale = 1.0 + 0.12 * download_hover * dock;
                let size = download_badge.width() * scale;
                let badge = Rect::from_xywh(download_badge.center_x() - size / 2.0,
                    download_badge.center_y() - size / 2.0, size, size);
                let alpha = (255.0 * feedback_visibility) as u8;
                let finished = matches!(feedback.kind, CompactFeedbackKind::Download(_) | CompactFeedbackKind::PhoneFile(_));
                let check = if !finished { 0.0 } else if self.reduce { 1.0 } else {
                    let elapsed = now.saturating_duration_since(feedback.mark_started).as_secs_f32();
                    feedback_ease((elapsed / DOWNLOAD_MARK.as_secs_f32() - 0.30) / 0.70)
                };
                canvas.save();
                canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
                let phase = if self.reduce || finished { 0.0 } else {
                    (now.saturating_duration_since(feedback.started).as_secs_f32() / 1.45).fract()
                };
                draw_download_badge(canvas, badge, alpha, dock, download_hover, phase, check, colors);
                canvas.restore();
            }
        }
        if update_compact.dock < 0.94 || update_side >= 38.0 {
            self.updates.draw_compact(
                canvas, &self.font, shape, update_footer, update_badge, update_compact,
                !self.expanded && !self.file_hover && (update_side >= 38.0 || update_compact.dock < 0.12),
                &mut self.hover_regions, &mut self.buttons,
            );
        } else {
            self.updates.hit = None;
        }
        if progress > 0.20 {
            self.draw_expanded_panel(canvas, app_panel_render::PanelFrame {
                now, progress, rect, shape, palette, panel: &panel,
                shortcut_layout: &shortcut_layout, extra_rows_height,
            });
        }
        if mask_lyrics {
            mask_lyric_capsule(canvas, shape);
            if let Some(drops) = &performance_drops {
                canvas.save();
                canvas.clip_rect(Rect::from_ltrb(0.0, rect.bottom - 3.0, W as f32, HT as f32), None, false);
                drops.draw(canvas, &self.font);
                canvas.restore();
            }
        }
        self.moving |= self.buttons.moving;
        canvas.restore();
        if tuck > 0.0 {
            canvas.save();
            canvas.scale((scale, scale));
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(Color::from_argb((255.0 * tuck) as u8, 24, 24, 26));
            canvas.draw_round_rect(grip, 3.0, 3.0, &paint);
            canvas.restore();
        }
        #[cfg(test)]
        memory_probe::record_frame_draw(draw_started.duration_since(now), draw_started.elapsed());
        let presented = gpu.present();
        if main_panel_drawn && presented.is_ok() {
            gpu.panel_drawn();
        }
        self.gpu = Some(gpu);
        #[cfg(test)]
        if memory_probe::enabled() {
            presented.as_ref().expect("renderer presentation");
        }
        if let Err(error) = presented {
            log_island_exit(&format!("frame presentation failed: {}", error.code()), None);
            self.music_backdrop.clear();
            drop(self.gpu.take());
            if self.renderer == RendererMode::Gpu {
                self.renderer = RendererMode::Light;
                self.kick();
            } else {
                self.renderer_retry = Some(now + Duration::from_secs(1));
            }
            return;
        }
        self.grip_presented = tuck == 1.0 && self.window_region == Some(dimensions);
        if check_window_order {
            keep_island_above_normal_windows(self.hwnd);
            self.last_visibility_check = Some(now);
        }
        self.start_frame_services();
    }
}

pub(super) fn draw_island_shell(
    canvas: &skia_safe::Canvas, shape: RRect, rect: Rect, radius: f32, border_tone: u8, mask_lyrics: bool,
) {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(Color::BLACK);
    if mask_lyrics {
        let mut background = rect;
        background.outset((1.0, 1.0));
        canvas.draw_rect(background, &paint);
    } else {
        canvas.draw_rrect(shape, &paint);
    }
    paint.set_style(skia_safe::PaintStyle::Stroke);
    paint.set_stroke_width(1.0);
    paint.set_color(Color::from_argb(255, border_tone, border_tone, border_tone));
    if mask_lyrics {
        let mut border = rect;
        border.inset((0.55, 0.55));
        let corner = (radius - 0.55).max(0.0);
        canvas.draw_round_rect(border, corner, corner, &paint);
    } else {
        canvas.draw_rrect(shape, &paint);
    }
}
