use super::*;

impl App {
    pub(super) fn start_frame_services(&mut self) {
        // Start background services after the first frame has been presented.
        if let Some(proxy) = self.startup_proxy.take() {
            if !self.updates.is_preview() {
                self.updates.service = Some(updates::Service::start(proxy.clone()));
            }
            if !self.updates.is_preview() && !self.shortcuts.hidden(quick_access::Shortcut::Discord) {
                self.discord_local = Some(discord_local::Observer::start(proxy.clone(), self.search_tx.clone()));
            }
            let (status_rx, commands) = system_status::start(Some(proxy.clone()));
            let (notification_tx, notification_rx, notification_commands) =
                notifications::start(proxy.clone());
            self.notification_tx = notification_tx;
            self.notification_rx = notification_rx;
            self.notification_commands = notification_commands;
            let (lyrics_tx, lyrics_rx) = lyrics::start(proxy.clone());
            self.lyrics_tx = lyrics_tx;
            self.lyrics_rx = lyrics_rx;
            downloads::start(self.download_tx.clone(), proxy.clone());
            self.playback.start(proxy);
            self.status_rx = status_rx;
            self.commands = commands;
            self.meter = Some(audio_meter::Meter::start());
            if self.airplay_autostart && self.airplay.is_none()
                && !self.shortcuts.hidden(quick_access::Shortcut::ScreenMirror)
            {
                self.start_airplay();
            }
        }
    }

    pub(super) fn poll_frame_services(&mut self, now: Instant) -> (bool, bool) {
        self.updates.poll(now);
        if self.updates.advance_preview(now) {
            self.open_update();
        }
        self.focus.update(now);
        self.clock.refresh(&self.font, now);
        if self.expanded && self.quick_view == Some(quick_access::Shortcut::Assistants)
            && self.assistant_status_read.is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1))
        {
            self.assistant_tasks = assistant_status::read();
            self.assistant_status_read = Some(now);
        }
        if self.timers.update(now) && !self.shortcuts.hidden(quick_access::Shortcut::Timer) {
            unsafe {
                MessageBeep(0x40);
            }
        }
        while let Ok(status) = self.status_rx.try_recv() {
            if let Some((request, result)) = &status.app_volume {
                if *request > self.app_volume_seen {
                    self.app_volume_seen = *request;
                    if !self.expanded && !self.shortcuts.hidden(quick_access::Shortcut::Volume) {
                        self.show_app_volume(result.clone(), now);
                    }
                }
            }
            self.status = status;
        }
        while let Ok((path, icon)) = self.file_icon_rx.try_recv() {
            if self.dropped_files.first() == Some(&path) {
                self.file_icon = icon.and_then(file_icon_image);
            }
        }
        if let Some((_, icons)) = &self.volume_icons {
            while let Ok((path, icon)) = icons.try_recv() {
                if let Some(feedback) = self.compact_feedback.as_mut().filter(|feedback| {
                    matches!(&feedback.kind, CompactFeedbackKind::Volume(Ok(value)) if value.path.as_ref() == Some(&path))
                }) {
                    feedback.icon = icon.and_then(file_icon_image);
                }
            }
        }
        let show_download_banners = self.notifications_enabled
            && !self.shortcuts.hidden(quick_access::Shortcut::Files);
        let mut check_window_order = false;
        while let Ok(event) = self.download_rx.try_recv() {
            let path = match event {
                downloads::Event::Progress { active, canceled } => {
                    check_window_order |= !active.is_empty() && self.active_downloads.is_empty();
                    if let Some(feedback) = self.compact_feedback.as_mut().filter(|feedback| {
                        matches!(&feedback.kind, CompactFeedbackKind::Downloading(transfer)
                            if canceled.contains(&transfer.path))
                    }) {
                        let hide_at = if self.reduce { now } else { now + FEEDBACK_OUT };
                        feedback.expires = feedback.expires.min(hide_at);
                    }
                    if self.download_presented.as_ref().is_some_and(|(path, _)| {
                        !active.iter().any(|transfer| transfer.path == *path)
                    }) {
                        self.download_presented = None;
                    }
                    self.active_downloads = active;
                    continue;
                }
                downloads::Event::Completed(path) => path,
                downloads::Event::PhoneFile(path) => {
                    if !self.shortcuts.hidden(quick_access::Shortcut::Files) {
                        if show_download_banners && !(self.expanded && self.quick_view == Some(quick_access::Shortcut::Files)
                            && !self.downloads_view)
                        {
                            self.pending_phone_file = Some(path.clone());
                        }
                        self.add_file_to_shelf(path);
                    }
                    continue;
                }
            };
            check_window_order = true;
            let transitioned = show_download_banners && !self.expanded
                && self.compact_feedback.as_mut().is_some_and(|feedback| feedback.complete_download(&path, now));
            self.recent_downloads.retain(|previous| previous != &path);
            self.recent_downloads.insert(0, path.clone());
            self.recent_downloads.truncate(12);
            if show_download_banners && !transitioned
                && !(self.expanded && self.downloads_view && self.quick_view == Some(quick_access::Shortcut::Files))
            {
                self.pending_downloads.retain(|previous| previous != &path);
                if self.pending_downloads.len() >= 12 {
                    self.pending_downloads.pop_front();
                }
                self.pending_downloads.push_back(path);
            }
        }
        if !show_download_banners {
            self.pending_downloads.clear();
            self.pending_phone_file = None;
        }
        if let Some(feedback) = &mut self.compact_feedback {
            if let CompactFeedbackKind::Downloading(current) = &mut feedback.kind {
                if let Some(transfer) = self.active_downloads.iter().find(|transfer| transfer.path == current.path) {
                    current.bytes = transfer.bytes;
                    // Leave time for the final name to settle after the browser renames the file.
                    feedback.expires = now + Duration::from_secs(3);
                }
            }
        }
        if self.compact_feedback.as_ref().is_some_and(|feedback| {
            now >= feedback.expires || (!show_download_banners && matches!(feedback.kind,
                CompactFeedbackKind::Download(_) | CompactFeedbackKind::Downloading(_) | CompactFeedbackKind::PhoneFile(_)))
        }) {
            self.compact_feedback = None;
        }
        (show_download_banners, check_window_order)
    }

    pub(super) fn poll_search_results(&mut self, now: Instant) {
        while let Ok(event) = self.search_rx.try_recv() {
            let status = match event {
                screen_search::Event::Status(message) => message,
                screen_search::Event::CopyText(text) => {
                    if copy_link(self.hwnd, &text) { "Текст скопирован" } else { "Буфер занят" }.into()
                }
                screen_search::Event::ClearStatus => {
                    self.search_status = None;
                    continue;
                }
            };
            self.search_status = Some((status, now));
        }
        if self
            .search_status
            .as_ref()
            .is_some_and(|(_, started)| now.duration_since(*started) > Duration::from_secs(4))
            && !self.search_busy.load(Ordering::Acquire)
        {
            self.search_status = None;
        }
    }
}
