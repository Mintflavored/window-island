use super::*;
use std::{collections::hash_map::DefaultHasher, hash::Hasher};
use windows::core::Array;

const FULL_REFRESH: u8 = 12;
const CONTEXT_PIXELS: usize = 26;
const EDGE_PADDING: usize = 6;
const TILE: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn width(self) -> usize {
        self.right - self.left
    }

    fn height(self) -> usize {
        self.bottom - self.top
    }

    fn pixels(self) -> usize {
        self.width() * self.height()
    }

    fn pad(self, amount: usize, size: (usize, usize)) -> Self {
        Self {
            left: self.left.saturating_sub(amount),
            top: self.top.saturating_sub(amount),
            right: (self.right + amount).min(size.0),
            bottom: (self.bottom + amount).min(size.1),
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    fn from_bounds(bounds: [f32; 4], (width, height): (usize, usize)) -> Self {
        let [left, top, right, bottom] = bounds;
        Self {
            left: (left * width as f32).floor() as usize,
            top: (top * height as f32).floor() as usize,
            right: ((right * width as f32).ceil() as usize).min(width),
            bottom: ((bottom * height as f32).ceil() as usize).min(height),
        }
    }

    fn overlap(self, other: Self) -> usize {
        self.right
            .min(other.right)
            .saturating_sub(self.left.max(other.left))
            * self
                .bottom
                .min(other.bottom)
                .saturating_sub(self.top.max(other.top))
    }

    fn near_crop_edge(self, (width, height): (usize, usize), crop: Self) -> bool {
        (crop.left > 0 && self.left <= EDGE_PADDING)
            || (crop.top > 0 && self.top <= EDGE_PADDING)
            || (crop.right < width && self.right + EDGE_PADDING >= crop.width())
            || (crop.bottom < height && self.bottom + EDGE_PADDING >= crop.height())
    }
}

struct Frame {
    size: (usize, usize),
    pixels: Array<u8>,
}

impl Frame {
    fn read(decoder: &BitmapDecoder, limit: u32) -> windows::core::Result<Self> {
        let size = fit_size(decoder.PixelWidth()?, decoder.PixelHeight()?, limit, 1);
        let operation = decoder.GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &bitmap_transform(size)?,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?;
        let pixels = block_on(operation.into_future())?.DetachPixelData()?;
        let size = (size.0 as usize, size.1 as usize);
        if pixels.len() != size.0 * size.1 * 4 {
            return Err(windows::core::Error::empty());
        }
        Ok(Self { size, pixels })
    }

    fn crop(&self, area: Area) -> Vec<u8> {
        let stride = self.size.0 * 4;
        let mut pixels = Vec::with_capacity(area.pixels() * 4);
        for row in self
            .pixels
            .chunks_exact(stride)
            .take(area.bottom)
            .skip(area.top)
        {
            pixels.extend_from_slice(&row[area.left * 4..area.right * 4]);
        }
        pixels
    }
}

fn fingerprints(pixels: &[u8], (width, height): (usize, usize)) -> Vec<u64> {
    let stride = width * 4;
    let mut result = Vec::with_capacity(width.div_ceil(TILE) * height.div_ceil(TILE));
    for top in (0..height).step_by(TILE) {
        let bottom = (top + TILE).min(height);
        for left in (0..width).step_by(TILE) {
            let right = (left + TILE).min(width);
            let mut hash = DefaultHasher::new();
            for y in top..bottom {
                let row = y * stride;
                hash.write(&pixels[row + left * 4..row + right * 4]);
            }
            result.push(hash.finish());
        }
    }
    result
}

fn changes(previous: &[u64], current: &[u64], (width, height): (usize, usize)) -> Option<Area> {
    let columns = width.div_ceil(TILE);
    let mut dirty = None;
    for (index, (old, new)) in previous.iter().zip(current).enumerate() {
        if old == new {
            continue;
        }
        let left = index % columns * TILE;
        let top = index / columns * TILE;
        let tile = Area {
            left,
            top,
            right: (left + TILE).min(width),
            bottom: (top + TILE).min(height),
        };
        let expanded = dirty.map_or(tile, |area: Area| area.union(tile));
        dirty = Some(expanded);
        if expanded.pixels() > width * height / 3 {
            break;
        }
    }
    dirty
}

fn crop_plan(dirty: Area, size: (usize, usize), lines: &[TextLine]) -> Option<(Area, Vec<usize>)> {
    let mut crop = dirty.pad(CONTEXT_PIXELS, size);
    let line_areas: Vec<_> = lines
        .iter()
        .map(|line| Area::from_bounds(line.bounds, size))
        .collect();
    loop {
        if crop.pixels() > size.0 * size.1 / 3 {
            return None;
        }
        let expanded = line_areas
            .iter()
            .filter(|&&line| crop.intersects(line))
            .fold(crop, |area, &line| {
                area.union(line.pad(EDGE_PADDING * 2, size))
            });
        if expanded == crop {
            break;
        }
        crop = expanded;
    }

    let affected: Vec<_> = line_areas
        .iter()
        .enumerate()
        .filter_map(|(index, &area)| crop.intersects(area).then_some(index))
        .collect();
    (!affected.is_empty()).then_some((crop, affected))
}

fn match_crop_lines(
    previous: &[TextLine],
    affected: &[usize],
    lines: Vec<TextLine>,
    size: (usize, usize),
    crop: Area,
) -> Option<Vec<(usize, TextLine)>> {
    if lines.len() != affected.len() {
        return None;
    }
    let crop_size = (crop.width(), crop.height());
    let mut matched = Vec::with_capacity(lines.len());
    for line in lines {
        if Area::from_bounds(line.bounds, crop_size).near_crop_edge(size, crop) {
            return None;
        }
        let line = locate_in_frame(line, crop, size);
        let bounds = Area::from_bounds(line.bounds, size);
        let mut best = None;
        let mut tied = false;
        for &index in affected {
            let old = Area::from_bounds(previous[index].bounds, size);
            let area = bounds.overlap(old);
            if area == 0 || area * 3 < bounds.pixels().min(old.pixels()) {
                continue;
            }
            if best.is_none_or(|(_, score)| area > score) {
                best = Some((index, area));
                tied = false;
            } else if best.is_some_and(|(_, score)| area == score) {
                tied = true;
            }
        }
        let (index, _) = best?;
        if tied || matched.iter().any(|(used, _)| *used == index) {
            return None;
        }
        matched.push((index, line));
    }
    Some(matched)
}

fn locate_in_frame(mut line: TextLine, crop: Area, (width, height): (usize, usize)) -> TextLine {
    let project_x = |x| (crop.left as f32 + x * crop.width() as f32) / width as f32;
    let project_y = |y| (crop.top as f32 + y * crop.height() as f32) / height as f32;
    let [left, top, right, bottom] = line.bounds;
    line.bounds = [
        project_x(left),
        project_y(top),
        project_x(right),
        project_y(bottom),
    ];
    line
}

pub(in crate::screen_ocr) struct State {
    size: Option<(usize, usize)>,
    previous: Vec<u64>,
    lines: Vec<TextLine>,
    partial_updates: u8,
}

impl State {
    pub(in crate::screen_ocr) fn new() -> Self {
        Self {
            size: None,
            previous: Vec::new(),
            lines: Vec::new(),
            partial_updates: 0,
        }
    }

    pub(in crate::screen_ocr) fn update(
        &mut self,
        decoder: &BitmapDecoder,
        engines: &[(LanguageChoice, OcrEngine)],
        limit: u32,
    ) -> windows::core::Result<&[TextLine]> {
        let frame = Frame::read(decoder, limit)?;
        let signatures = fingerprints(&frame.pixels, frame.size);
        if self.size == Some(frame.size) {
            let Some(dirty) = changes(&self.previous, &signatures, frame.size) else {
                return Ok(&self.lines);
            };
            if self.partial_updates < FULL_REFRESH {
                let plan = crop_plan(dirty, frame.size, &self.lines);
                if let Some((crop, removed)) = plan {
                    let recognized = software_bitmap(
                        (crop.width() as u32, crop.height() as u32),
                        &frame.crop(crop),
                    )
                    .and_then(|bitmap| best_result(engines, &bitmap));
                    if let Ok(lines) = recognized {
                        if let Some(changes) =
                            match_crop_lines(&self.lines, &removed, lines, frame.size, crop)
                        {
                            for (index, line) in changes {
                                let old = &self.lines[index];
                                let old_bounds = Area::from_bounds(old.bounds, frame.size);
                                let moved = dirty.intersects(old_bounds)
                                    && old_bounds != Area::from_bounds(line.bounds, frame.size);
                                if old.text != line.text || moved {
                                    self.lines[index] = line;
                                }
                            }
                            self.partial_updates += 1;
                            self.previous = signatures;
                            return Ok(&self.lines);
                        }
                    }
                }
            }
        }
        let bitmap = software_bitmap((frame.size.0 as u32, frame.size.1 as u32), &frame.pixels)?;
        let mut lines = best_result(engines, &bitmap)?;
        if lines.is_empty() {
            lines = recognize_contrast(engines, decoder, limit)?;
        }
        self.partial_updates = 0;
        self.size = Some(frame.size);
        self.previous = signatures;
        self.lines = lines;
        Ok(&self.lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, bounds: [f32; 4]) -> TextLine {
        TextLine {
            text: text.into(),
            bounds,
        }
    }

    #[test]
    #[ignore = "uses the installed Windows OCR languages on generated text"]
    fn native_incremental_ocr_keeps_small_text_and_separate_columns() {
        use skia_safe::{surfaces, Color, EncodedImageFormat, Font, FontMgr, FontStyle, Paint};
        let fixture = |number: u32, shift: f32, size: (i32, i32)| {
            let mut surface = surfaces::raster_n32_premul(size).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::WHITE);
            let font = Font::from_typeface(
                FontMgr::default()
                    .match_family_style("Segoe UI", FontStyle::normal())
                    .unwrap(),
                18.0,
            );
            let (width, height) = size;
            for (text, x, y) in [
                ("Travel information".to_owned(), 40.0, 60.0),
                (format!("Platform {number}"), 40.0, 234.0),
                (
                    "Read all the station signs".to_owned(),
                    40.0,
                    height as f32 * 0.72,
                ),
                (
                    "Tickets and schedules".to_owned(),
                    width as f32 * 0.65,
                    92.0,
                ),
                (
                    "Please wait here".to_owned(),
                    width as f32 * 0.65,
                    height as f32 * 0.8,
                ),
            ] {
                canvas.draw_str(text, (x, y + shift), &font, &Paint::default());
            }
            surface
                .image_snapshot()
                .encode(None, EncodedImageFormat::PNG, None)
                .unwrap()
        };
        let size = (1920, 1080);
        let mut recognizer = LiveRecognizer::new().unwrap();
        let initial_image = fixture(123, 0.0, size);
        let initial = recognizer
            .recognize(initial_image.as_bytes())
            .unwrap()
            .to_vec();
        assert!(
            initial.iter().any(|line| line.text.contains("123")),
            "{initial:?}"
        );

        let changed_image = fixture(456, 0.0, size);
        let changed = recognizer
            .recognize(changed_image.as_bytes())
            .unwrap()
            .to_vec();
        assert_eq!(recognizer.state.partial_updates, 1, "{changed:?}");
        assert!(
            changed.iter().any(|line| line.text.contains("456")),
            "{changed:?}"
        );
        assert!(!changed.iter().any(|line| line.text.contains("123")));
        for line in initial.iter().filter(|line| !line.text.contains("123")) {
            assert!(changed.contains(line), "untouched line changed: {line:?}");
        }
        let complete = recognize_for_translation(changed_image.as_bytes()).unwrap();
        assert_eq!(plain_text(&changed), plain_text(&complete));

        let scrolled = fixture(765, 105.0, size);
        let moved = recognizer.recognize(scrolled.as_bytes()).unwrap();
        assert!(
            moved.iter().any(|line| line.text.contains("765")),
            "{moved:?}"
        );
        assert_eq!(recognizer.state.partial_updates, 0);

        let dim_change = fixture(246, 0.0, (1280, 900));
        let resized = recognizer.recognize(dim_change.as_bytes()).unwrap();
        assert!(
            resized.iter().any(|line| line.text.contains("246")),
            "{resized:?}"
        );
        assert_eq!(recognizer.state.size, Some((1280, 900)));
    }

    #[test]
    fn cropped_rows_keep_their_order_across_interleaved_columns() {
        let size = (1000, 1000);
        let previous = [
            line("First", [0.1, 0.1, 0.3, 0.2]),
            line("Other column", [0.6, 0.1, 0.85, 0.2]),
            line("Third", [0.1, 0.3, 0.3, 0.4]),
        ];
        let dirty = Area {
            left: 150,
            top: 150,
            right: 200,
            bottom: 350,
        };
        let (crop, affected) = crop_plan(dirty, size, &previous).unwrap();
        assert_eq!(affected, [0, 2]);
        let relative = |index: usize, result: &str| {
            let [x1, y1, x2, y2] = previous[index].bounds;
            let x = |v| (v * size.0 as f32 - crop.left as f32) / crop.width() as f32;
            let y = |v| (v * size.1 as f32 - crop.top as f32) / crop.height() as f32;
            line(result, [x(x1), y(y1), x(x2), y(y2)])
        };
        let matched = match_crop_lines(
            &previous,
            &affected,
            vec![relative(2, "Third changed"), relative(0, "First changed")],
            size,
            crop,
        )
        .unwrap();
        assert_eq!(matched[0].0, 2);
        assert_eq!(matched[1].0, 0);
        assert_eq!(matched[0].1.text, "Third changed");
    }

    #[test]
    fn dirty_crop_includes_the_changed_line_and_spares_other_columns() {
        let size = (800, 600);
        let old = vec![255_u8; size.0 * size.1 * 4];
        let mut new = old.clone();
        let idx = (181 * size.0 + 300) * 4;
        new[idx] = 0;
        let old = fingerprints(&old, size);
        let new = fingerprints(&new, size);
        let dirty = changes(&old, &new, size).unwrap();
        assert_eq!(
            dirty,
            Area {
                left: 288,
                top: 168,
                right: 312,
                bottom: 192
            }
        );
        assert!(changes(&old, &old, size).is_none());
        let lines = [
            line("Title", [0.1, 0.08, 0.38, 0.12]),
            line("Platform 1", [0.1, 0.29, 0.39, 0.32]),
            line("Separate column", [0.65, 0.29, 0.91, 0.32]),
        ];
        let (crop, replaced) = crop_plan(dirty, size, &lines).unwrap();
        assert_eq!(replaced, [1]);
        assert!(crop.left <= 80 && crop.right < 520);
        let projected = locate_in_frame(line("Platform 2", [0.0, 0.0, 1.0, 1.0]), crop, size);
        assert!((projected.bounds[0] * size.0 as f32 - crop.left as f32).abs() < 0.01);
        assert!((projected.bounds[3] * size.1 as f32 - crop.bottom as f32).abs() < 0.01);
        let scroll = Area {
            left: 0,
            top: 0,
            right: 800,
            bottom: 510,
        };
        assert!(crop_plan(scroll, size, &lines).is_none());
    }
}
