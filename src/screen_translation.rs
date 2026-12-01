use std::{
    collections::{HashMap, HashSet},
    io::{Read, Write},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, Instant},
};

use serde_json::Value;
use skia_safe::{Color, Data, EncodedImageFormat, Font, FontMgr, FontStyle, Image, Paint, Rect};
use url::Url;

use crate::{draw_label, fit_label, rounded, screen_ocr, screen_search, wrap_full_text};

#[path = "screen_translation_live_tiles.rs"]
mod live_tiles;

const HEADER_BYTES: usize = 16;

pub(super) fn show(selection: &[u8], report: impl Fn(&str)) -> Result<(), &'static str> {
    let (header, png) = selection
        .split_at_checked(HEADER_BYTES)
        .ok_or("Изображение не получено")?;
    let image = Image::from_encoded(Data::new_copy(png)).ok_or("Не удалось открыть выделение")?;
    let size = |offset| i32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
    if image.width() != size(8) || image.height() != size(12) {
        return Err("Не удалось определить границы выделения");
    }
    let source = screen_ocr::recognize_for_translation(png)?;
    report("Переводим текст…");
    let translation = translate(&source)?;
    let blocks = position_translation(&source, &translation);
    let frame = render(&image, &blocks).ok_or("Не удалось подготовить слой перевода")?;

    let mut child = screen_search::powershell_script(include_str!("../assets/screen_translation.ps1"))
        .ok_or("Не удалось открыть слой перевода")?
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Не удалось открыть слой перевода")?;
    let write = child.stdin.take().ok_or("Не удалось передать перевод").and_then(|mut pipe| {
        pipe.write_all(header)
            .and_then(|_| pipe.write_all(frame.as_bytes()))
            .map_err(|_| "Не удалось передать перевод")
    });
    if let Err(error) = write {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    report("Esc — закрыть перевод");
    if child.wait().is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err("Не удалось показать перевод")
    }
}


static LIVE_STATE: AtomicU8 = AtomicU8::new(0);
const LIVE_RUNNING: u8 = 1;
const LIVE_STOPPING: u8 = 2;

pub(super) fn live_active() -> bool {
    LIVE_STATE.load(Ordering::Acquire) != 0
}

pub(super) fn stop_live() {
    let _ = LIVE_STATE.compare_exchange(
        LIVE_RUNNING, LIVE_STOPPING, Ordering::AcqRel, Ordering::Acquire,
    );
}

enum Capture {
    Closed,
    Unchanged,
    Changed,
}

struct LiveOverlay {
    tiles: live_tiles::Tiles,
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl LiveOverlay {
    fn open(area: &[u8]) -> Result<Self, &'static str> {
        const ERROR: &str = "Не удалось открыть живой перевод";
        let mut child = screen_search::powershell_script(include_str!("../assets/screen_translation_live.ps1"))
            .ok_or(ERROR)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn().map_err(|_| ERROR)?;
        let mut overlay = Self {
            tiles: live_tiles::Tiles::default(),
            input: child.stdin.take().expect("piped input"),
            output: child.stdout.take().expect("piped output"),
            child,
        };
        let mut ready = [0];
        overlay.input.write_all(area).map_err(|_| ERROR)?;
        overlay.output.read_exact(&mut ready).map_err(|_| ERROR)?;
        if ready != [1] { return Err(ERROR); }
        Ok(overlay)
    }

    fn capture(&mut self, png: &mut Vec<u8>) -> Result<Capture, &'static str> {
        let mut length = [0; 4];
        if self.input.write_all(b"C").is_err() || self.output.read_exact(&mut length).is_err() {
            return Ok(Capture::Closed);
        }
        let length = i32::from_le_bytes(length);
        if length == 0 {
            return Ok(Capture::Unchanged);
        }
        if !(1..=64 * 1024 * 1024).contains(&length) {
            return Err("Область экрана недоступна");
        }
        png.resize(length as usize, 0);
        Ok(if self.output.read_exact(png).is_ok() { Capture::Changed } else { Capture::Closed })
    }
}

impl Drop for LiveOverlay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn show_live(
    area: &[u8], mode: screen_search::TranslationMode, report: impl Fn(&str),
) -> Result<(), &'static str> {
    let area: &[u8; HEADER_BYTES] = area.try_into().map_err(|_| "Область не выбрана")?;
    let width = i32::from_le_bytes(area[8..12].try_into().unwrap());
    let height = i32::from_le_bytes(area[12..16].try_into().unwrap());
    if width < 3 || height < 3 || i64::from(width) * i64::from(height) > 40_000_000 {
        return Err("Область слишком большая");
    }
    LIVE_STATE.store(LIVE_RUNNING, Ordering::Release);
    let translations = if mode == screen_search::TranslationMode::Monitor {
        LiveTranslations::Monitor(HashMap::new())
    } else {
        LiveTranslations::Area { source: String::new(), translation: String::new() }
    };
    let result = run_live(area, (width, height), translations, report);
    LIVE_STATE.store(0, Ordering::Release);
    result
}

enum LiveTranslations {
    Area { source: String, translation: String },
    Monitor(HashMap<String, String>),
}

impl LiveTranslations {
    fn visible(&self, source: &[screen_ocr::TextLine]) -> Vec<screen_ocr::TextLine> {
        match self {
            Self::Area { source: previous, translation }
                if !source.is_empty() && *previous == source_text(source) =>
            {
                position_translation(source, translation)
                    .into_iter()
                    .map(|block| screen_ocr::TextLine {
                        text: block.text.to_owned(),
                        bounds: block.bounds,
                    })
                    .collect()
            }
            Self::Area { .. } => Vec::new(),
            Self::Monitor(cache) => source.iter().filter_map(|line| {
                Some(screen_ocr::TextLine {
                    text: cache.get(line.text.trim())?.clone(),
                    bounds: line.bounds,
                })
            }).collect(),
        }
    }

    fn refresh(
        &mut self, source: &[screen_ocr::TextLine], mut request: impl FnMut(&[&str]) -> Result<String, &'static str>,
    ) -> Result<bool, &'static str> {
        if source.is_empty() {
            return Ok(false);
        }
        match self {
            Self::Area { source: previous, translation } => {
                let current = source_text(source);
                if *previous == current {
                    return Ok(false);
                }
                let lines: Vec<_> = source.iter().map(|line| line.text.as_str()).collect();
                *translation = request(&lines)?;
                *previous = current;
            }
            Self::Monitor(cache) => {
                if cache.len() > 2_048 {
                    let live_lines: HashSet<_> = source.iter().map(|line| line.text.trim()).collect();
                    cache.retain(|line, _| live_lines.contains(line.as_str()));
                }
                let mut unique = HashSet::new();
                let missing: Vec<_> = source.iter()
                    .map(|line| line.text.trim())
                    .filter(|&line| !cache.contains_key(line) && unique.insert(line))
                    .take(32)
                    .collect();
                if missing.is_empty() {
                    return Ok(false);
                }
                let translated = request(&missing)?;
                let lines: Vec<_> = translated.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
                if lines.len() == missing.len() {
                    cache.extend(missing.into_iter().zip(lines)
                        .map(|(original, translated)| (original.to_owned(), translated.to_owned())));
                } else if missing.len() == 1 {
                    cache.insert(missing[0].to_owned(), translated);
                } else {
                    // A merged response cannot be placed reliably. Retry only the missing strings.
                    for original in missing {
                        cache.insert(original.to_owned(), request(&[original])?);
                    }
                }
            }
        }
        Ok(true)
    }
}

fn present_live(
    overlay: &mut LiveOverlay, size: (i32, i32), displayed: &mut Vec<screen_ocr::TextLine>,
    visible: Vec<screen_ocr::TextLine>,
) -> Result<bool, &'static str> {
    if *displayed == visible {
        return Ok(true);
    }
    let packet = overlay.tiles.update(size, &visible).ok_or("Не удалось обновить слой перевода")?;
    let presented = overlay.input.write_all(&packet).is_ok();
    *displayed = visible;
    Ok(presented)
}

fn run_live(
    area: &[u8; HEADER_BYTES], size: (i32, i32), mut translations: LiveTranslations, report: impl Fn(&str),
) -> Result<(), &'static str> {
    let mut ocr = screen_ocr::LiveRecognizer::new()?;
    let mut overlay = LiveOverlay::open(area)?;
    report("Живой перевод · Esc");
    let mut previous = Vec::new();
    let mut frame = Vec::new();
    let mut pending_ocr = false;
    let mut source = Vec::new();
    let mut displayed = Vec::new();
    let agent = translation_agent();
    let mut retry_at = Instant::now();

    while LIVE_STATE.load(Ordering::Acquire) == LIVE_RUNNING {
        let captured = overlay.capture(&mut frame)?;
        if matches!(captured, Capture::Closed) { break; }
        if LIVE_STATE.load(Ordering::Acquire) != LIVE_RUNNING {
            break;
        }
        if matches!(captured, Capture::Changed) {
            pending_ocr = frame != previous;
        }
        if pending_ocr {
            if let Ok(lines) = ocr.recognize(&frame) {
                source.clear();
                source.extend(lines.iter().filter(|line| line.text.chars().any(char::is_alphabetic)).cloned());
                std::mem::swap(&mut frame, &mut previous);
                pending_ocr = false;
            }
        }
        if LIVE_STATE.load(Ordering::Acquire) != LIVE_RUNNING
            || !overlay.child.try_wait().is_ok_and(|status| status.is_none())
        {
            break;
        }
        if !present_live(&mut overlay, size, &mut displayed, translations.visible(&source))? {
            break;
        }
        if Instant::now() >= retry_at {
            let mut running = || LIVE_STATE.load(Ordering::Acquire) == LIVE_RUNNING
                && overlay.child.try_wait().is_ok_and(|status| status.is_none());
            let result = translations.refresh(&source, |lines| {
                translate_while(lines, &agent, &mut running)
            });
            if !running() {
                break;
            }
            match result {
                Ok(true) => {
                    retry_at = Instant::now() + Duration::from_secs(2);
                    report("Живой перевод · Esc");
                }
                Ok(false) => {}
                Err(error) => {
                    report(error);
                    retry_at = Instant::now() + Duration::from_secs(20);
                }
            }
            if !present_live(&mut overlay, size, &mut displayed, translations.visible(&source))? {
                break;
            }
        }

        for _ in 0..10 {
            if LIVE_STATE.load(Ordering::Acquire) != LIVE_RUNNING { break; }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}
fn source_text(lines: &[screen_ocr::TextLine]) -> String {
    lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n")
}

fn translation_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(8))
        .redirects(0)
        .build()
}

fn translate(lines: &[screen_ocr::TextLine]) -> Result<String, &'static str> {
    let source: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
    translate_while(&source, &translation_agent(), || true)
}

fn translate_while(
    lines: &[&str], agent: &ureq::Agent, mut running: impl FnMut() -> bool,
) -> Result<String, &'static str> {
    const CHUNK_BYTES: usize = 3_600;
    let mut chunk = String::new();
    let mut result = String::new();
    for line in lines {
        if chunk.len() + line.len() + 1 > CHUNK_BYTES && !chunk.is_empty() {
            if !running() { return Err("Перевод остановлен"); }
            result.push_str(translate_chunk(agent, chunk.trim_end())?.trim_end());
            result.push('\n');
            chunk.clear();
        }
        chunk.push_str(line);
        chunk.push('\n');
    }
    if !running() { return Err("Перевод остановлен"); }
    result.push_str(&translate_chunk(agent, chunk.trim_end())?);
    Ok(result)
}

fn translate_chunk(agent: &ureq::Agent, text: &str) -> Result<String, &'static str> {
    let mut url = Url::parse("https://translate.googleapis.com/translate_a/single")
        .expect("valid Google translation URL");
    url.query_pairs_mut()
        .append_pair("client", "gtx")
        .append_pair("sl", "auto")
        .append_pair("tl", "ru")
        .append_pair("dt", "t")
        .append_pair("q", text);
    if url.as_str().len() > 12_000 {
        return Err("Много текста · выдели меньшую область");
    }
    let response = agent.get(url.as_str())
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(429, _) => "Лимит переводов · попробуй позже",
            _ => "Сервис перевода недоступен",
        })?;
    let response: Value = serde_json::from_reader(response.into_reader().take(256 * 1024))
        .map_err(|_| "Не удалось прочитать перевод")?;
    translation_text(&response).ok_or("Перевод не получен")
}

fn translation_text(response: &Value) -> Option<String> {
    let mut text = String::new();
    for segment in response.get(0)?.as_array()? {
        if let Some(part) = segment.get(0).and_then(Value::as_str) {
            text.push_str(part);
        }
    }
    (!text.trim().is_empty()).then_some(text)
}

struct Block<'a> {
    text: &'a str,
    bounds: [f32; 4],
}

fn position_translation<'a>(source: &[screen_ocr::TextLine], translation: &'a str) -> Vec<Block<'a>> {
    let lines: Vec<_> = translation.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if lines.len() == source.len() {
        return source.iter().zip(lines)
            .map(|(line, text)| Block { text, bounds: line.bounds })
            .collect();
    }

    let mut bounds = [1.0_f32, 1.0, 0.0, 0.0];
    for line in source {
        bounds[0] = bounds[0].min(line.bounds[0]);
        bounds[1] = bounds[1].min(line.bounds[1]);
        bounds[2] = bounds[2].max(line.bounds[2]);
        bounds[3] = bounds[3].max(line.bounds[3]);
    }
    vec![Block { text: translation, bounds }]
}

fn block_rect(bounds: [f32; 4], (w, h): (i32, i32)) -> Rect {
    let (width, height) = (w as f32, h as f32);
    let [left, top, right, bottom] = bounds;
    Rect::from_ltrb(
        (left * width - 3.0).max(0.0),
        (top * height - 2.0).max(0.0),
        (right * width + 3.0).min(width),
        (bottom * height + 2.0).min(height),
    )
}

fn draw_block(
    canvas: &skia_safe::Canvas, typeface: &skia_safe::Typeface, rect: Rect, text: &str,
) {
    canvas.save();
    canvas.clip_rect(rect, None, false);
    rounded(canvas, rect, 2.0, Color::from_rgb(19, 20, 22));
    let space = (rect.width() - 4.0).max(1.0);
    let mut size = (rect.height() - 3.0).clamp(7.0, 32.0);
    let (font, lines, step) = loop {
        let style = Font::from_typeface(typeface.clone(), size);
        let step = size * 1.17;
        let max_lines = ((rect.height() / step).floor() as usize).max(1);
        if let Some(lines) = wrap_full_text(&style, text, space, max_lines) {
            break (style, lines, step);
        }
        if size <= 7.0 {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let fitted = fit_label(&style, &text, space);
            break (style, vec![fitted], step);
        }
        size = (size - 1.0).max(7.0);
    };
    let mut baseline = rect.center_y() - step * (lines.len().saturating_sub(1) as f32) / 2.0
        + font.size() * 0.32;
    for line in lines {
        draw_label(canvas, &font, &line, rect.left + 2.0, baseline, Color::WHITE);
        baseline += step;
    }
    canvas.restore();
}

fn render(image: &Image, blocks: &[Block<'_>]) -> Option<Data> {
    let size = (image.width(), image.height());
    let mut surface = skia_safe::surfaces::raster_n32_premul(size)?;
    let font = FontMgr::default().match_family_style("Segoe UI", FontStyle::normal())?;
    let canvas = surface.canvas();
    canvas.draw_image(image, (0.0, 0.0), Some(&Paint::default()));
    for block in blocks {
        draw_block(canvas, &font, block_rect(block.bounds, size), block.text);
    }
    surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "requests Google Translate using a generated image"]
    fn generated_selection_reaches_native_overlay() {
        let mut photo = skia_safe::surfaces::raster_n32_premul((440, 150)).unwrap();
        let typeface = FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap();
        let font = Font::from_typeface(typeface, 26.0);
        photo.canvas().clear(Color::WHITE);
        photo.canvas().draw_str("Good morning", (24, 50), &font, &Paint::default());
        photo.canvas().draw_str("Please wait here", (24, 110), &font, &Paint::default());
        let image = photo.image_snapshot();
        let input = image.encode(None, EncodedImageFormat::PNG, None).unwrap();
        let source = screen_ocr::recognize_for_translation(input.as_bytes()).unwrap();
        assert_eq!(source.len(), 2);
        let translated = translate(&source).unwrap();
        assert!(translated.chars().any(|c| matches!(c, 'А'..='я')));
        let blocks = position_translation(&source, &translated);
        assert_eq!(blocks.len(), 2);
        let rendered = render(&image, &blocks).unwrap();

        let script = include_str!("../assets/screen_translation.ps1");
        let mut overlay = screen_search::powershell_script(&format!("& {{\n{script}\n}} -SelfTest"))
            .unwrap()
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = overlay.stdin.take().unwrap();
        for value in [-450_i32, 60, image.width(), image.height()] {
            stdin.write_all(&value.to_le_bytes()).unwrap();
        }
        stdin.write_all(rendered.as_bytes()).unwrap();
        drop(stdin);
        assert!(overlay.wait().unwrap().success());
    }

    #[test]
    fn monitor_requests_only_new_lines_and_reuses_moved_ones() {
        let line = |text: &str, y| screen_ocr::TextLine {
            text: text.to_owned(),
            bounds: [0.1, y, 0.8, y + 0.1],
        };
        let first = [line("Settings", 0.1), line("Loading", 0.3)];
        let mut translations = LiveTranslations::Monitor(HashMap::new());
        assert!(translations.refresh(&first, |missing| {
            assert_eq!(missing, ["Settings", "Loading"]);
            Ok("Настройки\nЗагрузка".into())
        }).unwrap());

        let second = [line("Settings", 0.2), line("Done", 0.4), line("Done", 0.6)];
        let visible = translations.visible(&second);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0], line("Настройки", 0.2));
        assert!(translations.refresh(&second, |missing| {
            assert_eq!(missing, ["Done"]);
            Ok("Готово".into())
        }).unwrap());
        assert_eq!(translations.visible(&second), [
            line("Настройки", 0.2), line("Готово", 0.4), line("Готово", 0.6),
        ]);

        assert!(!translations.refresh(&first, |_| panic!("cached lines were requested")).unwrap());
        assert_eq!(translations.visible(&first)[1], line("Загрузка", 0.3));
    }

    #[test]
    fn translation_stays_over_source_rows() {
        let source = [
            screen_ocr::TextLine { text: "Good morning".into(), bounds: [0.1, 0.2, 0.7, 0.3] },
            screen_ocr::TextLine { text: "Please wait here".into(), bounds: [0.2, 0.6, 0.8, 0.7] },
        ];
        let response = json!([[["Доброе утро\n", source[0].text], ["Подождите здесь", source[1].text]]]);
        let text = translation_text(&response).unwrap();
        let blocks = position_translation(&source, &text);
        assert_eq!(blocks[0].bounds, source[0].bounds);
        assert_eq!(blocks[1].text, "Подождите здесь");
        assert_eq!(blocks[1].bounds, source[1].bounds);
        let reflowed = position_translation(&source, "Доброе утро, подождите здесь");
        assert_eq!(reflowed[0].bounds, [0.1, 0.2, 0.8, 0.7]);

        let mut photo = skia_safe::surfaces::raster_n32_premul((320, 160)).unwrap();
        photo.canvas().clear(Color::RED);
        let png = render(&photo.image_snapshot(), &blocks).unwrap();
        let frame = Image::from_encoded(png).unwrap();
        let info = skia_safe::ImageInfo::new(
            (1, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Opaque, None,
        );
        let mut pixel = [0_u8; 4];
        assert!(frame.read_pixels(&info, &mut pixel, 4, (60, 35), skia_safe::image::CachingHint::Disallow));
        assert_eq!(pixel, [19, 20, 22, 255]);
        assert!(frame.read_pixels(&info, &mut pixel, 4, (60, 72), skia_safe::image::CachingHint::Disallow));
        assert_eq!(pixel, [255, 0, 0, 255]);
    }
}

#[cfg(test)]
pub(crate) fn benchmark_live_translation(
    display_size: (i32, i32), frames: &[skia_safe::Data], monitor: bool,
    mut measure: impl FnMut(&mut dyn FnMut(usize)),
) {
    let mut translations = if monitor {
        LiveTranslations::Monitor(HashMap::new())
    } else {
        LiveTranslations::Area { source: String::new(), translation: String::new() }
    };
    let mut tiles = live_tiles::Tiles::default();
    let mut ocr = screen_ocr::LiveRecognizer::new().unwrap();
    let mut last_frame = None;
    let mut sequence = 0;
    measure(&mut |index| {
        let frame = index % frames.len();
        if last_frame == Some(frame) {
            return;
        }
        last_frame = Some(frame);
        let source = ocr.recognize(frames[frame].as_bytes()).unwrap();
        translations.refresh(source, |lines| {
            sequence += 1;
            Ok(lines.iter().enumerate().map(|(index, _)| {
                format!("Тестовый перевод строки №{}", index + 1)
            }).collect::<Vec<_>>().join("\n"))
        }).unwrap();
        let visible = translations.visible(source);
        assert_eq!(visible.len(), source.len());
        std::hint::black_box(tiles.update(display_size, &visible).unwrap());
    });
    if monitor && !frames.is_empty() {
        assert!(sequence <= frames.len(), "a cached frame requested translation again");
    }
}
