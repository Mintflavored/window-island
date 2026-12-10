use super::*;

const CHANGELOG_LINES: usize = 6;
const NOTES_TOP: f32 = PANEL_TOP + 46.0;
const NOTES_STEP: f32 = 19.0;
const INTRO_HOLD: f32 = 2.65;
const INTRO_END: f32 = 3.55;
const FOOTER: f32 = 48.0;
pub(super) const SIDE: f32 = 44.0;

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Available,
    Downloading(u8),
    Retrying,
    Restarting(Option<String>, Instant),
    Installed,
    Failed(&'static str),
}

#[derive(Default)]
pub(super) struct UpdateUi {
    pub service: Option<updates::Service>,
    release: Option<updates::Release>,
    pending_release: Option<updates::Release>,
    phase: Phase,
    intro: Option<Instant>,
    preview_since: Option<Instant>,
    progress: Motion,
    changelog_started: Option<Instant>,
    pub open: bool,
    pub hit: Option<Rect>,
    page: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Compact {
    pub visibility: f32,
    pub dock: f32,
    pub moving: bool,
}

impl Compact {
    fn lift(self) -> f32 {
        smooth_unit((self.dock - 0.30) / 0.70)
    }

    pub fn side_width(self) -> f32 {
        SIDE * self.visibility * smooth_unit((self.dock - 0.14) / 0.66)
    }

    pub fn footer_height(self) -> f32 {
        FOOTER * self.visibility * (1.0 - self.lift())
    }

    pub fn card_height(self) -> f32 {
        (FOOTER * self.visibility - 8.0).clamp(0.0, 40.0)
    }
}

struct NoteLine {
    text: String,
    inset: f32,
    heading: bool,
}

impl UpdateUi {
    pub fn enable_preview(&mut self) {
        self.preview_since = Some(Instant::now());
    }

    pub fn is_preview(&self) -> bool {
        self.preview_since.is_some()
    }

    pub fn advance_preview(&mut self, now: Instant) -> bool {
        let Some(started) = self.preview_since else {
            return false;
        };
        match self.phase {
            Phase::Idle if now.duration_since(started) >= Duration::from_secs(5) => {
                self.release = Some(updates::Release::preview());
                self.phase = Phase::Available;
            }
            Phase::Available => {
                let shown = self
                    .intro
                    .is_some_and(|time| now.duration_since(time) >= Duration::from_secs(6));
                return shown || now.duration_since(started) >= Duration::from_secs(14);
            }
            Phase::Downloading(_) => {
                let elapsed = now
                    .saturating_duration_since(self.intro.unwrap_or(now))
                    .as_secs_f32();
                if elapsed >= 5.0 {
                    self.phase = Phase::Restarting(None, now + Duration::from_millis(780));
                } else {
                    self.phase = Phase::Downloading((elapsed * 20.0) as u8);
                }
            }
            _ => {}
        }
        false
    }

    pub fn restore(&mut self, notice: updates::ResultNotice) {
        match notice {
            updates::ResultNotice::Installed(release) => {
                self.release = Some(release);
                self.phase = Phase::Installed;
                self.changelog_started = None;
            }
            updates::ResultNotice::Failed(release) => {
                self.release = release;
                self.phase = Phase::Failed("Не удалось установить обновление");
            }
        }
        self.open = true;
    }

    pub fn poll(&mut self, now: Instant) {
        let Some(service) = &self.service else { return };
        while let Ok(message) = service.events.try_recv() {
            match message {
                updates::Message::Available(release) => self.pending_release = Some(release),
                updates::Message::Progress(percent) => self.phase = Phase::Downloading(percent),
                updates::Message::Retrying => {
                    self.phase = Phase::Retrying;
                    self.progress = Motion::default();
                    self.intro = Some(now);
                }
                updates::Message::Prepared(id) => {
                    self.phase = Phase::Restarting(Some(id), now + Duration::from_millis(650));
                }
                updates::Message::Failed(error) => self.phase = Phase::Failed(error),
            }
        }
        self.offer_pending_release();
    }

    fn offer_pending_release(&mut self) {
        if matches!(
            self.phase,
            Phase::Downloading(_) | Phase::Retrying | Phase::Restarting(..) | Phase::Installed
        ) {
            return;
        }
        if let Some(release) = self.pending_release.take() {
            if self
                .release
                .as_ref()
                .is_none_or(|old| old.version != release.version)
            {
                self.intro = None;
                self.phase = Phase::Available;
            }
            self.release = Some(release);
        }
    }

    pub fn start(&mut self) {
        self.open = true;
        if !matches!(self.phase, Phase::Available | Phase::Failed(_)) {
            return;
        }
        let Some(release) = self.release.clone() else {
            return;
        };
        if self.is_preview()
            || self
                .service
                .as_ref()
                .is_some_and(|service| service.download(release))
        {
            self.phase = Phase::Downloading(0);
            self.progress = Motion::default();
            self.intro = Some(Instant::now());
        } else {
            self.phase = Phase::Failed("Служба обновлений недоступна");
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.page = 0;
        if matches!(self.phase, Phase::Installed) {
            self.phase = Phase::Idle;
            self.release = None;
        }
        self.offer_pending_release();
    }

    pub fn restart_if_ready(&mut self, now: Instant) -> bool {
        if let Phase::Restarting(id, when) = &self.phase {
            if now >= *when {
                let restart = match id {
                    Some(id) => updates::launch_helper(id),
                    None => std::env::current_exe().and_then(|path| {
                        std::process::Command::new(path)
                            .arg("--preview-update-notes")
                            .arg(std::process::id().to_string())
                            .spawn()
                            .map(|_| ())
                    }),
                };
                if restart.is_ok() {
                    return true;
                }
                self.phase = Phase::Failed("Не удалось запустить установщик");
            }
        }
        false
    }

    pub fn deadline(&self) -> Option<Instant> {
        if let Phase::Restarting(_, deadline) = self.phase {
            return Some(deadline);
        }
        None
    }

    fn fraction(&self) -> f32 {
        match self.phase {
            Phase::Downloading(value) => f32::from(value) / 100.0,
            Phase::Restarting(..) => 1.0,
            _ => 0.0,
        }
    }

    pub fn step(&mut self, now: Instant, dt: f32, reduce: bool) -> bool {
        let target = self.fraction();
        self.progress.step(target, dt, 18.0, reduce);
        self.progress.value != target
            || (!reduce
                && self.open
                && (matches!(self.phase, Phase::Downloading(0) | Phase::Retrying)
                    || self.changelog_started.is_some_and(|start| {
                        now.saturating_duration_since(start) < Duration::from_millis(650)
                    })))
    }

    pub fn compact(
        &mut self,
        now: Instant,
        gate: f32,
        can_announce: bool,
        reduce: bool,
    ) -> Compact {
        if self.release.is_none() || matches!(self.phase, Phase::Idle | Phase::Installed) {
            return Compact::default();
        }
        let banner = matches!(self.phase, Phase::Available);
        if can_announce && banner && self.intro.is_none() {
            self.intro = Some(now);
        }
        let Some(started) = self.intro.filter(|_| banner) else {
            return Compact {
                visibility: gate,
                dock: 1.0,
                moving: false,
            };
        };
        let age = now.saturating_duration_since(started).as_secs_f32();
        let entering = if reduce { 1.0 } else { smooth_unit(age / 0.34) };
        let dock = if reduce {
            f32::from(u8::from(age >= INTRO_HOLD))
        } else {
            ((age - INTRO_HOLD) / (INTRO_END - INTRO_HOLD)).clamp(0.0, 1.0)
        };
        Compact {
            visibility: entering * gate,
            dock,
            moving: gate > 0.0 && age < if reduce { INTRO_HOLD } else { INTRO_END },
        }
    }

    pub fn draw_compact(
        &mut self,
        canvas: &skia_safe::Canvas,
        font: &Font,
        shape: RRect,
        footer: Rect,
        side: Rect,
        compact: Compact,
        clickable: bool,
        hover: &mut HoverRegions,
        buttons: &mut ButtonAnimations,
    ) {
        self.hit = None;
        if compact.visibility < 0.02 {
            return;
        }
        let t = compact.dock;
        let fold = smooth_unit((t - 0.17) / 0.78);
        let lift = compact.lift();
        let mix = |a: f32, b: f32, phase: f32| a + (b - a) * phase;
        let card = Rect::from_ltrb(
            mix(footer.left, side.left, fold),
            mix(footer.top, side.top, lift),
            mix(footer.right, side.right, fold),
            mix(footer.bottom, side.bottom, lift),
        );
        if card.height() < 1.0 {
            return;
        }
        canvas.save();
        canvas.clip_rrect(shape, skia_safe::ClipOp::Intersect, true);
        let alpha = (compact.visibility.clamp(0.0, 1.0) * 255.0) as u8;
        if clickable && card.height() >= 30.0 && compact.visibility > 0.80 && (t < 0.10 || t > 0.95)
        {
            self.hit = Some(card);
        }
        let hovered = self.hit.is_some_and(|rect| hover.hit(rect));
        let (hover_level, press) = buttons.values(side, hovered);
        let lift_rgb = (11.0 * hover_level) as u8;
        let plate_alpha = (f32::from(alpha) * (1.0 - fold * (0.72 - 0.55 * hover_level))) as u8;
        rounded(
            canvas,
            card,
            13.0,
            Color::from_argb(plate_alpha, 23 + lift_rgb, 27 + lift_rgb, 34 + lift_rgb),
        );
        let center_x = mix(footer.left + 21.0, side.center_x(), fold);
        let icon = Rect::from_xywh(center_x - 16.0, card.center_y() - 16.0, 32.0, 32.0);
        let content = smooth_unit((card.height() - 24.0) / 10.0);
        let glyph_alpha = (f32::from(alpha) * content) as u8;
        if glyph_alpha > 0 {
            let glyph = if matches!(self.phase, Phase::Restarting(..)) {
                Icon::Reset
            } else {
                Icon::Download
            };
            let token = icon.with_inset((3.0, 3.0));
            rounded(
                canvas,
                token,
                11.0,
                Color::from_argb(
                    (f32::from(glyph_alpha) * (1.0 - fold) * 0.85) as u8,
                    49,
                    59,
                    74,
                ),
            );
            draw_button_icon(canvas, icon, glyph, glyph_alpha, 0.92 - 0.16 * press);
        }
        let caption = content * (1.0 - smooth_unit(t / 0.27));
        if caption > 0.01 {
            let mut label = font.clone();
            label.set_size(13.0);
            let name = if self.is_preview() {
                "Демо обновления"
            } else {
                "Новая версия"
            };
            let version = self
                .release
                .as_ref()
                .map_or("", |release| release.version.as_str());
            let version_x = card.right - 12.0 - text_fallback::width(&label, version);
            let name_x = center_x + 20.0;
            let name = fit_label(&label, name, (version_x - name_x - 8.0).max(0.0));
            let ink = (f32::from(alpha) * caption) as u8;
            draw_label(
                canvas,
                &label,
                &name,
                name_x,
                card.center_y() + 4.0,
                Color::from_argb(ink, 235, 238, 245),
            );
            draw_label(
                canvas,
                &label,
                version,
                version_x,
                card.center_y() + 4.0,
                Color::from_argb(ink, 169, 185, 206),
            );
        }
        if t > 0.9 && matches!(self.phase, Phase::Downloading(_) | Phase::Restarting(..)) {
            let mut paint = Paint::default();
            paint
                .set_anti_alias(true)
                .set_stroke(true)
                .set_stroke_width(1.5);
            paint.set_color(Color::from_argb(alpha / 3, 235, 238, 245));
            let ring = card.with_inset((3.0, 3.0));
            canvas.draw_oval(ring, &paint);
            paint.set_color(Color::from_argb(alpha, 235, 238, 245));
            canvas.draw_arc(
                ring,
                -90.0,
                360.0 * self.progress.value.clamp(0.0, 1.0),
                false,
                &paint,
            );
        }
        canvas.restore();
    }

    pub fn panel_height(&self, font: &Font) -> f32 {
        if !matches!(self.phase, Phase::Installed) {
            return PANEL_TOP
                + if matches!(self.phase, Phase::Failed(_)) {
                    76.0
                } else {
                    92.0
                };
        }
        let mut label = font.clone();
        label.set_size(12.0);
        notes_controls(notes_height(&self.note_pages(&label)))
            .2
            .bottom
            + PANEL_BOTTOM_PAD
    }

    fn note_pages(&self, label: &Font) -> Vec<Vec<NoteLine>> {
        let Some(release) = &self.release else {
            return Vec::new();
        };
        let mut pages = Vec::new();
        let mut page = Vec::new();
        let bullet_prefix = "•  ";
        let bullet_inset = text_fallback::width(label, bullet_prefix);
        for note in &release.notes {
            let heading = note.strip_prefix("## ");
            let bullet = note.strip_prefix("- ");
            let text = heading.or(bullet).unwrap_or(note);
            let inset = if bullet.is_some() { bullet_inset } else { 0.0 };
            let width = RIGHT - LEFT - inset - 2.0;
            let wrap = if heading.is_some() {
                vec![fit_label(label, text, width)]
            } else {
                wrap_full_text(label, text, width, CHANGELOG_LINES)
                    .unwrap_or_else(|| vec![fit_label(label, text, width)])
            };
            if heading.is_some() && page.len() == CHANGELOG_LINES - 1 {
                pages.push(std::mem::take(&mut page));
            }
            for (index, mut text) in wrap.into_iter().enumerate() {
                let first = bullet.is_some() && index == 0;
                if first {
                    text.insert_str(0, bullet_prefix);
                }
                page.push(NoteLine {
                    text,
                    inset: if first { 0.0 } else { inset },
                    heading: heading.is_some(),
                });
                if page.len() == CHANGELOG_LINES {
                    pages.push(std::mem::take(&mut page));
                }
            }
        }
        if !page.is_empty() {
            pages.push(page);
        }
        pages
    }

    pub fn draw_panel(
        &mut self,
        canvas: &skia_safe::Canvas,
        body: &Font,
        label: &Font,
        alpha: u8,
        now: Instant,
        reduce: bool,
        hover: &mut HoverRegions,
        buttons: &mut ButtonAnimations,
    ) {
        if alpha == 0 {
            return;
        }
        let primary = Color::from_argb(alpha, 235, 238, 245);
        let secondary = Color::from_argb(alpha, 165, 173, 188);
        let version = self
            .release
            .as_ref()
            .map(|item| item.version.as_str())
            .unwrap_or("");
        let heading = match self.phase {
            Phase::Installed => format!("Что нового в {version}"),
            Phase::Failed(_) => format!("Обновление {version}"),
            _ => format!("Window Island {version}"),
        };
        draw_label(
            canvas,
            body,
            heading.trim(),
            LEFT,
            PANEL_TOP + 21.0,
            primary,
        );
        match self.phase {
            Phase::Installed => {
                let started = *self.changelog_started.get_or_insert(now);
                let age = if reduce {
                    1.0
                } else {
                    now.saturating_duration_since(started).as_secs_f32()
                };
                let notes = self.note_pages(label);
                let pages = notes.len().max(1);
                if notes.is_empty() {
                    draw_label(
                        canvas,
                        label,
                        "Описание выпуска доступно на GitHub",
                        LEFT,
                        NOTES_TOP,
                        secondary,
                    );
                }
                for (index, line) in notes.get(self.page).into_iter().flatten().enumerate() {
                    let line_phase = smooth_unit((age - 0.055 * index as f32) / 0.32);
                    draw_label(
                        canvas,
                        label,
                        &line.text,
                        LEFT + line.inset,
                        NOTES_TOP + index as f32 * NOTES_STEP + 5.0 * (1.0 - line_phase),
                        if line.heading {
                            Color::from_argb((alpha as f32 * line_phase) as u8, 235, 238, 245)
                        } else {
                            Color::from_argb((alpha as f32 * line_phase) as u8, 165, 173, 188)
                        },
                    );
                }
                let (previous, next, details) = notes_controls(notes_height(&notes));
                keycap(
                    canvas,
                    details,
                    Icon::OpenExternal,
                    alpha,
                    hover.hit(details),
                    buttons,
                );
                if pages > 1 {
                    for (rect, icon, enabled) in [
                        (previous, Icon::Previous, self.page > 0),
                        (next, Icon::Next, self.page + 1 < pages),
                    ] {
                        keycap(
                            canvas,
                            rect,
                            icon,
                            if enabled { alpha } else { alpha / 3 },
                            enabled && hover.hit(rect),
                            buttons,
                        );
                    }
                    let text = format!("{} / {}", self.page + 1, pages);
                    let width = label.measure_str(&text, None).0;
                    draw_label(
                        canvas,
                        label,
                        &text,
                        (W as f32 - width) / 2.0,
                        previous.top + 21.0,
                        secondary,
                    );
                }
            }
            Phase::Failed(error) => {
                draw_label(canvas, label, error, LEFT, PANEL_TOP + 48.0, secondary);
                if self.release.is_some() {
                    let retry = retry_button();
                    keycap(canvas, retry, Icon::Reset, alpha, hover.hit(retry), buttons);
                    let details = failure_details_button();
                    keycap(
                        canvas,
                        details,
                        Icon::OpenExternal,
                        alpha,
                        hover.hit(details),
                        buttons,
                    );
                }
            }
            _ => {
                let (status, percent) = match self.phase {
                    Phase::Downloading(value) => ("Скачивание", Some(value)),
                    Phase::Retrying => ("Повторное скачивание…", None),
                    Phase::Restarting(..) => ("Установка и перезапуск…", Some(100)),
                    _ => ("Готово к скачиванию", None),
                };
                draw_label(canvas, label, status, LEFT, PANEL_TOP + 51.0, secondary);
                if let Some(percent) = percent {
                    let display = format!("{percent}%");
                    let mut figure = body.clone();
                    figure.set_size(17.0);
                    let x = RIGHT - text_fallback::width(&figure, &display);
                    draw_label(canvas, &figure, &display, x, PANEL_TOP + 51.0, primary);
                }
                let bar = Rect::from_xywh(LEFT, PANEL_TOP + 62.0, RIGHT - LEFT, 6.0);
                rounded(canvas, bar, 3.0, Color::from_argb(alpha, 31, 37, 47));
                let width = bar.width() * self.progress.value.clamp(0.0, 1.0);
                if width > 0.0 {
                    let filled = Rect::from_xywh(bar.left, bar.top, width, bar.height());
                    rounded(canvas, filled, 3.0, Color::from_argb(alpha, 169, 191, 220));
                    let tip = Rect::from_xywh(
                        (filled.right - 14.0).max(filled.left),
                        filled.top,
                        width.min(14.0),
                        filled.height(),
                    );
                    rounded(canvas, tip, 3.0, Color::from_argb(alpha, 210, 225, 245));
                } else if !reduce && matches!(self.phase, Phase::Downloading(0) | Phase::Retrying) {
                    let x = bar.left + smooth_unit(self.progress_phase(now)) * (bar.width() - 30.0);
                    let pulse = Rect::from_xywh(x, bar.top, 30.0, bar.height());
                    let fade = (self.progress_phase(now) * std::f32::consts::PI).sin();
                    rounded(
                        canvas,
                        pulse,
                        3.0,
                        Color::from_argb((f32::from(alpha) * fade) as u8, 169, 191, 220),
                    );
                }
                if matches!(self.phase, Phase::Available) {
                    let download = retry_button();
                    keycap(
                        canvas,
                        download,
                        Icon::Download,
                        alpha,
                        hover.hit(download),
                        buttons,
                    );
                }
            }
        }
    }

    fn progress_phase(&self, now: Instant) -> f32 {
        self.intro.map_or(0.0, |start| {
            (now.saturating_duration_since(start).as_secs_f32() / 1.45).fract()
        })
    }

    pub fn click_panel(&mut self, cursor: (f64, f64), font: &Font) {
        if matches!(self.phase, Phase::Available | Phase::Failed(_))
            && contains(retry_button(), cursor)
        {
            self.start();
        } else if matches!(self.phase, Phase::Failed(_))
            && contains(failure_details_button(), cursor)
        {
            if let Some(release) = &self.release {
                let _ = spotify::open_browser(&release.page());
            }
        } else if matches!(self.phase, Phase::Installed) {
            let mut label = font.clone();
            label.set_size(12.0);
            let notes = self.note_pages(&label);
            let (previous, next, details) = notes_controls(notes_height(&notes));
            if contains(previous, cursor) {
                if self.page > 0 {
                    self.page -= 1;
                    self.changelog_started = None;
                }
            } else if contains(next, cursor) {
                if self.page + 1 < notes.len() {
                    self.page += 1;
                    self.changelog_started = None;
                }
            } else if contains(details, cursor) {
                if let Some(release) = &self.release {
                    let _ = spotify::open_browser(&release.page());
                }
            }
        }
    }
}

pub(super) fn back_button() -> Rect {
    trailing_button(RIGHT, 7.0, 0)
}

fn retry_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP + 17.0, 0)
}

fn failure_details_button() -> Rect {
    trailing_button(RIGHT, PANEL_TOP + 17.0, 1)
}

fn notes_height(pages: &[Vec<NoteLine>]) -> usize {
    pages.iter().map(Vec::len).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_changelog_offers_release_discovered_in_background() {
        let installed = updates::Release::preview();
        let mut next = installed.clone();
        next.version = "999.0.0".into();
        let mut ui = UpdateUi::default();
        ui.restore(updates::ResultNotice::Installed(installed));
        ui.pending_release = Some(next);
        ui.offer_pending_release();
        assert!(matches!(ui.phase, Phase::Installed));
        assert!(ui.pending_release.is_some());
        ui.close();
        assert!(matches!(ui.phase, Phase::Available));
        assert_eq!(ui.release.unwrap().version, "999.0.0");
    }
}

fn notes_controls(line_count: usize) -> (Rect, Rect, Rect) {
    let y = NOTES_TOP + line_count.clamp(1, CHANGELOG_LINES) as f32 * NOTES_STEP - 6.0;
    (
        button_rect(LEFT, y),
        button_rect(LEFT + LIST_STEP, y),
        trailing_button(RIGHT, y, 0),
    )
}
