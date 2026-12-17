use super::*;

impl App {
    pub(super) fn poll_notifications(&mut self, now: Instant, dt: f32) -> (f32, f32, bool) {
        while let Ok(event) = self.notification_rx.try_recv() {
            match event {
                notifications::Event::Item(item) => {
                    if codex_banner_is_already_answered(&item, self.codex_answered_at)
                        || (notifications::is_claude_app(&item.app_id)
                            && self
                                .claude_answered_at
                                .is_some_and(|time| item.created_at <= time))
                    {
                        continue;
                    }
                    if self.notifications_enabled && !self.shortcuts.hidden(quick_access::Shortcut::Notifications) {
                        if self.focus.active() {
                            self.focus.received = self.focus.received.saturating_add(1);
                            continue;
                        }
                        // A new arrival during expansion is queued independently from the retiring banner.
                        if self.notification_retiring {
                            self.clear_notification_banner();
                        }
                        if self.notification.is_none() {
                            self.notification_slide.value = 1.0;
                            self.notification_slide.velocity = 0.0;
                        }
                        self.notification_transition.replace(
                            self.notification.as_ref().map(|(item, _)| item),
                            self.reduce,
                        );
                        if !self.expanded
                            && !self.shortcuts.hidden(quick_access::Shortcut::Codex)
                            && notifications::is_codex_app(&item.app_id)
                        {
                            self.codex_auto_id = Some(item.id);
                            if self
                                .notification_commands
                                .send(notifications::Command::CodexRead { id: item.id })
                                .is_err()
                            {
                                self.codex_auto_id = None;
                            }
                        } else {
                            self.codex_auto_id = None;
                        }
                        self.notification = Some((item, now));
                    }
                }
                notifications::Event::Snapshot(items) => {
                    if self
                        .notification
                        .as_ref()
                        .is_some_and(|(notice, _)| !items.iter().any(|item| item.id == notice.id))
                    {
                        self.clear_notification_banner();
                    }
                    if self
                        .notification_transition
                        .previous
                        .as_ref()
                        .is_some_and(|notice| !items.iter().any(|item| item.id == notice.id))
                    {
                        self.notification_transition.previous = None;
                    }
                    self.notification_items = items;
                    self.notification_loaded = true;
                    if self.quick_view == Some(quick_access::Shortcut::Notifications) {
                        self.page = self.page.min(
                            self.notification_items
                                .len()
                                .div_ceil(NOTIFICATION_PAGE_SIZE)
                                .saturating_sub(1),
                        );
                    }
                }
                notifications::Event::CodexObserved(question) => {
                    self.codex_pending_question = question.clone();
                    if let Some(question) = question {
                        if !self.expanded
                            && !self.shortcuts.hidden(quick_access::Shortcut::Codex)
                            && codex_reply_layout(&self.font, &question).is_some()
                        {
                            self.close_codex_reply();
                            self.codex_reply_id = Some(0);
                            self.codex_question = Some(question);
                            self.quick_view = Some(quick_access::Shortcut::Notifications);
                            self.expanded = true;
                        }
                    }
                }
                notifications::Event::CodexWorkingObserved(working) => {
                    self.codex_working_observed = working;
                }
                notifications::Event::CodexApprovalObserved(pending) => {
                    self.codex_pending_approval = pending;
                    if pending && !self.shortcuts.hidden(quick_access::Shortcut::Codex) {
                        if self.expanded {
                            self.search_status = Some(("Подтверждение в Codex".into(), now));
                        } else {
                            self.show_assistant_status();
                        }
                    }
                }
                notifications::Event::ClaudeHook(request) => {
                    match claude_request_route(
                        self.shortcuts.hidden(quick_access::Shortcut::Claude),
                        codex_reply_layout(&self.font, &request.question).is_some(),
                        self.expanded,
                        self.claude_pending.is_some(),
                    ) {
                        AssistantRequestRoute::Show => self.present_claude_request(request),
                        AssistantRequestRoute::Queue => {
                            self.claude_pending = Some((request, now));
                            self.search_status = Some(("Запрос Claude".into(), now));
                        }
                        AssistantRequestRoute::Return => {
                            let _ = request.reply.send(None);
                        }
                    }
                }
                notifications::Event::CodexQuestion { id, result } => {
                    if self.codex_auto_id == Some(id) {
                        self.codex_auto_id = None;
                        if !self.expanded
                            && self
                                .notification
                                .as_ref()
                                .is_some_and(|(item, _)| item.id == id)
                        {
                            if let Ok(question) = &result {
                                if codex_reply_layout(&self.font, question).is_some() {
                                    self.close_codex_reply();
                                    self.codex_reply_id = Some(id);
                                    self.codex_question = Some(question.clone());
                                    self.quick_view = Some(quick_access::Shortcut::Notifications);
                                    self.expanded = true;
                                }
                            }
                        }
                    }
                    if self.codex_reply_id == Some(id)
                        && !self.claude_reply_active
                        && self.quick_view == Some(quick_access::Shortcut::Notifications)
                    {
                        self.codex_reply_busy = false;
                        let open_on_missing = std::mem::take(&mut self.codex_open_on_missing);
                        match result {
                            Ok(question) if codex_reply_layout(&self.font, &question).is_some() => {
                                self.codex_question = Some(question)
                            }
                            Ok(_) => {
                                self.close_codex_reply();
                                if open_on_missing {
                                    self.quick_view = None;
                                    self.open_assistant(false);
                                } else {
                                    self.search_status =
                                        Some(("Открой полный вопрос в Codex".into(), now));
                                }
                            }
                            Err(error) => {
                                self.close_codex_reply();
                                if open_on_missing {
                                    self.quick_view = None;
                                    self.open_assistant(false);
                                } else {
                                    self.search_status = Some((error.into(), now));
                                }
                            }
                        }
                    }
                }
                notifications::Event::CodexAnswer { id, result } => {
                    if result.is_ok() && id != 0 {
                        let _ = self
                            .notification_commands
                            .send(notifications::Command::Remove(id));
                    }
                    if self.codex_reply_id == Some(id) && !self.claude_reply_active {
                        match result {
                            Ok(()) => {
                                let answered_at = windows_timestamp_now();
                                self.codex_answered_at = Some(answered_at);
                                let banner_is_answered =
                                    self.notification.as_ref().is_some_and(|(notice, _)| {
                                        (id != 0 && notice.id == id)
                                            || codex_banner_is_already_answered(
                                                notice,
                                                Some(answered_at),
                                            )
                                            || (id == 0
                                                && self.codex_question.as_ref().is_some_and(|q| {
                                                    notice_matches_codex_question(
                                                        notice,
                                                        &q.question,
                                                    )
                                                }))
                                    });
                                if banner_is_answered {
                                    self.clear_notification_banner();
                                }
                                // Keep the reply visible during the closing animation.
                                self.expanded = false;
                                self.codex_editing = false;
                                self.search_status = Some(("Ответ отправлен".into(), now));
                            }
                            Err(error) => {
                                self.codex_reply_busy = false;
                                self.search_status = Some((error.into(), now));
                            }
                        }
                    }
                }
                notifications::Event::ClearFinished(cleared) => {
                    self.notification_clear_pending = false;
                    if !cleared {
                        self.search_status = Some(("Не удалось очистить уведомления".into(), now));
                    }
                }
                notifications::Event::Error(message) => {
                    self.search_status = Some((message, now));
                }
                notifications::Event::Access(allowed) => {
                    self.notification_access = Some(allowed);
                    if !allowed {
                        self.notification_items.clear();
                        self.notification_loaded = false;
                    }
                }
            }
        }
        if self
            .claude_pending
            .as_ref()
            .is_some_and(|(_, started)| now.duration_since(*started) >= Duration::from_secs(50))
        {
            if let Some((request, _)) = self.claude_pending.take() {
                let _ = request.reply.send(None);
            }
        }
        if !self.expanded && self.opening.value == 0.0 && self.codex_reply_id.is_none()
            && !self.shortcuts.hidden(quick_access::Shortcut::Claude)
        {
            if let Some((request, _)) = self.claude_pending.take() {
                self.present_claude_request(request);
            }
        }
        // Notifications visible on the current page of the open centre are already read.
        if self.expanded
            && self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_none()
            && self.notification.as_ref().is_some_and(|(notice, _)| {
                self.notification_items
                    .iter()
                    .skip(self.page * NOTIFICATION_PAGE_SIZE)
                    .take(NOTIFICATION_PAGE_SIZE)
                    .any(|item| item.id == notice.id)
            })
        {
            self.clear_notification_banner();
        }
        if !self.notification_retiring && retire_notification_on_open(
            self.notification_was_expanded,
            self.expanded,
            self.notification.is_some(),
            self.notification_slide.value,
        ) {
            self.notification_retiring = true;
            self.notification_retire_fade.value = 1.0;
            self.notification_retire_fade.velocity = 0.0;
            self.notification_slide.velocity = 0.0;
        }
        self.notification_was_expanded = self.expanded;
        if self.notification_retiring {
            self.notification_retire_fade
                .step(0.0, dt, 22.0, self.reduce);
            if self.notification_retire_fade.value == 0.0 {
                self.clear_notification_banner();
            }
        }
        if self.expanded && !self.notification_retiring {
            if let Some((_, started)) = &mut self.notification {
                *started = now;
            }
        }
        let notice_target = if !self.expanded && !self.notification_retiring
            && self
                .notification
                .as_ref()
                .is_some_and(|(_, start)| now.duration_since(*start) < Duration::from_secs(6))
        {
            1.0
        } else {
            0.0
        };
        self.notification_visibility
            .step(notice_target, dt, 11.5, self.reduce);
        let slide_target = if self.expanded {
            self.notification_slide.value
        } else if notice_target > 0.0 {
            0.0
        } else {
            -1.0
        };
        if self.notification.is_some() && !self.expanded && !self.notification_retiring {
            let slide_speed = if slide_target < 0.0 { 6.5 } else { 11.5 };
            self.notification_slide
                .step(slide_target, dt, slide_speed, self.reduce);
        }
        let notification_transition_moving = self.notification_transition.step(dt, self.reduce);
        if !self.expanded
            && notice_target == 0.0
            && self.notification_visibility.value == 0.0
            && self.notification_slide.value == -1.0
        {
            self.notification = None;
            self.notification_transition.previous = None;
        }
        (notice_target, slide_target, notification_transition_moving)
    }
}
