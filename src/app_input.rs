use super::*;

impl App {
    fn handle_placement_press(&mut self, layout: &[(quick_access::Shortcut, Rect)], overflow: f32) {
        let (previous, next, reset) = placement_header();
        let pages = quick_access::Shortcut::ALL.len().div_ceil(PLACEMENT_PAGE_SIZE);
        let picker = self.placement_picker.take();
        if contains(previous, self.cursor) {
            self.placement_page = self.placement_page.saturating_sub(1);
        } else if contains(next, self.cursor) {
            self.placement_page = (self.placement_page + 1).min(pages - 1);
        } else if contains(reset, self.cursor) {
            self.commit_placement(self.shortcuts.reset_placement(), quick_access::Shortcut::ALL.to_vec());
            self.placement_page = 0;
        } else if let Some((shortcut, _)) = layout.iter().find(|(_, rect)| contains(shortcut_preview_rect(*rect), self.cursor)) {
            self.reorder_selected = Some(*shortcut);
        } else if let Some((shortcut, tile)) = self.placement_row_at_cursor(overflow) {
            if contains(placement_function_toggle(tile), self.cursor) {
                self.toggle_island_feature(shortcut);
            } else if picker == Some(shortcut) {
                if let Some((place, _)) = placement_choices(tile, shortcut).find(|(_, rect)| contains(*rect, self.cursor)) {
                    self.commit_placement(self.shortcuts.with_placement(shortcut, place), self.shortcut_order.clone());
                }
            } else if contains(placement_selector(tile), self.cursor) {
                self.placement_picker = Some(shortcut);
            }
        } else if picker.is_none() {
            return;
        }
        self.kick();
    }

    fn placement_row_at_cursor(&self, overflow: f32) -> Option<(quick_access::Shortcut, Rect)> {
        quick_access::Shortcut::ALL.into_iter().skip(self.placement_page * PLACEMENT_PAGE_SIZE)
            .take(PLACEMENT_PAGE_SIZE).enumerate().find_map(|(index, shortcut)| {
                let tile = shortcut_setting_row(index, overflow);
                contains(tile, self.cursor).then_some((shortcut, tile))
            })
    }

    pub(super) fn finish_placement_drag(&mut self) {
        let Some(source) = self.reorder_selected.take() else { return };
        if !self.settings || !self.settings_placement_open { return; }
        let (layout, _) = self.shortcut_layout();
        let Some((destination, _)) = layout.iter().find(|(_, rect)| contains(shortcut_preview_rect(*rect), self.cursor)) else { return };
        if source == *destination { return; }
        let mut order = self.shortcut_order.clone();
        if let (Some(a), Some(b)) = (order.iter().position(|&item| item == source),
            order.iter().position(|item| item == destination))
        {
            order.swap(a, b);
            self.commit_placement(self.shortcuts, order);
        }
    }

    fn commit_placement(&mut self, shortcuts: quick_access::Shortcuts, order: Vec<quick_access::Shortcut>) {
        if shortcuts.save_layout(&order) {
            let refresh = !self.shortcuts.inline(quick_access::Shortcut::Windows)
                && shortcuts.inline(quick_access::Shortcut::Windows);
            self.shortcuts = shortcuts;
            self.shortcut_order = order;
            if refresh { self.refresh_windows(); }
        } else {
            self.search_status = Some(("Не удалось сохранить размещение".into(), Instant::now()));
        }
    }

    fn toggle_island_feature(&mut self, shortcut: quick_access::Shortcut) {
        let changed = self.shortcuts.toggle_enabled(shortcut);
        if !changed {
            self.search_status = Some(("Не удалось переключить функцию".into(), Instant::now()));
        }
        if changed && shortcut == quick_access::Shortcut::Volume
            && self.shortcuts.hidden(shortcut)
            && self.compact_feedback.as_ref().is_some_and(|feedback|
                matches!(feedback.kind, CompactFeedbackKind::Volume(_)))
        {
            self.compact_feedback = None;
        }
        if changed && shortcut == quick_access::Shortcut::Notifications
            && self.shortcuts.hidden(shortcut)
        {
            self.clear_notification_banner();
        }
        if changed && shortcut == quick_access::Shortcut::ScreenTranslate
            && self.shortcuts.hidden(shortcut)
        {
            screen_translation::stop_live();
        }
        if changed && shortcut == quick_access::Shortcut::Discord {
            if self.shortcuts.hidden(shortcut) {
                self.discord_local = None;
                self.discord_call = None;
                self.discord = None;
                self.discord_snapshot = None;
            } else {
                self.discord_local = Some(discord_local::Observer::start(
                    self.search_proxy.clone(), self.search_tx.clone(),
                ));
            }
        }
        if changed && shortcut == quick_access::Shortcut::Clipboard {
            let enabled = !self.shortcuts.hidden(shortcut);
            self.clipboard_enabled.store(enabled, Ordering::Relaxed);
            if !enabled { if let Ok(mut history) = self.clipboard_history.lock() { history.entries.clear(); } }
        }
        if changed
            && shortcut == quick_access::Shortcut::ScreenMirror
            && self.shortcuts.hidden(shortcut)
        {
            self.stop_airplay();
        }
        if changed
            && shortcut == quick_access::Shortcut::Assistants
            && self.shortcuts.hidden(shortcut)
        {
            if let Some((request, _)) = self.claude_pending.take() {
                let _ = request.reply.send(None);
            }
        }
        if changed && shortcut == quick_access::Shortcut::Windows && self.shortcuts.inline(shortcut) {
            self.refresh_windows();
        }
    }

    pub(super) fn handle_left_press(&mut self, el: &ActiveEventLoop) {
        if !self.expanded && self.updates.hit.is_some_and(|rect| contains(rect, self.cursor)) {
            self.open_update();
            return;
        }
        if self.expanded && self.updates.open {
            if self.opening.value >= 0.92 {
                self.buttons.press(self.cursor);
                if self.cursor.1 < HEADER_HEIGHT as f64 {
                    self.updates.close();
                } else {
                    self.updates.click_panel(self.cursor, &self.font);
                }
                self.kick();
            }
            return;
        }
        if !self.expanded && self.discord_button_hit.is_some_and(|rect| contains(rect, self.cursor)) {
            self.expanded = true;
            self.activate_shortcut(quick_access::Shortcut::Discord);
            self.kick();
            return;
        }
        if !self.expanded && self.focus_hit.is_some_and(|rect| contains(rect, self.cursor)) {
            self.expanded = true;
            self.activate_shortcut(quick_access::Shortcut::Notifications);
            self.focus_options_open = true;
            return;
        }
        if !self.expanded && self.download_banner_hit.is_some_and(|rect| contains(rect, self.cursor)) {
            if let Some(feedback) = &mut self.compact_feedback {
                let now = Instant::now();
                if now < feedback.expires {
                    match feedback.kind {
                        CompactFeedbackKind::Downloading(_) => {
                            feedback.show_details = Some(feedback.download_dock_target(now) > 0.5);
                            self.kick();
                            return;
                        }
                        CompactFeedbackKind::Download(_) => {
                            self.show_downloads();
                            return;
                        }
                        CompactFeedbackKind::PhoneFile(_) => {
                            feedback.expires = now;
                            self.expanded = true;
                            self.activate_shortcut(quick_access::Shortcut::Files);
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
        if !self.expanded && !self.file_hover && !self.dropped_files.is_empty()
            && self.file_chip_hit.is_some_and(|hit| contains(hit, self.cursor))
        {
            self.file_press = Some(self.cursor);
            return;
        }
        if self.timer_edit.is_some()
            && !contains(timer_value_rect(), self.cursor)
            && !self.commit_timer_edit()
        {
            self.kick();
            return;
        }
        self.buttons.press(self.cursor);
        let y = self.cursor.1 as f32;
        let shortcut = if self.expanded && self.opening.value >= 0.92
            && !self.settings && !self.windows_view && !self.devices_view && self.quick_view.is_none()
        {
            self.shortcut_layout().0.into_iter().find_map(|(shortcut, rect)| {
                contains(rect, self.cursor).then_some(shortcut)
            })
        } else {
            None
        };
        if let Some(shortcut) = shortcut {
            self.activate_shortcut(shortcut);
        } else if y < 46.0
            && self.expanded
            && self.opening.value >= 0.92
            && contains(devices_button(), self.cursor)
            && self.devices_view
        {
            self.devices_view = !self.devices_view;
            self.output_page = 0;
            self.input_page = 0;
            self.finish_drag();
            self.kick();
        } else if y < 46.0
            && self.expanded
            && self.opening.value >= 0.92
            && contains(
                if self.quick_view == Some(quick_access::Shortcut::Timer) {
                    button_rect(112.0, 7.0)
                } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                    && self.codex_reply_id.is_some()
                {
                    button_rect(CODEX_LEFT, 7.0)
                } else {
                    windows_button()
                },
                self.cursor,
            )
            && !self.settings
            && !self.devices_view
            && (self.windows_view || self.quick_view.is_some())
        {
            if !self.windows_view && self.quick_view.is_none() {
                screen_search::start(
                    screen_search::Mode::Lens,
                    self.search_proxy.clone(),
                    self.search_tx.clone(),
                    self.search_busy.clone(),
                );
                self.kick();
            } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                && self.codex_reply_id.is_some()
            {
                self.close_codex_reply();
                if !self.notifications_enabled {
                    self.quick_view = None;
                }
            } else if self.quick_view.is_some() {
                self.close_codex_reply();
                self.quick_view = None;
                self.windows_view = false;
            } else {
                self.windows_view = !self.windows_view;
            }
            if self.windows_view {
                self.windows = list_windows(self.hwnd);
                let selected = target_window(self.hwnd);
                let index = self
                    .windows
                    .iter()
                    .position(|&h| h == selected)
                    .unwrap_or(0);
                if let Some(&hwnd) = self.windows.get(index) {
                    TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                }
                self.window_page = index / WINDOW_PAGE_SIZE;
            }
            self.settings = false;
            self.finish_drag();
            self.kick();
        } else if self.expanded
            && self.opening.value >= 0.92
            && contains(
                if self.quick_view == Some(quick_access::Shortcut::Timer) {
                    button_rect(336.0, 7.0)
                } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
                    && self.codex_reply_id.is_some()
                {
                    button_rect(CODEX_RIGHT - BUTTON_SIZE, 7.0)
                } else {
                    settings_button()
                },
                self.cursor,
            )
        {
            if self.quick_view == Some(quick_access::Shortcut::Notifications)
                && self.codex_reply_id.is_some()
            {
                let claude = self.claude_reply_active;
                self.close_codex_reply();
                self.expanded = false;
                self.open_assistant(claude);
                self.kick();
                return;
            }
            self.close_codex_reply();
            if self.settings && self.settings_placement_open {
                self.settings_placement_open = false;
                self.placement_picker = None;
                self.reorder_selected = None;
            } else {
                self.settings = !self.settings;
                self.settings_placement_open = false;
                self.placement_picker = None;
            }
            self.music_styles_open = false;
            self.devices_view = false;
            self.windows_view = false;
            self.quick_view = None;
            if !self.settings && self.shortcuts.inline(quick_access::Shortcut::Windows) {
                self.refresh_windows();
            }
            self.finish_drag();
            self.kick();
        } else if y < HEADER_HEIGHT || !self.expanded {
            // Resolve the header click on release so a swipe never opens the panel.
            self.swipe_start = Some(self.cursor);
        } else if self.expanded && self.opening.value >= 0.92 {
            let panel = self.panel();
            if self.devices_view {
                if contains(microphone_button(), self.cursor)
                    && self.status.microphone_muted.is_some()
                {
                    let _ = self.commands.send(system_status::Command::ToggleMicrophone);
                } else {
                    let outputs = self.status.outputs.as_deref().unwrap_or(&[]);
                    let inputs = self.status.inputs.as_deref().unwrap_or(&[]);
                    let out_top = device_output_top();
                    let in_top = device_input_top(outputs.len());
                    let (out_prev, out_next) = device_nav(out_top);
                    let (in_prev, in_next) = device_nav(in_top);
                    if device_pages(outputs.len()) > 1 && contains(out_prev, self.cursor) {
                        self.output_page = self.output_page.saturating_sub(1);
                    } else if device_pages(outputs.len()) > 1
                        && contains(out_next, self.cursor)
                    {
                        self.output_page =
                            (self.output_page + 1).min(device_pages(outputs.len()) - 1);
                    } else if device_pages(inputs.len()) > 1
                        && contains(in_prev, self.cursor)
                    {
                        self.input_page = self.input_page.saturating_sub(1);
                    } else if device_pages(inputs.len()) > 1
                        && contains(in_next, self.cursor)
                    {
                        self.input_page =
                            (self.input_page + 1).min(device_pages(inputs.len()) - 1);
                    } else {
                        for (devices, page, top) in [
                            (outputs, self.output_page, out_top),
                            (inputs, self.input_page, in_top),
                        ] {
                            for (index, device) in devices
                                .iter()
                                .skip(page * DEVICE_PAGE_SIZE)
                                .take(DEVICE_PAGE_SIZE)
                                .enumerate()
                            {
                                if contains(device_row(top, index), self.cursor)
                                    && !device.selected
                                {
                                    let _ = self.commands.send(
                                        system_status::Command::SelectDevice(
                                            device.id.clone(),
                                        ),
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
            } else if self.windows_view {
                let target = target_window(self.hwnd);
                if contains(window_minimize_button(), self.cursor) {
                    window_action(target, false);
                } else if contains(window_maximize_button(), self.cursor) {
                    window_action(target, true);
                } else if self.windows.len() > WINDOW_PAGE_SIZE
                    && y >= window_list_footer(self.windows.len())
                {
                    let (previous, next) =
                        page_buttons(window_list_footer(self.windows.len()));
                    if contains(previous, self.cursor) {
                        self.window_page = self.window_page.saturating_sub(1);
                    }
                    if contains(next, self.cursor) {
                        self.window_page = (self.window_page + 1)
                            .min(self.windows.len().div_ceil(WINDOW_PAGE_SIZE) - 1);
                    }
                } else {
                    for index in 0..WINDOW_PAGE_SIZE {
                        if contains(window_list_row(index), self.cursor) {
                            if let Some(&hwnd) = self
                                .windows
                                .get(self.window_page * WINDOW_PAGE_SIZE + index)
                            {
                                if valid_target(hwnd, self.hwnd) {
                                    TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                                }
                            }
                            break;
                        }
                    }
                }
            } else if self.settings && self.music_styles_open {
                if contains(music_style_back(), self.cursor) {
                    self.music_styles_open = false;
                } else if contains(music_style_off(), self.cursor) {
                    self.set_music_mode(None);
                } else if contains(music_style_color(), self.cursor) {
                    let enabled = !self.music_cover_color;
                    if save_music_cover_color(enabled).is_ok() {
                        self.music_cover_color = enabled;
                    } else {
                        self.search_status =
                            Some(("Не удалось сохранить настройку".into(), Instant::now()));
                    }
                } else if let Some(style) = MusicStyle::ALL.into_iter().enumerate()
                    .find_map(|(index, style)| contains(music_style_row(index), self.cursor).then_some(style))
                {
                    self.set_music_mode(Some(style));
                } else if let Some(style) = visualizer::Style::ALL.into_iter().enumerate()
                    .find_map(|(index, style)| contains(visualizer_style_button(index), self.cursor).then_some(style))
                {
                    if style != self.visualizer_style {
                        if style.save().is_ok() {
                            self.visualizer_style = style;
                        } else {
                            self.search_status =
                                Some(("Не удалось сохранить настройку".into(), Instant::now()));
                        }
                    }
                }
            } else if self.settings && self.settings_placement_open {
                let (layout, extra_rows_height) = self.shortcut_layout();
                self.handle_placement_press(&layout, extra_rows_height);
            } else if self.settings {
                if contains(notifications_setting_row(), self.cursor) {
                    let enabled = !self.notifications_enabled;
                    if quick_access::set_notifications_enabled(enabled) {
                        self.notifications_enabled = enabled;
                        if self
                            .notification_commands
                            .send(notifications::Command::SetEnabled(enabled))
                            .is_err()
                        {
                            self.search_status = Some((
                                "Не удалось обновить уведомления".into(),
                                Instant::now(),
                            ));
                        }
                        if !enabled {
                            self.clear_notification_banner();
                            self.codex_auto_id = None;
                            if self.quick_view
                                == Some(quick_access::Shortcut::Notifications)
                                && self.codex_reply_id.is_none()
                            {
                                self.quick_view = None;
                            }
                        }
                    } else {
                        self.search_status =
                            Some(("Не удалось сохранить настройку".into(), Instant::now()));
                    }
                } else if let Some((mode, _, _)) = renderer_buttons()
                    .into_iter().find(|&(_, rect, _)| contains(rect, self.cursor))
                {
                    if mode != self.preferred_renderer {
                        if mode.save().is_ok() {
                            self.preferred_renderer = mode;
                        } else {
                            self.search_status = Some((
                                "Не удалось сохранить настройку".into(), Instant::now(),
                            ));
                        }
                    }
                } else if self.preferred_renderer != self.renderer
                    && contains(renderer_restart_button(), self.cursor)
                {
                    if restart_for_renderer().is_ok() {
                        log_island_exit("renderer restart", None);
                        el.exit();
                    } else {
                        self.search_status = Some((
                            "Не удалось перезапустить островок".into(), Instant::now(),
                        ));
                    }
                } else if let Some((language, _, _)) = ocr_language_buttons()
                    .into_iter().find(|&(_, rect, _)| contains(rect, self.cursor))
                {
                    if language != self.ocr_language {
                        if language.save().is_ok() {
                            self.ocr_language = language;
                        } else {
                            self.search_status = Some((
                                "Не удалось сохранить язык OCR".into(), Instant::now(),
                            ));
                        }
                    }
                } else if contains(autostart_row(), self.cursor) {
                    let enabled = !self.autostart_enabled;
                    match autostart::set_enabled(enabled) {
                        Ok(()) => self.autostart_enabled = enabled,
                        Err(_) => self.search_status =
                            Some(("Не удалось изменить автозапуск".into(), Instant::now())),
                    }
                } else if contains(placement_button(), self.cursor) {
                    self.settings_placement_open = true;
                    self.placement_picker = None;
                    self.reorder_selected = None;
                } else if contains(music_setting_rows().1, self.cursor) {
                    self.music_styles_open = true;
                } else if contains(music_setting_rows().0, self.cursor) {
                    let next = !self.lyrics_enabled;
                    if lyrics::set_enabled(next) {
                        self.lyrics_enabled = next;
                    }
                } else if contains(account_button(), self.cursor) {
                    match &self.playback.spotify_state {
                        spotify::State::Disconnected | spotify::State::Error(_) => {
                            let _ = self.playback.spotify_tx.send(spotify::Action::Connect);
                        }
                        spotify::State::Connecting { url, .. } => {
                            self.playback.spotify_link_copied = copy_link(self.hwnd, url);
                        }
                        spotify::State::Ready { .. } | spotify::State::Unavailable(_) => {
                            let _ = self.playback.spotify_tx.send(spotify::Action::Disconnect);
                        }
                    }
                }
            } else if let Some(view) = self.quick_view {
                use quick_access::Shortcut;
                match view {
                    Shortcut::Performance => {
                        let (toggle, previous, next) = performance::controls();
                        let page_size = performance::WINDOWS_PER_PAGE;
                        if contains(toggle, self.cursor) {
                            self.performance.enabled = !self.performance.enabled;
                        } else if contains(performance::service_button(), self.cursor)
                            && self.performance.service_setup_available
                        {
                            self.performance.setup_service(self.search_proxy.clone());
                        } else if contains(previous, self.cursor) {
                            self.page = self.page.saturating_sub(1);
                        } else if contains(next, self.cursor) {
                            self.page = (self.page + 1).min(self.performance.pages() - 1);
                        } else if let Some(window) = self.performance.windows.iter().copied()
                            .skip(self.page * page_size).take(page_size).enumerate()
                            .find_map(|(index, window)| contains(performance::window_row(index), self.cursor).then_some(window))
                        {
                            if valid_target(window, self.hwnd) {
                                self.performance.select(window);
                                self.performance.enabled = true;
                            } else {
                                self.performance.windows = list_windows(self.hwnd);
                                self.page = 0;
                            }
                        }
                    }
                    Shortcut::ScreenTranslate => {
                        if let Some((mode, _, _)) = translation_buttons().into_iter()
                            .find(|&(_, rect, _)| contains(rect, self.cursor))
                        {
                            self.expanded = false;
                            screen_search::start(
                                screen_search::Mode::Translate(mode),
                                self.search_proxy.clone(),
                                self.search_tx.clone(),
                                self.search_busy.clone(),
                            );
                        }
                    }
                    Shortcut::Discord => {
                        self.click_discord();
                    }
                    Shortcut::ScreenMirror => {
                        if contains(airplay_power_button(), self.cursor) {
                            self.toggle_airplay();
                        } else if contains(airplay_autostart_row(), self.cursor) {
                            let enabled = !self.airplay_autostart;
                            if airplay::set_autostart(enabled).is_ok() {
                                self.airplay_autostart = enabled;
                                if enabled && self.airplay.is_none() {
                                    self.start_airplay();
                                }
                            } else {
                                self.search_status = Some(("Не удалось сохранить настройку AirPlay".into(), Instant::now()));
                            }
                        }
                    }
                    Shortcut::Files if contains(downloads_tab_button(), self.cursor) => {
                        self.downloads_view = !self.downloads_view;
                        if self.downloads_view {
                            self.pending_downloads.clear();
                        }
                        self.page = 0;
                    }
                    Shortcut::Files if self.downloads_view => {
                        let len = self.recent_downloads.len();
                        let pages = len.div_ceil(4).max(1);
                        self.page = self.page.min(pages - 1);
                        let (previous, next) = page_buttons(shelf_footer(len));
                        if pages > 1 && contains(previous, self.cursor) {
                            self.page = self.page.saturating_sub(1);
                        } else if pages > 1 && contains(next, self.cursor) {
                            self.page = (self.page + 1).min(pages - 1);
                        } else {
                            for (i, path) in self.recent_downloads.iter().skip(self.page * 4).take(4).enumerate() {
                                let (open, reveal) = download_actions(shelf_row(i));
                                let reveal_file = contains(reveal, self.cursor);
                                if reveal_file || contains(open, self.cursor) {
                                    let path = path.clone();
                                    let tx = self.search_tx.clone();
                                    let proxy = self.search_proxy.clone();
                                    std::thread::spawn(move || {
                                        let ok = if reveal_file {
                                            downloads::show_in_folder(&path)
                                        } else {
                                            shelf::open_file(&path)
                                        };
                                        if !ok {
                                            let _ = tx.send("Файл недоступен".into());
                                            let _ = proxy.send_event(());
                                        }
                                    });
                                    break;
                                }
                            }
                        }
                    }
                    Shortcut::Clipboard | Shortcut::Files => {
                        let len = if view == Shortcut::Clipboard { self.clipboard_history.lock().map(|h| h.entries.len()).unwrap_or(0) } else { self.dropped_files.len() };
                        let pages = len.div_ceil(4).max(1);
                        self.page = self.page.min(pages - 1);
                        let (previous, next) = page_buttons(shelf_footer(len));
                        if pages > 1 && contains(previous, self.cursor) { self.page = self.page.saturating_sub(1); }
                        else if pages > 1 && contains(next, self.cursor) { self.page = (self.page + 1).min(pages - 1); }
                        else {
                            for i in 0..4 {
                                let row = shelf_row(i);
                                let index = self.page * 4 + i;
                                if index >= len || !contains(row, self.cursor) { continue; }
                                let remove = trailing_button(row.right, row.top, 0);
                                if view == Shortcut::Clipboard {
                                    if let Ok(mut history) = self.clipboard_history.lock() {
                                        if contains(remove, self.cursor) { history.entries.remove(index); }
                                        else if !copy_link(self.hwnd, &history.entries[index]) { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                    }
                                } else if contains(remove, self.cursor) {
                                    self.dropped_files.remove(index);
                                    if index == 0 {
                                        self.file_icon = None;
                                        self.file_icon_visibility.value = 0.0;
                                        self.file_icon_visibility.velocity = 0.0;
                                        if let Some(path) = self.dropped_files.first() { let _ = self.file_icon_tx.send(path.clone()); }
                                    }
                                }
                                else if contains(trailing_button(row.right, row.top, 2), self.cursor) {
                                    if copy_link(self.hwnd, &self.dropped_files[index].to_string_lossy()) { self.search_status = Some(("Путь скопирован".into(), Instant::now())); }
                                    else { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                } else if contains(trailing_button(row.right, row.top, 1), self.cursor) {
                                    if !shelf::put_files(&self.dropped_files[index..index+1]) { self.search_status = Some(("Буфер занят".into(), Instant::now())); }
                                } else if !shelf::open_file(&self.dropped_files[index]) { self.search_status = Some(("Не удалось открыть".into(), Instant::now())); }
                                break;
                            }
                        }
                    }
                    Shortcut::Notifications => {
                        if self.codex_reply_id.is_some() {
                            if !self.codex_reply_busy {
                                if let Some(question) = self.codex_question.clone() {
                                    if let Some(layout) =
                                        codex_reply_layout(&self.font, &question)
                                    {
                                        if contains(layout.send, self.cursor) {
                                            self.send_codex_reply();
                                        } else if layout
                                            .input
                                            .is_some_and(|rect| contains(rect, self.cursor))
                                        {
                                            self.codex_choice = None;
                                            self.codex_editing = true;
                                            if let Some(window) = &self.window {
                                                window.focus_window();
                                            }
                                        } else {
                                            for index in 0..question.options.len() {
                                                if contains(
                                                    codex_option_rect(&layout, index),
                                                    self.cursor,
                                                ) {
                                                    self.codex_choice = Some(index);
                                                    self.codex_input.clear();
                                                    self.codex_editing = false;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if contains(notification_focus_button(), self.cursor) {
                            self.focus_options_open = !self.focus_options_open;
                        } else if self.focus_options_open && (0..2).any(|i| contains(notification_focus_preset(i), self.cursor)) {
                            let now = Instant::now();
                            if self.focus.active() {
                                if contains(notification_focus_preset(1), self.cursor) {
                                    self.focus.stop(now);
                                }
                            } else {
                                let minutes = if contains(notification_focus_preset(0), self.cursor) { 25 } else { 50 };
                                self.focus.start(now, minutes);
                                self.clear_notification_banner();
                                self.focus_options_open = false;
                                self.expanded = false;
                            }
                        } else if contains(notification_clear_button(), self.cursor) {
                            if self.notification_access == Some(true)
                                && !self.notification_items.is_empty()
                                && !self.notification_clear_pending
                            {
                                if self.notification_commands.send(notifications::Command::ClearAll).is_ok() {
                                    self.notification_clear_pending = true;
                                } else {
                                    self.search_status = Some((
                                        "Не удалось очистить уведомления".into(), Instant::now(),
                                    ));
                                }
                            }
                        } else {
                            let pages = self
                                .notification_items
                                .len()
                                .div_ceil(NOTIFICATION_PAGE_SIZE)
                                .max(1);
                            for index in 0..NOTIFICATION_PAGE_SIZE {
                                let row = notification_row(index);
                                if contains(row, self.cursor) {
                                    if let Some(item) = self
                                        .notification_items
                                        .get(self.page * NOTIFICATION_PAGE_SIZE + index)
                                        .cloned()
                                    {
                                        if contains(
                                            notification_remove_button(row),
                                            self.cursor,
                                        ) {
                                            let _ = self.notification_commands.send(
                                                notifications::Command::Remove(item.id),
                                            );
                                        } else if !item.app_id.is_empty() {
                                            let _ = self.notification_commands.send(
                                                notifications::Command::Open {
                                                    id: item.id,
                                                    app_id: item.app_id,
                                                },
                                            );
                                        }
                                    }
                                    break;
                                }
                            }
                            if pages > 1 {
                                let (previous, next) = page_buttons(notification_footer(
                                    self.notification_items.len(),
                                ));
                                if contains(previous, self.cursor) {
                                    self.page = self.page.saturating_sub(1);
                                } else if contains(next, self.cursor) {
                                    self.page = (self.page + 1).min(pages - 1);
                                }
                            }
                        }
                    }
                    Shortcut::Volume
                        if self.status.volume.is_some()
                            && (slider_panel_top()..slider_panel_top() + ROW).contains(&y) =>
                    {
                        self.activate_row(
                            slider_panel_top(),
                            Drag::Master,
                            system_status::Command::ToggleMute,
                        )
                    }
                    Shortcut::Brightness
                        if self.status.brightness.is_some()
                            && row_hover(self.cursor, slider_panel_top()) =>
                    {
                        self.drag = Some(Drag::Brightness)
                    }
                    Shortcut::Mixer => {
                        let footer = quick_mixer_footer(panel.sessions);
                        if panel.pages() > 1 && y >= footer {
                            let (previous, next) = page_buttons(footer);
                            if contains(previous, self.cursor) {
                                self.page = self.page.saturating_sub(1);
                            }
                            if contains(next, self.cursor) {
                                self.page = (self.page + 1).min(panel.pages() - 1);
                            }
                        } else {
                            for index in 0..PAGE_SIZE {
                                let top = quick_mixer_row(index);
                                if (top..top + ROW).contains(&y) {
                                    if let Some(session) = self
                                        .status
                                        .sessions
                                        .get(self.page * PAGE_SIZE + index)
                                    {
                                        let id = session.id.clone();
                                        self.activate_row(
                                            top,
                                            Drag::Session(id.clone()),
                                            system_status::Command::ToggleSession(id),
                                        );
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    Shortcut::Assistants => {
                        for (index, shortcut) in self.shortcuts.assistants().enumerate() {
                            let row = assistant_row(index);
                            if !contains(row, self.cursor) { continue; }
                            let claude = shortcut == Shortcut::Claude;
                            let request_ready = !self.shortcuts.hidden(shortcut) && if claude {
                                self.claude_pending.is_some()
                            } else {
                                self.codex_pending_question.is_some()
                            };
                            if request_ready && !contains(assistant_open_button(row), self.cursor) {
                                self.activate_shortcut(shortcut);
                            } else {
                                self.open_assistant(claude);
                            }
                            break;
                        }
                    }
                    Shortcut::Timer => {
                        if contains(timer_tab(0), self.cursor) {
                            self.timers.mode = timers::Mode::Timer;
                        } else if contains(timer_tab(1), self.cursor) {
                            self.timers.mode = timers::Mode::Stopwatch;
                        } else if self.timers.mode == timers::Mode::Timer
                            && !self.timers.running()
                            && contains(timer_value_rect(), self.cursor)
                        {
                            if self.timer_edit.is_none() {
                                self.timer_edit = Some(String::new());
                            }
                        } else {
                            let buttons = timer_buttons(self.timers.mode);
                            if self.timers.mode == timers::Mode::Timer
                                && contains(buttons[0], self.cursor)
                            {
                                self.timers.adjust_minutes(-1);
                            } else if self.timers.mode == timers::Mode::Timer
                                && contains(buttons[1], self.cursor)
                            {
                                self.timers.adjust_minutes(1);
                            } else if contains(buttons[2], self.cursor) {
                                self.timers.toggle(Instant::now());
                            } else if contains(buttons[3], self.cursor) {
                                self.timers.reset();
                            }
                        }
                    }
                    Shortcut::Music => {
                        self.handle_player_press(player_controls::PlayerLayout::shortcut());
                    }
                    _ => {}
                }
            } else if self.click_more_tools(panel.height()) {
            } else if panel.inline_windows && y >= panel.content_height() {
                if panel.windows_count > 2 && y >= panel.inline_windows_footer() {
                    let (previous, next) = page_buttons(panel.inline_windows_footer());
                    if contains(previous, self.cursor) {
                        self.window_page = self.window_page.saturating_sub(1);
                    }
                    if contains(next, self.cursor) {
                        self.window_page =
                            (self.window_page + 1).min(panel.windows_count.div_ceil(2) - 1);
                    }
                } else {
                    for index in 0..2 {
                        let row = panel.inline_windows_row(index);
                        if contains(row, self.cursor) {
                            if let Some(&hwnd) =
                                self.windows.get(self.window_page * 2 + index)
                            {
                                if valid_target(hwnd, self.hwnd) {
                                    TARGET_WINDOW.store(hwnd as isize, Ordering::Relaxed);
                                    let (minimize, maximize) = inline_window_buttons(row);
                                    if contains(minimize, self.cursor) {
                                        window_action(hwnd, false);
                                    } else if contains(maximize, self.cursor) {
                                        window_action(hwnd, true);
                                    }
                                }
                            }
                            break;
                        }
                    }
                }
            } else if panel.media && self.handle_player_press(player_controls::PlayerLayout::main(panel.base())) {
            } else if panel.master
                && self.status.volume.is_some()
                && (panel.top()..panel.top() + ROW).contains(&y)
            {
                self.activate_row(
                    panel.top(),
                    Drag::Master,
                    system_status::Command::ToggleMute,
                );
            } else if panel.brightness && row_hover(self.cursor, panel.brightness_top()) {
                self.drag = Some(Drag::Brightness);
            } else if panel.mixer_visible && panel.pages() > 1 && y >= panel.footer() {
                let (previous, next) = page_buttons(panel.footer());
                if contains(previous, self.cursor) {
                    self.page = self.page.saturating_sub(1);
                }
                if contains(next, self.cursor) {
                    self.page = (self.page + 1).min(panel.pages() - 1);
                }
            } else if panel.mixer_visible {
                for index in 0..PAGE_SIZE {
                    let top = panel.row(index);
                    if !(top..top + ROW).contains(&y) {
                        continue;
                    }
                    if let Some(session) =
                        self.status.sessions.get(self.page * PAGE_SIZE + index)
                    {
                        let id = session.id.clone();
                        self.activate_row(
                            top,
                            Drag::Session(id.clone()),
                            system_status::Command::ToggleSession(id),
                        );
                    }
                    break;
                }
            }
            if self.drag.is_some() {
                self.set_drag_value(true);
            }
            self.window.as_ref().unwrap().request_redraw();
        }
    }
}
