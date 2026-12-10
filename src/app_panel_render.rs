use super::*;

pub(super) struct PanelFrame<'a> {
    pub now: Instant,
    pub progress: f32,
    pub rect: Rect,
    pub shape: RRect,
    pub palette: Palette,
    pub panel: &'a Panel,
    pub shortcut_layout: &'a [(quick_access::Shortcut, Rect)],
    pub extra_rows_height: f32,
}

impl App {
    pub(super) fn panel_warm_deadline(&self) -> Option<Instant> {
        if self.startup_proxy.is_some() || self.reduce || self.expanded || self.hovered
            || self.file_hover || self.moving || self.opening.value > 0.0 || self.updates.open
        {
            return None;
        }
        self.gpu.as_ref()?.panel_warm_at()
    }

    pub(super) fn warm_gpu_panel_if_idle(&mut self, now: Instant) -> bool {
        if !self.panel_warm_deadline().is_some_and(|deadline| now >= deadline) {
            return false;
        }
        let Some(mut gpu) = self.gpu.take() else { return false };
        let buttons = std::mem::take(&mut self.buttons);
        let hover = std::mem::take(&mut self.hover_regions);
        self.hover_regions.begin_frame((-1000.0, -1000.0));
        let panel = self.panel();
        let (shortcut_layout, extra_rows_height) = self.shortcut_layout();
        let scale = self.display.scale;
        gpu.warm_panel(|canvas| {
            canvas.clear(Color::TRANSPARENT);
            canvas.save();
            canvas.scale((scale, scale));
            let mut opening = Motion::default();
            for frame in 0..=17 {
                opening.step(1.0, 1.0 / 60.0, 22.0, false);
                let progress = if frame == 17 { 1.0 } else { opening.value };
                if progress <= 0.20 { continue; }
                let width = 240.0 + 160.0 * progress;
                let height = 46.0 + (panel.height() - 46.0) * progress;
                let rect = Rect::from_xywh((W as f32 - width) / 2.0, 0.0, width, height);
                let radius = 23.0 + 7.0 * progress;
                let shape = RRect::new_rect_xy(rect, radius, radius);
                app_frame::draw_island_shell(canvas, shape, rect, radius, 20, false);
                let title = &self.clock.text;
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(Color::WHITE);
                canvas.draw_str(title, ((W as f32 - self.clock.width) / 2.0, 29.0), &self.font, &paint);
                self.draw_expanded_panel(canvas, PanelFrame {
                    now, progress, rect, shape, palette: Palette::NEUTRAL, panel: &panel,
                    shortcut_layout: &shortcut_layout, extra_rows_height,
                });
            }
            canvas.restore();
        });
        self.hover_regions = hover;
        self.buttons = buttons;
        self.gpu = Some(gpu);
        true
    }

    pub(super) fn draw_expanded_panel(&mut self, canvas: &skia_safe::Canvas, frame: PanelFrame<'_>) {
        let PanelFrame { now, progress, rect, shape, palette, panel, shortcut_layout, extra_rows_height } = frame;
        let assistant_enabled = [quick_access::Shortcut::Codex, quick_access::Shortcut::Claude]
            .map(|shortcut| !self.shortcuts.hidden(shortcut));
        let assistant_panel_statuses = std::array::from_fn::<_, 2, _>(|index| {
            assistant_enabled[index].then(|| self.assistant_state(index == 1)).flatten()
        });
        let assistant_panel_requests = std::array::from_fn::<_, 2, _>(|index| {
            assistant_enabled[index] && self.assistant_has_request(index == 1)
        });
        let assistant_replyable = [
            assistant_enabled[0] && self.codex_pending_question.is_some(),
            assistant_enabled[1] && self.claude_pending.is_some(),
        ];
        let assistant_hub_pending = assistant_panel_requests.into_iter().any(|pending| pending);
        let master_level = self.level(&Drag::Master, self.status.volume.map(|v| v.0));
        let brightness_level = self.level(&Drag::Brightness, self.status.brightness);
        let preview = self.preview.as_ref();
        let reveal = ((progress - 0.20) / 0.72).clamp(0.0, 1.0);
        let alpha = (255.0 * reveal * reveal * (3.0 - 2.0 * reveal)) as u8;
        let mut label = self.font.clone();
        label.set_size(12.0);
        let mut body = self.font.clone();
        body.set_size(14.0);
        canvas.save();
        canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
        canvas.translate((0.0, 8.0 * (1.0 - reveal)));
        let text_secondary = Color::from_argb(alpha, 165, 173, 188);
        let update_alpha = (f32::from(alpha) * smooth_unit(
            ((LEFT - rect.left).min(rect.right - RIGHT) - 5.0) / 11.0,
        )) as u8;
        let header_button = if self.updates.open {
            updates_ui::back_button()
        } else if self.quick_view == Some(quick_access::Shortcut::Timer) {
            button_rect(336.0, 7.0)
        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_some()
        {
            button_rect(CODEX_RIGHT - BUTTON_SIZE, 7.0)
        } else {
            settings_button()
        };
        keycap(
            canvas,
            header_button,
            if self.settings || self.updates.open {
                Icon::Previous
            } else if self.codex_reply_id.is_some()
                && self.quick_view == Some(quick_access::Shortcut::Notifications)
            {
                if self.claude_reply_active {
                    Icon::Claude
                } else {
                    Icon::Codex
                }
            } else {
                Icon::Settings
            },
            if self.updates.open { update_alpha } else { alpha },
            self.hover_regions.hit(header_button),
            &mut self.buttons,
        );
        let windows_control = if self.quick_view == Some(quick_access::Shortcut::Timer) {
            button_rect(112.0, 7.0)
        } else if self.quick_view == Some(quick_access::Shortcut::Notifications)
            && self.codex_reply_id.is_some()
        {
            button_rect(CODEX_LEFT, 7.0)
        } else {
            windows_button()
        };
        if !self.settings
            && !self.devices_view
            && (self.windows_view || self.quick_view.is_some())
        {
            keycap(
                canvas,
                windows_control,
                Icon::Previous,
                alpha,
                self.hover_regions.hit(windows_control),
                &mut self.buttons,
            );
        }
        if self.devices_view {
            let button = devices_button();
            keycap(
                canvas,
                button,
                Icon::Previous,
                alpha,
                self.hover_regions.hit(button),
                &mut self.buttons,
            );
        }
        if self.updates.open {
            self.updates.draw_panel(canvas, &body, &label, update_alpha, now, self.reduce, &mut self.hover_regions, &mut self.buttons);
        } else if self.devices_view {
            let rect = microphone_button();
            let available = self.status.microphone_muted.is_some();
            let muted = self.status.microphone_muted.unwrap_or(true);
            keycap(
                canvas,
                rect,
                if muted {
                    Icon::MicrophoneMuted
                } else {
                    Icon::Microphone
                },
                if available { alpha } else { alpha / 3 },
                available && self.hover_regions.hit(rect),
                &mut self.buttons,
            );
            if self.status.microphone_active == Some(true) {
                let mut p = Paint::default();
                p.set_anti_alias(true);
                p.set_color(Color::from_argb(alpha, 255, 172, 84));
                canvas.draw_circle((rect.right - 4.0, rect.top + 4.0), 2.5, &p);
            }
            if self.status.camera_active == Some(true) {
                let mut p = Paint::default();
                p.set_anti_alias(true);
                p.set_color(Color::from_argb(alpha, 117, 225, 157));
                canvas.draw_circle((rect.right + 16.0, rect.top + 16.0), 2.5, &p);
                draw_label(
                    canvas,
                    &label,
                    "Камера",
                    rect.right + 24.0,
                    rect.top + 20.0,
                    text_secondary,
                );
            }
            let outputs = self.status.outputs.as_deref().unwrap_or(&[]);
            let inputs = self.status.inputs.as_deref().unwrap_or(&[]);
            for (title, devices, page, top, available) in [
                (
                    "Вывод",
                    outputs,
                    self.output_page,
                    device_output_top(),
                    self.status.outputs.is_some(),
                ),
                (
                    "Ввод",
                    inputs,
                    self.input_page,
                    device_input_top(outputs.len()),
                    self.status.inputs.is_some(),
                ),
            ] {
                let pages = device_pages(devices.len());
                let caption = if pages > 1 {
                    format!("{}  ·  {} / {}", title, page + 1, pages)
                } else {
                    title.to_owned()
                };
                draw_label(canvas, &label, &caption, LEFT, top - 12.0, text_secondary);
                if pages > 1 {
                    let (previous, next) = device_nav(top);
                    let can_back = page > 0;
                    let can_next = page + 1 < pages;
                    keycap(
                        canvas,
                        previous,
                        Icon::Previous,
                        if can_back { alpha } else { alpha / 3 },
                        can_back && self.hover_regions.hit(previous),
                        &mut self.buttons,
                    );
                    keycap(
                        canvas,
                        next,
                        Icon::Next,
                        if can_next { alpha } else { alpha / 3 },
                        can_next && self.hover_regions.hit(next),
                        &mut self.buttons,
                    );
                }
                if devices.is_empty() {
                    draw_label(
                        canvas,
                        &body,
                        if available {
                            "Нет устройств"
                        } else {
                            "Не удалось получить устройства"
                        },
                        LEFT,
                        top + 21.0,
                        text_secondary,
                    );
                }
                for (index, device) in devices
                    .iter()
                    .skip(page * DEVICE_PAGE_SIZE)
                    .take(DEVICE_PAGE_SIZE)
                    .enumerate()
                {
                    let row = device_row(top, index);
                    begin_list_row(
                        canvas,
                        row,
                        alpha,
                        self.hover_regions.hit(row),
                        device.selected,
                        &mut self.buttons,
                    );
                    let name = fit_label(&body, &device.name, row.width() - 52.0);
                    draw_label(
                        canvas,
                        &body,
                        &name,
                        row.left + 12.0,
                        row.top + 21.0,
                        Color::from_argb(alpha, 235, 238, 245),
                    );
                    if device.selected {
                        let mark =
                            Rect::from_xywh(row.right - 32.0, row.top, 24.0, row.height());
                        draw_button_icon(canvas, mark, Icon::Check, alpha, 0.85);
                    }
                    canvas.restore();
                }
            }
            if let Some(error) = &self.status.device_error {
                let error = fit_label(&label, error, RIGHT - LEFT);
                draw_label(
                    canvas,
                    &label,
                    &error,
                    LEFT,
                    devices_height(outputs.len(), inputs.len(), true) - PANEL_BOTTOM_PAD,
                    Color::from_argb(alpha, 255, 155, 145),
                );
            }
        } else if self.windows_view {
            let target = target_window(self.hwnd);
            let title = fit_label(&body, &target_title(target), window_minimize_button().left - LEFT - CONTROL_GAP);
            draw_label(
                canvas,
                &label,
                "Окно",
                LEFT,
                PANEL_TOP + 13.0,
                text_secondary,
            );
            draw_label(
                canvas,
                &body,
                &title,
                LEFT,
                PANEL_TOP + 36.0,
                Color::from_argb(alpha, 235, 238, 245),
            );
            let style = if target.is_null() {
                0
            } else {
                unsafe { GetWindowLongPtrW(target, -16) as u32 }
            };
            let minimized = !target.is_null() && unsafe { IsIconic(target) != 0 };
            let maximized = !target.is_null() && unsafe { IsZoomed(target) != 0 };
            let can_min = !minimized && style & 0x00020000 != 0;
            let can_max = minimized || maximized || style & 0x00010000 != 0;
            for (rect, icon, enabled) in [
                (window_minimize_button(), Icon::Minimize, can_min),
                (
                    window_maximize_button(),
                    if minimized || maximized {
                        Icon::Restore
                    } else {
                        Icon::Maximize
                    },
                    can_max,
                ),
            ] {
                keycap(
                    canvas,
                    rect,
                    icon,
                    if enabled { alpha } else { alpha / 3 },
                    enabled && self.hover_regions.hit(rect),
                    &mut self.buttons,
                );
            }
            for (index, &hwnd) in self
                .windows
                .iter()
                .skip(self.window_page * WINDOW_PAGE_SIZE)
                .take(WINDOW_PAGE_SIZE)
                .enumerate()
            {
                let row = window_list_row(index);
                let selected = hwnd == target;
                let hovered = self.hover_regions.hit(row);
                begin_list_row(canvas, row, alpha, hovered, selected, &mut self.buttons);
                let title = fit_label(&body, &target_title(hwnd), row.width() - 24.0);
                draw_label(
                    canvas,
                    &body,
                    &title,
                    row.left + 12.0,
                    row.top + 21.0,
                    Color::from_argb(alpha, 235, 238, 245),
                );
                canvas.restore();
            }
            if self.windows.is_empty() {
                draw_label(
                    canvas,
                    &label,
                    "Нет окон",
                    LEFT,
                    window_list_top() + 21.0,
                    text_secondary,
                );
            }
            if self.windows.len() > WINDOW_PAGE_SIZE {
                let footer = window_list_footer(self.windows.len());
                let (previous, next) = page_buttons(footer);
                let pages = self.windows.len().div_ceil(WINDOW_PAGE_SIZE);
                let can_back = self.window_page > 0;
                let can_next = self.window_page + 1 < pages;
                keycap(
                    canvas,
                    previous,
                    Icon::Previous,
                    if can_back { alpha } else { alpha / 3 },
                    can_back && self.hover_regions.hit(previous),
                    &mut self.buttons,
                );
                keycap(
                    canvas,
                    next,
                    Icon::Next,
                    if can_next { alpha } else { alpha / 3 },
                    can_next && self.hover_regions.hit(next),
                    &mut self.buttons,
                );
                let text = format!("{} / {}", self.window_page + 1, pages);
                let (w, _) = label.measure_str(&text, None);
                draw_label(
                    canvas,
                    &label,
                    &text,
                    240.0 - w / 2.0,
                    footer + FOOTER_GAP + 20.0,
                    text_secondary,
                );
            }
        } else if let Some(view) = self.quick_view {
            use quick_access::Shortcut;
            if view != Shortcut::Timer && !(view == Shortcut::Discord && self.discord_call.is_some() && !self.discord_admin_view) {
                let discord_title = if view == Shortcut::Discord {
                    let channel = self.discord_call.as_ref().filter(|_| !self.discord_admin_view).map(|call| call.channel.as_str())
                        .or_else(|| self.discord_snapshot.as_ref().filter(|snapshot| snapshot.ready)
                            .map(|snapshot| snapshot.channel.as_str())).unwrap_or("Discord");
                    fit_label(&label, channel, trailing_button(RIGHT, PANEL_TOP, 1).left - LEFT - CONTROL_GAP)
                } else {
                    String::new()
                };
                draw_label(
                    canvas,
                    &label,
                    if view == quick_access::Shortcut::Notifications
                        && self.codex_reply_id.is_some()
                    {
                        if self.claude_reply_active {
                            "Запрос Claude"
                        } else {
                            "Текущий вопрос Codex"
                        }
                    } else if view == Shortcut::Discord {
                        &discord_title
                    } else if view == Shortcut::Files && self.downloads_view {
                        "Загрузки"
                    } else {
                        view.label()
                    },
                    if view == Shortcut::Notifications && self.codex_reply_id.is_some() {
                        CODEX_LEFT
                    } else {
                        LEFT
                    },
                    if matches!(view, Shortcut::Files | Shortcut::ScreenMirror | Shortcut::Discord | Shortcut::Assistants)
                        || (view == Shortcut::Notifications && self.codex_reply_id.is_none())
                    {
                        PANEL_TOP + 21.0
                    } else {
                        PANEL_TOP + 12.0
                    },
                    text_secondary,
                );
            }
            if view == Shortcut::Files {
                let tab = downloads_tab_button();
                let icon = if self.downloads_view { Icon::Files } else { Icon::Download };
                keycap(canvas, tab, icon, alpha, self.hover_regions.hit(tab), &mut self.buttons);
            }
            match view {
                Shortcut::ScreenTranslate => {
                    for (_, rect, name) in translation_buttons() {
                        begin_button(canvas, rect, alpha, self.hover_regions.hit(rect),
                            false, &mut self.buttons);
                        let width = text_fallback::width(&label, name);
                        draw_label(canvas, &label, name, rect.center_x() - width / 2.0,
                            rect.center_y() + 4.0, Color::from_argb(alpha, 235, 238, 245));
                        canvas.restore();
                    }
                }
                Shortcut::Discord if self.discord_call.is_some() && !self.discord_admin_view => {
                    if let Some(call) = &self.discord_call {
                        Self::draw_discord_call(canvas, call, &label, alpha, self.page,
                            self.discord_bot_available, &mut self.hover_regions, &mut self.buttons);
                    }
                }
                Shortcut::Discord => {
                    for (rect, icon) in [
                        (trailing_button(RIGHT, PANEL_TOP, 1), if self.discord_call.is_some() { Icon::Discord } else { Icon::ScreenMirror }),
                        (trailing_button(RIGHT, PANEL_TOP, 0), Icon::OpenExternal),
                    ] {
                        keycap(canvas, rect, icon, alpha, self.hover_regions.hit(rect), &mut self.buttons);
                    }
                    let snapshot = self.discord_snapshot.as_ref();
                    let members = snapshot.map_or([].as_slice(), |snapshot| snapshot.members.as_slice());
                    let pages = members.len().div_ceil(4).max(1);
                    let page = self.page.min(pages - 1);
                    let primary = Color::from_argb(alpha, 235, 238, 245);
                    if members.is_empty() {
                        let status = snapshot.map_or("Звонок не обнаружен", |snapshot| {
                            if snapshot.ready && snapshot.status.is_empty() { "В канале никого нет" } else { snapshot.status }
                        });
                        draw_label(canvas, &body, status, LEFT, discord_row(0).center_y() + 5.0, text_secondary);
                    }
                    for (index, member) in members.iter().skip(page * 4).take(4).enumerate() {
                        let row = discord_row(index);
                        let mute = discord_row_button(row.right, row.top, 1);
                        let disconnect = discord_row_button(row.right, row.top, 0);
                        let confirm = self.discord_disconnect.as_ref().is_some_and(|(id, at)| {
                            id == &member.id && at.elapsed() < Duration::from_secs(8)
                        });
                        let name = if confirm {
                            format!("Отключить {}?", member.name)
                        } else if member.streaming {
                            format!("{} · В эфире", member.name)
                        } else {
                            member.name.clone()
                        };
                        let name = fit_label(&body, &name, mute.left - LEFT - CONTROL_GAP);
                        draw_label(canvas, &body, &name, LEFT, row.center_y() + 5.0, primary);
                        keycap(canvas, mute, if member.muted { Icon::MicrophoneMuted } else { Icon::Microphone },
                            alpha, self.hover_regions.hit(mute), &mut self.buttons);
                        keycap(canvas, disconnect, if confirm { Icon::Check } else { Icon::Close },
                            alpha, self.hover_regions.hit(disconnect), &mut self.buttons);
                    }
                    if pages > 1 {
                        let (previous, next) = discord_page_buttons();
                        keycap(canvas, previous, Icon::Previous, if page > 0 { alpha } else { alpha / 3 },
                            self.hover_regions.hit(previous), &mut self.buttons);
                        keycap(canvas, next, Icon::Next, if page + 1 < pages { alpha } else { alpha / 3 },
                            self.hover_regions.hit(next), &mut self.buttons);
                    }
                }
                Shortcut::ScreenMirror => {
                    let power = airplay_power_button();
                    let icon = if self.airplay.is_some() { Icon::Close } else { Icon::Play };
                    keycap(canvas, power, icon, alpha, self.hover_regions.hit(power), &mut self.buttons);
                    if let Some(receiver) = self.airplay.as_ref().filter(|receiver| receiver.ready()) {
                        let connected = self.mirror_observer.as_ref()
                            .is_some_and(airplay_window::Observer::showing_video);
                        let primary = Color::from_argb(alpha, 235, 238, 245);
                        if connected {
                            draw_label(canvas, &body, "Экран подключён", LEFT, TOOLBAR_LIST_TOP + 21.0, primary);
                        } else {
                            draw_label(canvas, &body, receiver.discovery_name(), LEFT, TOOLBAR_LIST_TOP + 15.0, primary);
                            draw_label(canvas, &label, "iPhone или iPad → Повтор экрана",
                                LEFT, TOOLBAR_LIST_TOP + 34.0, text_secondary);
                            let pin = Rect::from_xywh(RIGHT - 73.0, TOOLBAR_LIST_TOP + 1.0, 73.0, 36.0);
                            rounded(canvas, pin, 10.0, Color::from_argb(alpha, 25, 27, 33));
                            let digits = format!("{:04}", receiver.pin());
                            let width = self.font.measure_str(&digits, None).0;
                            draw_label(canvas, &self.font, &digits, pin.center_x() - width / 2.0,
                                pin.top + 24.0, primary);
                        }
                    } else {
                        let status = if self.airplay.is_some() {
                            "Запуск AirPlay…"
                        } else {
                            self.airplay_error.unwrap_or("AirPlay выключен")
                        };
                        draw_label(canvas, &body, status, LEFT, TOOLBAR_LIST_TOP + 21.0, text_secondary);
                    }
                    let row = airplay_autostart_row();
                    draw_label(canvas, &label, "Запускать с островком", row.left, row.top + 21.0, text_secondary);
                    keycap(canvas, trailing_button(row.right, row.top, 0),
                        if self.airplay_autostart { Icon::Check } else { Icon::Minus }, alpha,
                        self.hover_regions.hit(row), &mut self.buttons);
                }
                Shortcut::Clipboard | Shortcut::Files => {
                    let labels: Vec<String> = if view == Shortcut::Clipboard {
                        self.clipboard_history.lock().map(|history| {
                            history.entries.iter().map(|value| {
                                value.lines().next().unwrap_or("").chars().take(160).collect()
                            }).collect()
                        }).unwrap_or_default()
                    } else {
                        let paths = if self.downloads_view { &self.recent_downloads } else { &self.dropped_files };
                        paths.iter().map(|path| filename(path).into_owned()).collect()
                    };
                    if labels.is_empty() {
                        let text = if view == Shortcut::Clipboard { "Пусто" }
                            else if self.downloads_view { "Нет новых загрузок" }
                            else { "Перетащи файлы на островок" };
                        draw_label(canvas, &body, text, LEFT, TOOLBAR_LIST_TOP + 21.0, text_secondary);
                    }
                    let pages = labels.len().div_ceil(4).max(1);
                    let page = self.page.min(pages - 1);
                    for (i, text) in labels.iter().skip(page * 4).take(4).enumerate() {
                        let row = shelf_row(i);
                        let hovered = self.hover_regions.hit(row);
                        rounded(canvas, row, 9.0, Color::from_argb(if hovered { alpha / 5 } else { alpha / 12 }, 190, 190, 195));
                        let first_action = match (view, self.downloads_view) {
                            (Shortcut::Files, false) => 2,
                            (Shortcut::Files, true) => 1,
                            _ => 0,
                        };
                        let width = trailing_button(row.right, row.top, first_action).left
                            - (row.left + 10.0) - CONTROL_GAP;
                        let name = fit_label(&body, text, width);
                        draw_label(canvas, &body, &name, row.left + 10.0, row.top + 21.0, Color::from_argb(alpha, 235, 238, 245));
                        if view == Shortcut::Files && self.downloads_view {
                            let (open, reveal) = download_actions(row);
                            keycap(canvas, open, Icon::OpenExternal, alpha, self.hover_regions.hit(open), &mut self.buttons);
                            keycap(canvas, reveal, Icon::Files, alpha, self.hover_regions.hit(reveal), &mut self.buttons);
                        } else {
                            if view == Shortcut::Files {
                                let path = trailing_button(row.right, row.top, 2);
                                keycap(canvas, path, Icon::CopyPath, alpha, self.hover_regions.hit(path), &mut self.buttons);
                                let copy = trailing_button(row.right, row.top, 1);
                                keycap(canvas, copy, Icon::Clipboard, alpha, self.hover_regions.hit(copy), &mut self.buttons);
                            }
                            let remove = trailing_button(row.right, row.top, 0);
                            keycap(canvas, remove, Icon::Close, alpha, self.hover_regions.hit(remove), &mut self.buttons);
                        }
                    }
                    if pages > 1 {
                        let (previous, next) = page_buttons(shelf_footer(labels.len()));
                        keycap(canvas, previous, Icon::Previous, if page > 0 { alpha } else { alpha / 3 }, page > 0 && self.hover_regions.hit(previous), &mut self.buttons);
                        keycap(canvas, next, Icon::Next, if page + 1 < pages { alpha } else { alpha / 3 }, page + 1 < pages && self.hover_regions.hit(next), &mut self.buttons);
                    }
                }
                Shortcut::Notifications => {
                    if self.codex_reply_id.is_some() {
                        if let Some(question) = &self.codex_question {
                            if let Some(layout) = codex_reply_layout(&self.font, question) {
                                for (index, line) in layout.question_lines.iter().enumerate() {
                                    draw_label(
                                        canvas,
                                        &body,
                                        line,
                                        CODEX_LEFT,
                                        PANEL_TOP + 43.0 + index as f32 * 18.0,
                                        Color::from_argb(alpha, 235, 238, 245),
                                    );
                                }
                                for (index, (_, lines)) in layout.options.iter().enumerate() {
                                    let rect = codex_option_rect(&layout, index);
                                    begin_button(
                                        canvas,
                                        rect,
                                        alpha,
                                        !self.codex_reply_busy && self.hover_regions.hit(rect),
                                        self.codex_choice == Some(index),
                                        &mut self.buttons,
                                    );
                                    for (line_index, line) in lines.iter().enumerate() {
                                        draw_label(
                                            canvas,
                                            &label,
                                            line,
                                            rect.left + 12.0,
                                            rect.top + 21.0 + line_index as f32 * 16.0,
                                            Color::from_argb(alpha, 235, 238, 245),
                                        );
                                    }
                                    canvas.restore();
                                }
                                if let Some(input) = layout.input {
                                    begin_list_row(
                                        canvas,
                                        input,
                                        alpha,
                                        !self.codex_reply_busy && self.hover_regions.hit(input),
                                        self.codex_editing,
                                        &mut self.buttons,
                                    );
                                    if self.codex_input.is_empty() {
                                        draw_label(
                                            canvas,
                                            &label,
                                            "Свой ответ",
                                            input.left + 10.0,
                                            input.top + 21.0,
                                            text_secondary,
                                        );
                                    } else if let Some(lines) = wrap_reply_input(
                                        &label,
                                        &self.codex_input,
                                        input.width() - 20.0,
                                        3,
                                    ) {
                                        for (index, line) in lines.iter().enumerate() {
                                            draw_label(
                                                canvas,
                                                &label,
                                                line,
                                                input.left + 10.0,
                                                input.top + 17.0 + index as f32 * 16.0,
                                                Color::from_argb(alpha, 235, 238, 245),
                                            );
                                        }
                                    }
                                    canvas.restore();
                                }
                                let enabled = !self.codex_reply_busy
                                    && (self.codex_choice.is_some()
                                        || !self.codex_input.trim().is_empty());
                                keycap(
                                    canvas,
                                    layout.send,
                                    Icon::Send,
                                    if enabled { alpha } else { alpha / 3 },
                                    enabled && self.hover_regions.hit(layout.send),
                                    &mut self.buttons,
                                );
                            }
                        } else {
                            draw_label(
                                canvas,
                                &body,
                                "Поиск вопроса Codex…",
                                CODEX_LEFT,
                                PANEL_TOP + 54.0,
                                text_secondary,
                            );
                        }
                    } else {
                        let focus = notification_focus_button();
                        begin_button(canvas, focus, alpha, self.hover_regions.hit(focus),
                            self.focus.active() || self.focus_options_open, &mut self.buttons);
                        draw_button_icon(canvas, focus, Icon::NotificationsOff, alpha, 1.0);
                        canvas.restore();

                        if self.focus_options_open {
                            let color = Color::from_argb(alpha, 235, 238, 245);
                            if let Some(value) = self.focus.display(now) {
                                let rect = notification_focus_preset(0);
                                let width = text_fallback::width(&label, &value);
                                draw_label(canvas, &label, &value, rect.center_x() - width / 2.0, rect.top + 18.0, color);
                                let rect = notification_focus_preset(1);
                                begin_list_row(canvas, rect, alpha, self.hover_regions.hit(rect), false, &mut self.buttons);
                                draw_button_icon(canvas, rect, Icon::Close, alpha, 0.85);
                                canvas.restore();
                            } else {
                                for (index, minutes) in ["25 мин", "50 мин"].into_iter().enumerate() {
                                    let rect = notification_focus_preset(index);
                                    begin_list_row(canvas, rect, alpha, self.hover_regions.hit(rect), false, &mut self.buttons);
                                    let width = text_fallback::width(&label, minutes);
                                    draw_label(canvas, &label, minutes, rect.center_x() - width / 2.0, rect.top + 18.0, color);
                                    canvas.restore();
                                }
                            }
                        }

                        if self.notification_access == Some(true) && !self.notification_items.is_empty() {
                            let rect = notification_clear_button();
                            let enabled = !self.notification_clear_pending;
                            keycap(
                                canvas, rect, Icon::Trash,
                                if enabled { alpha } else { alpha / 3 },
                                enabled && self.hover_regions.hit(rect),
                                &mut self.buttons,
                            );
                        }
                        if self.notification_items.is_empty() {
                            let text = match self.notification_access {
                                Some(false) => "Нет доступа к уведомлениям",
                                None => "Подключение…",
                                Some(true) if !self.notification_loaded => "Загрузка…",
                                Some(true) => "Нет уведомлений",
                            };
                            draw_label(
                                canvas,
                                &body,
                                text,
                                LEFT,
                                notification_row(0).top + 24.0,
                                text_secondary,
                            );
                        }
                        for (index, item) in self
                            .notification_items
                            .iter()
                            .skip(self.page * NOTIFICATION_PAGE_SIZE)
                            .take(NOTIFICATION_PAGE_SIZE)
                            .enumerate()
                        {
                            let row = notification_row(index);
                            let remove = notification_remove_button(row);
                            let is_codex = notifications::is_codex_app(&item.app_id);
                            let is_claude = notifications::is_claude_app(&item.app_id);
                            let open_area =
                                Rect::from_ltrb(row.left, row.top, remove.left, row.bottom);
                            begin_list_row(
                                canvas,
                                row,
                                alpha,
                                self.hover_regions.hit(open_area) && !item.app_id.is_empty(),
                                false,
                                &mut self.buttons,
                            );
                            let reserved = if is_codex || is_claude { 86.0 } else { 64.0 };
                            let text_x =
                                row.left + if is_codex || is_claude { 34.0 } else { 12.0 };
                            if is_codex || is_claude {
                                draw_button_icon(
                                    canvas,
                                    Rect::from_xywh(
                                        row.left + 10.0,
                                        row.top + 14.0,
                                        20.0,
                                        20.0,
                                    ),
                                    if is_claude { Icon::Claude } else { Icon::Codex },
                                    alpha,
                                    1.0,
                                );
                            }
                            let first = fit_label(&body, &item.title, row.width() - reserved);
                            let second = fit_label(&label, &item.body, row.width() - reserved);
                            draw_label(
                                canvas,
                                &body,
                                &first,
                                text_x,
                                row.top + 19.0,
                                if is_codex {
                                    Color::from_argb(alpha, 173, 220, 207)
                                } else {
                                    Color::from_argb(alpha, 235, 238, 245)
                                },
                            );
                            draw_label(
                                canvas,
                                &label,
                                &second,
                                text_x,
                                row.top + 37.0,
                                text_secondary,
                            );
                            canvas.restore();
                            keycap(
                                canvas,
                                remove,
                                Icon::Close,
                                alpha,
                                self.hover_regions.hit(remove),
                                &mut self.buttons,
                            );
                        }
                        let pages = self
                            .notification_items
                            .len()
                            .div_ceil(NOTIFICATION_PAGE_SIZE)
                            .max(1);
                        if pages > 1 {
                            let footer = notification_footer(self.notification_items.len());
                            let (previous, next) = page_buttons(footer);
                            let can_back = self.page > 0;
                            let can_next = self.page + 1 < pages;
                            keycap(
                                canvas,
                                previous,
                                Icon::Previous,
                                if can_back { alpha } else { alpha / 3 },
                                can_back && self.hover_regions.hit(previous),
                                &mut self.buttons,
                            );
                            keycap(
                                canvas,
                                next,
                                Icon::Next,
                                if can_next { alpha } else { alpha / 3 },
                                can_next && self.hover_regions.hit(next),
                                &mut self.buttons,
                            );
                            let text = format!("{} / {}", self.page + 1, pages);
                            let (w, _) = label.measure_str(&text, None);
                            draw_label(
                                canvas,
                                &label,
                                &text,
                                240.0 - w / 2.0,
                                footer + FOOTER_GAP + 20.0,
                                text_secondary,
                            );
                        }
                    }
                }
                Shortcut::Volume | Shortcut::Brightness => {
                    let (name, level, muted) = if view == Shortcut::Volume {
                        ("Громкость", master_level, self.status.volume.map(|v| v.1))
                    } else {
                        ("Яркость", brightness_level, None)
                    };
                    draw_row(
                        canvas,
                        &body,
                        slider_panel_top(),
                        Row {
                            label: name,
                            level,
                            muted,
                        },
                        alpha,
                        &mut self.hover_regions,
                        &mut self.buttons,
                    );
                }
                Shortcut::Mixer => {
                    if panel.sessions == 0 {
                        draw_label(
                            canvas,
                            &body,
                            "Нет сессий",
                            LEFT,
                            quick_mixer_row(0) + 22.0,
                            text_secondary,
                        );
                    }
                    for (index, session) in self
                        .status
                        .sessions
                        .iter()
                        .skip(self.page * PAGE_SIZE)
                        .take(PAGE_SIZE)
                        .enumerate()
                    {
                        let level = match preview {
                            Some((Drag::Session(id), fraction)) if *id == session.id => {
                                *fraction
                            }
                            _ => f32::from(session.volume) / 100.0,
                        };
                        draw_row(
                            canvas,
                            &body,
                            quick_mixer_row(index),
                            Row {
                                label: &session.name,
                                level: Some(level),
                                muted: Some(session.muted),
                            },
                            alpha,
                            &mut self.hover_regions,
                            &mut self.buttons,
                        );
                    }
                    if panel.pages() > 1 {
                        let (previous, next) = page_buttons(quick_mixer_footer(panel.sessions));
                        let can_back = self.page > 0;
                        let can_next = self.page + 1 < panel.pages();
                        keycap(
                            canvas,
                            previous,
                            Icon::Previous,
                            if can_back { alpha } else { alpha / 3 },
                            can_back && self.hover_regions.hit(previous),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            next,
                            Icon::Next,
                            if can_next { alpha } else { alpha / 3 },
                            can_next && self.hover_regions.hit(next),
                            &mut self.buttons,
                        );
                        let text = format!("{} / {}", self.page + 1, panel.pages());
                        let (w, _) = label.measure_str(&text, None);
                        draw_label(
                            canvas,
                            &label,
                            &text,
                            240.0 - w / 2.0,
                            quick_mixer_footer(panel.sessions) + FOOTER_GAP + 20.0,
                            text_secondary,
                        );
                    }
                }
                Shortcut::Assistants => {
                    for (index, shortcut) in self.shortcuts.assistants().enumerate() {
                        let claude = shortcut == Shortcut::Claude;
                        let row = assistant_row(index);
                        let open = assistant_open_button(row);
                        let provider = usize::from(claude);
                        let pending = assistant_panel_requests[provider];
                        let replyable = assistant_replyable[provider];
                        let over_open = replyable && self.hover_regions.hit(open);
                        begin_list_row(canvas, row, alpha, self.hover_regions.hit(row) && !over_open, false, &mut self.buttons);
                        let badge = Rect::from_xywh(row.left + 7.0, row.top + 6.0, 24.0, 24.0);
                        draw_button_icon(canvas, badge, if claude { Icon::Claude } else { Icon::ChatGpt }, alpha, 0.9);
                        let title = if claude { "Claude" } else { "ChatGPT" };
                        let state = assistant_panel_statuses[provider];
                        let caption = if pending {
                            if claude { "Ответить" } else if replyable { "Запрос Codex" } else { "Подтверждение Codex" }
                        } else {
                            state.map_or("", |state| state.label())
                        };
                        let status_width = text_fallback::width(&label, caption);
                        let status_right = if replyable { open.left - CONTROL_GAP } else { open.left };
                        let name_x = row.left + 40.0;
                        let task = state.and_then(|_| self.assistant_tasks.iter().find(|task| task.claude == claude));
                        let name = task.filter(|task| !task.workspace.is_empty())
                            .map_or_else(|| title.to_owned(), |task| format!("{title} · {}", task.workspace));
                        let name = fit_label(&body, &name, status_right - status_width - name_x - CONTROL_GAP);
                        draw_label(canvas, &body, &name, name_x, row.center_y() + 5.0, Color::from_argb(alpha, 235, 238, 245));
                        if !caption.is_empty() {
                            let [r, g, b] = state.map_or([165, 173, 188], assistant_status_rgb);
                            draw_label(canvas, &label, caption, status_right - status_width, row.center_y() + 5.0,
                                Color::from_argb(alpha, r, g, b));
                        }
                        if replyable {
                            keycap(canvas, open, Icon::OpenExternal, alpha, over_open, &mut self.buttons);
                        } else {
                            draw_button_icon(canvas, open, Icon::OpenExternal, alpha / 2, 0.8);
                        }
                        canvas.restore();
                    }
                }
                Shortcut::Timer => {
                    for (index, icon) in [Icon::Hourglass, Icon::Timer].into_iter().enumerate()
                    {
                        let rect = timer_tab(index);
                        let active = index == usize::from(self.timers.mode == timers::Mode::Stopwatch);
                        begin_button(
                            canvas,
                            rect,
                            alpha,
                            self.hover_regions.hit(rect),
                            active,
                            &mut self.buttons,
                        );
                        draw_button_icon(canvas, rect, icon, alpha, 1.0);
                        canvas.restore();
                    }
                    let value_rect = timer_value_rect();
                    let editable =
                        self.timers.mode == timers::Mode::Timer && !self.timers.running();
                    let editing = self.timer_edit.is_some();
                    let mut digits = self.font.clone();
                    digits.set_size(20.0);
                    let text = if let Some(input) = &self.timer_edit {
                        if input.is_empty() {
                            "мин".to_owned()
                        } else {
                            format!("{} мин", input)
                        }
                    } else {
                        self.timers.display(now)
                    };
                    let text = fit_label(&digits, &text, value_rect.width() - 8.0);
                    let (w, _) = digits.measure_str(&text, None);
                    if editable {
                        begin_list_row(
                            canvas,
                            value_rect,
                            alpha,
                            self.hover_regions.hit(value_rect),
                            editing,
                            &mut self.buttons,
                        );
                    }
                    let valid = self.timer_edit.as_ref().map_or(true, |value| {
                        value.is_empty()
                            || value
                                .parse::<u32>()
                                .ok()
                                .is_some_and(|n| (1..=180).contains(&n))
                    });
                    draw_label(
                        canvas,
                        &digits,
                        &text,
                        value_rect.left + (value_rect.width() - w) / 2.0,
                        value_rect.top + 23.0,
                        if valid {
                            Color::from_argb(alpha, 235, 238, 245)
                        } else {
                            Color::from_argb(alpha, 255, 155, 145)
                        },
                    );
                    if editable {
                        canvas.restore();
                    }
                    let buttons = timer_buttons(self.timers.mode);
                    if self.timers.mode == timers::Mode::Timer {
                        let enabled = !self.timers.running();
                        keycap(
                            canvas,
                            buttons[0],
                            Icon::Minus,
                            if enabled { alpha } else { alpha / 3 },
                            enabled && self.hover_regions.hit(buttons[0]),
                            &mut self.buttons,
                        );
                        keycap(
                            canvas,
                            buttons[1],
                            Icon::Plus,
                            if enabled { alpha } else { alpha / 3 },
                            enabled && self.hover_regions.hit(buttons[1]),
                            &mut self.buttons,
                        );
                    }
                    keycap(
                        canvas,
                        buttons[2],
                        if self.timers.running() {
                            Icon::Pause
                        } else {
                            Icon::Play
                        },
                        alpha,
                        self.hover_regions.hit(buttons[2]),
                        &mut self.buttons,
                    );
                    keycap(
                        canvas,
                        buttons[3],
                        Icon::Reset,
                        alpha,
                        self.hover_regions.hit(buttons[3]),
                        &mut self.buttons,
                    );
                }
                Shortcut::Music => {
                    if let Some(track) = &self.playback.track {
                        let player = player_controls::PlayerLayout::shortcut();
                        let title = fit_label(&body, &track.title, 190.0);
                        let artist = fit_label(&label, &track.artist, 190.0);
                        draw_label(
                            canvas,
                            &body,
                            &title,
                            LEFT,
                            PANEL_TOP + 35.0,
                            Color::from_argb(alpha, 235, 238, 245),
                        );
                        draw_label(
                            canvas,
                            &label,
                            &artist,
                            LEFT,
                            PANEL_TOP + 54.0,
                            text_secondary,
                        );
                        if let spotify::State::Ready { saved, .. } = &self.playback.spotify_state {
                            if !self.shortcuts.hidden(quick_access::Shortcut::Spotify) {
                                let rect = player.save();
                                let active =
                                    matching_spotify_track(Some(track), &self.playback.spotify_state);
                                keycap(
                                    canvas,
                                    rect,
                                    if *saved == Some(true) {
                                        Icon::Check
                                    } else {
                                        Icon::Plus
                                    },
                                    if active { alpha } else { alpha / 3 },
                                    active && self.hover_regions.hit(rect),
                                    &mut self.buttons,
                                );
                            }
                        }
                        player.draw_transport(canvas, track.playing, alpha, &mut self.hover_regions, &mut self.buttons);
                        player.draw_progress(canvas, track, alpha, self.playback.track_observed_at, now);
                    } else {
                        draw_label(
                            canvas,
                            &body,
                            "Нет активного плеера",
                            LEFT,
                            PANEL_TOP + 40.0,
                            text_secondary,
                        );
                    }
                }
                _ => {}
            }
        } else if self.settings && self.music_styles_open {
            let primary = Color::from_argb(alpha, 235, 238, 245);
            let back = music_style_back();
            keycap(canvas, back, Icon::Previous, alpha, self.hover_regions.hit(back), &mut self.buttons);
            draw_label(canvas, &body, "Режим музыки", back.right + CONTROL_GAP, back.top + 21.0, primary);
            let color = music_style_color();
            begin_button(canvas, color, alpha, self.hover_regions.hit(color), self.music_cover_color, &mut self.buttons);
            draw_label(canvas, &label, "Цвет обложки", color.left + 10.0, color.top + 21.0, primary);
            if self.music_cover_color {
                draw_button_icon(canvas, trailing_button(color.right, color.top, 0), Icon::Check, alpha, 0.85);
            }
            canvas.restore();
            let off = music_style_off();
            begin_button(canvas, off, alpha, self.hover_regions.hit(off), self.music_mode.is_none(), &mut self.buttons);
            draw_label(canvas, &label, "Выкл.", off.center_x() - text_fallback::width(&label, "Выкл.") / 2.0,
                off.top + 21.0, primary);
            canvas.restore();

            let mut preview = GradientMotion::default();
            preview.step(0.0, Some(0.9), 0.0, [0.0; 9]);
            preview.step(0.19, None, 0.0, [0.66, 0.52, 0.40, 0.38, 0.35, 0.34, 0.31, 0.26, 0.21]);
            for (index, style) in MusicStyle::ALL.into_iter().enumerate() {
                let row = music_style_row(index);
                let selected = self.music_mode == Some(style);
                begin_list_row(canvas, row, alpha, self.hover_regions.hit(row), selected, &mut self.buttons);
                let swatch = Rect::from_xywh(row.left + 8.0, row.top + 6.0, 39.0, 20.0);
                canvas.save();
                canvas.clip_rrect(RRect::new_rect_xy(swatch, 5.0, 5.0), skia_safe::ClipOp::Intersect, true);
                let opacity = f32::from(alpha) / 255.0;
                palette.draw_music(canvas, swatch, 5.0, &preview, 0.45, opacity, style.intensity(), Some(style), self.music_cover_color);
                canvas.restore();
                draw_label(canvas, &body, style.label(), swatch.right + CONTROL_GAP, row.top + 21.0, primary);
                if selected {
                    draw_button_icon(canvas, trailing_button(row.right, row.top, 0), Icon::Check, alpha, 0.9);
                }
                canvas.restore();
            }
            let mut visualizer_label = "Спектр";
            let swatch = [201.0, 205.0, 214.0];
            for (index, style) in visualizer::Style::ALL.into_iter().enumerate() {
                let button = visualizer_style_button(index);
                let hovered = self.hover_regions.hit(button);
                if hovered {
                    visualizer_label = style.label();
                }
                begin_button(canvas, button, alpha, hovered, self.visualizer_style == style, &mut self.buttons);
                if style == visualizer::Style::Lyrics {
                    draw_label(canvas, &label, "Aa", button.center_x() - text_fallback::width(&label, "Aa") / 2.0,
                        button.top + 21.0, primary);
                } else {
                    let count = if style.uses_motion() { audio_meter::VISUAL_BANDS } else { 9 };
                    visualizer::Visualizer {
                        style, count,
                        levels: visualizer::levels(visualizer::SAMPLE, count, 1.0, 0.0, false),
                        accent: swatch, sheen: swatch, music: 1.0, visibility: 1.0,
                        opacity: f32::from(alpha) / 255.0,
                        motion: [1.15, 0.24, 0.0, 0.18],
                    }.draw(canvas, Rect::from_xywh(button.left + 4.0, button.top + 6.0, button.width() - 8.0, 20.0));
                }
                canvas.restore();
            }
            draw_label(canvas, &label, visualizer_label, LEFT, visualizer_style_button(0).top + 21.0, primary);
        } else if self.settings {
            draw_settings_group(canvas, music_settings_bounds(), alpha);
            draw_settings_group(canvas, system_settings_bounds(), alpha);
            draw_settings_group(canvas, placement_settings_bounds(self.settings_placement_open, extra_rows_height), alpha);
            let primary = Color::from_argb(alpha, 235, 238, 245);
            let button = account_button();
            let spotify_left = SETTINGS_LABEL_LEFT;
            let baseline = button.top + 21.0;
            draw_label(canvas, &body, "Spotify", spotify_left, baseline, primary);
            let (status, action) = match &self.playback.spotify_state {
                spotify::State::Disconnected => ("", "Войти"),
                spotify::State::Connecting { browser_error, .. } => (
                    if *browser_error { "Открой ссылку вручную" } else { "Ожидание входа" },
                    if self.playback.spotify_link_copied { "Скопировано" } else { "Ссылка" },
                ),
                spotify::State::Error(error) => (error.as_str(), "Войти"),
                spotify::State::Unavailable(error) => (error.as_str(), "Выйти"),
                spotify::State::Ready { .. } => ("", "Выйти"),
            };
            if !status.is_empty() {
                let status_left = spotify_left + body.measure_str("Spotify", None).0 + 12.0;
                let status = fit_label(&label, status, button.left - status_left - 8.0);
                draw_label(canvas, &label, &status, status_left, baseline, text_secondary);
            }
            begin_button(
                canvas,
                button,
                alpha,
                self.hover_regions.hit(button),
                false,
                &mut self.buttons,
            );
            let (w, _) = label.measure_str(action, None);
            draw_label(
                canvas,
                &label,
                action,
                button.left + (button.width() - w) / 2.0,
                button.top + 21.0,
                text_secondary,
            );
            canvas.restore();
            let (lyrics_row, mode_row) = music_setting_rows();
            let lyrics = settings_icon_button(lyrics_row);
            let mode = settings_icon_button(mode_row);
            draw_label(canvas, &body, "Текст песни", lyrics_row.left + 12.0, lyrics.top + 21.0, primary);
            draw_label(canvas, &body, "Режим музыки", mode_row.left + 12.0, mode.top + 21.0, primary);
            begin_button(canvas, lyrics, alpha, self.hover_regions.hit(lyrics_row),
                self.lyrics_enabled, &mut self.buttons);
            draw_button_icon(canvas, lyrics, Icon::Lyrics,
                if self.lyrics_enabled { alpha } else { (u16::from(alpha) * 2 / 3) as u8 }, 1.0);
            canvas.restore();
            draw_music_mode_button(canvas, mode, alpha, self.hover_regions.hit(mode_row),
                self.music_mode.is_some(), &mut self.buttons);
            let notice_row = notifications_setting_row();
            let notice_button = settings_icon_button(notice_row);
            draw_label(canvas, &body, "Уведомления", SETTINGS_LABEL_LEFT, notice_button.top + 21.0, primary);
            keycap(
                canvas,
                notice_button,
                if self.notifications_enabled {
                    Icon::Notifications
                } else {
                    Icon::NotificationsOff
                },
                alpha,
                self.hover_regions.hit(notice_row),
                &mut self.buttons,
            );
            let autostart = autostart_row();
            draw_label(canvas, &body, "Автозапуск", autostart.left + 12.0, autostart.top + 21.0, primary);
            let autostart_button = settings_icon_button(autostart);
            keycap(
                canvas, autostart_button,
                if self.autostart_enabled { Icon::Check } else { Icon::Minus },
                alpha, self.hover_regions.hit(autostart), &mut self.buttons,
            );
            let render_y = RENDERER_TOP + 21.0;
            draw_label(canvas, &body, "Рендер", SETTINGS_LABEL_LEFT, render_y, primary);
            let restart = (self.preferred_renderer != self.renderer)
                .then_some((self.renderer, renderer_restart_button(), "Перезапустить"));
            for (mode, rect, text) in renderer_buttons().into_iter().chain(restart) {
                let selected = mode == self.preferred_renderer;
                begin_button(
                    canvas, rect, alpha, self.hover_regions.hit(rect), selected, &mut self.buttons,
                );
                let width = label.measure_str(text, None).0;
                draw_label(canvas, &label, text, (rect.left + rect.right - width) / 2.0, render_y,
                    if selected { Color::from_argb(alpha, 235, 238, 245) } else { text_secondary });
                canvas.restore();
            }
            let language_y = OCR_LANGUAGE_TOP + 21.0;
            draw_label(canvas, &body, "Язык OCR", SETTINGS_LABEL_LEFT, language_y, primary);
            for (language, rect, text) in ocr_language_buttons() {
                let selected = language == self.ocr_language;
                begin_button(
                    canvas, rect, alpha, self.hover_regions.hit(rect), selected, &mut self.buttons,
                );
                let width = label.measure_str(text, None).0;
                draw_label(canvas, &label, text, (rect.left + rect.right - width) / 2.0, language_y,
                    if selected { Color::from_argb(alpha, 235, 238, 245) } else { text_secondary });
                canvas.restore();
            }
            let placement = placement_button();
            draw_label(
                canvas,
                &body,
                "Размещение",
                SETTINGS_LABEL_LEFT,
                placement.top + 21.0,
                primary,
            );
            let chevron = settings_icon_button(placement);
            keycap(
                canvas,
                chevron,
                if self.settings_placement_open {
                    Icon::ChevronUp
                } else {
                    Icon::ChevronDown
                },
                alpha,
                self.hover_regions.hit(placement),
                &mut self.buttons,
            );
            if self.settings_placement_open {
                let clock = &self.clock.text;
                let mut preview_font = self.font.clone();
                preview_font.set_size(15.0);
                let clock_width = preview_font.measure_str(clock, None).0;
                let header = shortcut_preview_rect(settings_button());
                let rows = extra_rows_height / SHORTCUT_ROW_STEP;
                let preview = Rect::from_xywh(LEFT, header.top - 3.0,
                    RIGHT - LEFT, BUTTON_SIZE + 6.0 + rows * SHORTCUT_PREVIEW_STEP);
                rounded(canvas, preview, 12.0, Color::from_argb(alpha, 6, 6, 6));
                draw_label(canvas, &preview_font, clock, (W as f32 - clock_width) / 2.0, header.top + 21.0, primary);
                draw_button_icon(canvas, header, Icon::Settings, alpha, 1.0);
                for &(shortcut, rect) in shortcut_layout {
                    let rect = shortcut_preview_rect(rect);
                    if self.shortcuts.has(shortcut) {
                        begin_button(canvas, rect, alpha, self.hover_regions.hit(rect),
                            self.reorder_selected == Some(shortcut), &mut self.buttons);
                        draw_button_icon(canvas, rect, shortcut_icon(shortcut), alpha, 1.0);
                        canvas.restore();
                    } else {
                        draw_tray_button(canvas, rect, shortcut_icon(shortcut), alpha - alpha / 3,
                            self.hover_regions.hit(rect), &mut self.buttons);
                    }
                }
                for (index, shortcut) in quick_access::Shortcut::ALL.into_iter().enumerate() {
                    let tile = shortcut_setting_row(index, extra_rows_height);
                    let selected = self.shortcuts.in_quick_access(shortcut);
                    let eye = shortcut_visibility_button(tile);
                    let hidden = self.shortcuts.hidden(shortcut);
                    begin_list_row(
                        canvas, tile, alpha,
                        self.hover_regions.hit(shortcut_quick_button(tile)),
                        false, &mut self.buttons,
                    );
                    let name = match shortcut {
                        quick_access::Shortcut::AudioDevices => "Аудио",
                        quick_access::Shortcut::ScreenText => "Распознать",
                        quick_access::Shortcut::ScreenTranslate => "Перевод",
                        _ => shortcut.label(),
                    };
                    let item_alpha = if hidden { alpha / 2 } else { alpha };
                    let name = fit_label(&label, name, tile.width() - 86.0);
                    let leading = Rect::from_xywh(tile.left, tile.top, 24.0, tile.height());
                    draw_button_icon(canvas, leading, shortcut_icon(shortcut), item_alpha, 0.80);
                    draw_label(
                        canvas,
                        &label,
                        &name,
                        leading.right,
                        tile.center_y() + 5.0,
                        Color::from_argb(item_alpha, 235, 238, 245),
                    );
                    let icon_rect = shortcut_quick_button(tile);
                    let icon = if selected { Icon::Check } else { Icon::Plus };
                    let pin_alpha = if selected { alpha } else { alpha / 2 };
                    let (old, t) = self.buttons.icon_transition(icon_rect, icon);
                    if old.is_some() {
                        draw_save_morph(
                            canvas,
                            icon_rect,
                            pin_alpha,
                            if selected { t } else { 1.0 - t },
                        );
                    } else {
                        draw_button_icon(canvas, icon_rect, icon, pin_alpha, 0.85);
                    }
                    canvas.restore();
                    let icon = if self.shortcuts.hidden(shortcut) {
                        Icon::EyeOff
                    } else {
                        Icon::Eye
                    };
                    let (hover, press) = self.buttons.values(eye, self.hover_regions.hit(eye));
                    let (previous, transition) = self.buttons.icon_transition(eye, icon);
                    let opacity = (alpha as f32 * (0.72 + 0.28 * hover)) as u8;
                    let scale = 1.0 + 0.08 * hover - 0.18 * press;
                    if let Some(old) = previous {
                        draw_button_icon(
                            canvas,
                            eye,
                            old,
                            (opacity as f32 * (1.0 - transition)) as u8,
                            scale,
                        );
                    }
                    draw_button_icon(
                        canvas,
                        eye,
                        icon,
                        (opacity as f32 * transition) as u8,
                        scale,
                    );
                }
            }
        } else {
            for &(shortcut, rect) in shortcut_layout {
                let icon = if shortcut == quick_access::Shortcut::ScreenTranslate
                    && screen_translation::live_active()
                {
                    Icon::Close
                } else {
                    shortcut_icon(shortcut)
                };
                keycap(canvas, rect, icon, alpha, self.hover_regions.hit(rect), &mut self.buttons);
                let pending = match shortcut {
                    quick_access::Shortcut::Assistants => assistant_hub_pending,
                    _ => false,
                };
                if pending {
                    let mut dot = Paint::default();
                    dot.set_anti_alias(true);
                    dot.set_color(Color::from_argb(alpha, 190, 190, 190));
                    canvas.draw_circle((rect.right - 5.0, rect.top + 5.0), 2.0, &dot);
                }
            }
            if let Some(track) = self.playback.track.as_ref().filter(|_| panel.media) {
                let player = player_controls::PlayerLayout::main(panel.base());
                let title = fit_label(&body, &track.title, 190.0);
                let artist = fit_label(&label, &track.artist, 190.0);
                draw_label(
                    canvas,
                    &body,
                    &title,
                    LEFT,
                    panel.base() + 16.0,
                    Color::from_argb(alpha, 235, 238, 245),
                );
                draw_label(
                    canvas,
                    &label,
                    &artist,
                    LEFT,
                    panel.base() + 36.0,
                    text_secondary,
                );
                if let spotify::State::Ready { saved, .. } = &self.playback.spotify_state {
                    if !self.shortcuts.hidden(quick_access::Shortcut::Spotify) {
                        let active = matching_spotify_track(Some(track), &self.playback.spotify_state);
                        let rect = player.save();
                        if !active {
                            draw_label(
                                canvas,
                                &label,
                                "Другой трек Spotify",
                                LEFT,
                                panel.base() + 78.0,
                                text_secondary,
                            );
                        }
                        keycap(
                            canvas,
                            rect,
                            if *saved == Some(true) {
                                Icon::Check
                            } else {
                                Icon::Plus
                            },
                            if active { alpha } else { alpha / 3 },
                            active && self.hover_regions.hit(rect),
                            &mut self.buttons,
                        );
                    }
                }
                player.draw_transport(canvas, track.playing, alpha, &mut self.hover_regions, &mut self.buttons);
                player.draw_progress(canvas, track, alpha, self.playback.track_observed_at, now);
                if track.end > track.start {
                    let time = |ticks: i64| {
                        let seconds = (ticks.max(0) / 10_000_000) as u64;
                        format!("{}:{:02}", seconds / 60, seconds % 60)
                    };
                    let elapsed = time(track.position_at(self.playback.track_observed_at, now) - track.start);
                    let duration = time(track.end - track.start);
                    let timing =
                        fit_label(&label, &format!("{} / {}", elapsed, duration), 85.0);
                    let (tw, _) = label.measure_str(&timing, None);
                    draw_label(
                        canvas,
                        &label,
                        &timing,
                        RIGHT - tw,
                        panel.base() + 78.0,
                        text_secondary,
                    );
                }
            }
            if panel.master {
                draw_row(
                    canvas,
                    &body,
                    panel.top(),
                    Row {
                        label: "Громкость",
                        level: master_level,
                        muted: self.status.volume.map(|v| v.1),
                    },
                    alpha,
                    &mut self.hover_regions,
                    &mut self.buttons,
                );
            }
            if let Some(level) = brightness_level.filter(|_| panel.brightness) {
                draw_row(
                    canvas,
                    &body,
                    panel.brightness_top(),
                    Row {
                        label: "Яркость",
                        level: Some(level),
                        muted: None,
                    },
                    alpha,
                    &mut self.hover_regions,
                    &mut self.buttons,
                );
            }
            if panel.mixer_visible {
                draw_label(
                    canvas,
                    &label,
                    "Микшер",
                    LEFT,
                    panel.mixer(),
                    text_secondary,
                );
                if panel.sessions == 0 {
                    draw_label(
                        canvas,
                        &body,
                        "Нет сессий",
                        LEFT,
                        panel.row(0) + 22.0,
                        text_secondary,
                    );
                }
                for (index, session) in self
                    .status
                    .sessions
                    .iter()
                    .skip(self.page * PAGE_SIZE)
                    .take(PAGE_SIZE)
                    .enumerate()
                {
                    let y = panel.row(index);
                    draw_row(
                        canvas,
                        &body,
                        y,
                        Row {
                            label: &session.name,
                            level: Some(match preview {
                                Some((Drag::Session(id), fraction)) if *id == session.id => {
                                    *fraction
                                }
                                _ => f32::from(session.volume) / 100.0,
                            }),
                            muted: Some(session.muted),
                        },
                        alpha,
                        &mut self.hover_regions,
                        &mut self.buttons,
                    );
                }
                if panel.pages() > 1 {
                    let text = format!("{} / {}", self.page + 1, panel.pages());
                    let (width, _) = label.measure_str(&text, None);
                    draw_label(
                        canvas,
                        &label,
                        &text,
                        240.0 - width / 2.0,
                        panel.footer() + FOOTER_GAP + 20.0,
                        text_secondary,
                    );
                    let (previous, next) = page_buttons(panel.footer());
                    let can_back = self.page > 0;
                    let can_next = self.page + 1 < panel.pages();
                    keycap(
                        canvas,
                        previous,
                        Icon::Previous,
                        if can_back { alpha } else { alpha / 3 },
                        can_back && self.hover_regions.hit(previous),
                        &mut self.buttons,
                    );
                    keycap(
                        canvas,
                        next,
                        Icon::Next,
                        if can_next { alpha } else { alpha / 3 },
                        can_next && self.hover_regions.hit(next),
                        &mut self.buttons,
                    );
                }
            }
            if panel.inline_windows {
                let top = panel.content_height();
                let target = target_window(self.hwnd);
                draw_label(canvas, &label, "Окна", LEFT, top + 12.0, text_secondary);
                if self.windows.is_empty() {
                    draw_label(canvas, &label, "Нет окон", LEFT, top + 42.0, text_secondary);
                }
                for (index, &hwnd) in self
                    .windows
                    .iter()
                    .skip(self.window_page * 2)
                    .take(2)
                    .enumerate()
                {
                    let row = panel.inline_windows_row(index);
                    let (minimize, maximize) = inline_window_buttons(row);
                    let name_rect = Rect::from_xywh(
                        row.left,
                        row.top,
                        minimize.left - row.left - CONTROL_GAP,
                        row.height(),
                    );
                    begin_list_row(
                        canvas,
                        name_rect,
                        alpha,
                        self.hover_regions.hit(name_rect),
                        hwnd == target,
                        &mut self.buttons,
                    );
                    let title = fit_label(&body, &target_title(hwnd), name_rect.width() - 24.0);
                    draw_label(
                        canvas,
                        &body,
                        &title,
                        row.left + 12.0,
                        row.top + 21.0,
                        Color::from_argb(alpha, 235, 238, 245),
                    );
                    canvas.restore();
                    let valid = valid_target(hwnd, self.hwnd);
                    let style = if valid {
                        unsafe { GetWindowLongPtrW(hwnd, -16) as u32 }
                    } else {
                        0
                    };
                    let minimized = valid && unsafe { IsIconic(hwnd) != 0 };
                    let maximized = valid && unsafe { IsZoomed(hwnd) != 0 };
                    for (rect, icon, enabled) in [
                        (
                            minimize,
                            Icon::Minimize,
                            !minimized && style & 0x00020000 != 0,
                        ),
                        (
                            maximize,
                            if minimized || maximized {
                                Icon::Restore
                            } else {
                                Icon::Maximize
                            },
                            minimized || maximized || style & 0x00010000 != 0,
                        ),
                    ] {
                        keycap(
                            canvas,
                            rect,
                            icon,
                            if enabled { alpha } else { alpha / 3 },
                            enabled && self.hover_regions.hit(rect),
                            &mut self.buttons,
                        );
                    }
                }
                if self.windows.len() > 2 {
                    let footer = panel.inline_windows_footer();
                    let (previous, next) = page_buttons(footer);
                    let pages = self.windows.len().div_ceil(2);
                    let can_back = self.window_page > 0;
                    let can_next = self.window_page + 1 < pages;
                    keycap(
                        canvas,
                        previous,
                        Icon::Previous,
                        if can_back { alpha } else { alpha / 3 },
                        can_back && self.hover_regions.hit(previous),
                        &mut self.buttons,
                    );
                    keycap(
                        canvas,
                        next,
                        Icon::Next,
                        if can_next { alpha } else { alpha / 3 },
                        can_next && self.hover_regions.hit(next),
                        &mut self.buttons,
                    );
                    let text = format!("{} / {}", self.window_page + 1, pages);
                    let (w, _) = label.measure_str(&text, None);
                    draw_label(
                        canvas,
                        &label,
                        &text,
                        240.0 - w / 2.0,
                        footer + FOOTER_GAP + 20.0,
                        text_secondary,
                    );
                }
            }
        }
        if !self.updates.open && !self.settings && !self.windows_view && !self.devices_view && self.quick_view.is_none() {
            let tools = secondary_shortcuts(self.shortcuts, self.notifications_enabled);
            if !tools.is_empty() {
                let height = panel.height();
                let more = more_tools_button(height);
                let icon = if self.more_tools_open { Icon::ChevronUp } else { Icon::More };
                keycap(canvas, more, icon, alpha, self.hover_regions.hit(more), &mut self.buttons);
                if self.more_tools_open {
                    for (index, shortcut) in tools.into_iter().enumerate() {
                        let row = more_tool_row(height, index);
                        keycap(canvas, row, shortcut_icon(shortcut), alpha, self.hover_regions.hit(row), &mut self.buttons);
                    }
                }
            }
        }
        canvas.restore();
    }
}
