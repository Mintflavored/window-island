use std::{sync::Arc, time::{Duration, Instant}};

use skia_safe::{Canvas, Color, Image, Matrix, Paint, Point, RRect, Rect};

use crate::{media, paint_cover};

pub(super) const DURATION: Duration = Duration::from_millis(440);

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Direction {
    #[default]
    Next,
    Previous,
}

impl Direction {
    fn step(self) -> isize {
        match self { Self::Next => 1, Self::Previous => -1 }
    }
}

struct Entry {
    identity: [String; 4],
    cover: Option<Arc<media::Cover>>,
}

impl Entry {
    fn new(track: &media::Track) -> Self {
        Self { identity: Self::identity(track).map(str::to_owned), cover: None }
    }

    fn identity(track: &media::Track) -> [&str; 4] {
        [&track.source, &track.title, &track.artist, &track.album]
    }

    fn matches(&self, track: &media::Track) -> bool {
        self.identity.each_ref().map(String::as_str) == Self::identity(track)
    }
}

#[derive(Default)]
pub(super) struct History {
    entries: Vec<Entry>,
    cursor: usize,
    command: Option<(Direction, Instant)>,
    direction: Option<Direction>,
}

impl History {
    pub fn request(&mut self, direction: Direction, now: Instant) {
        self.command = Some((direction, now + Duration::from_secs(3)));
    }

    pub fn select(&mut self, track: Option<&media::Track>, direction_hint: Option<Direction>, now: Instant) {
        let Some(track) = track else {
            *self = Self::default();
            return;
        };
        if self.entries.get(self.cursor).is_none_or(|entry| entry.identity[0] != track.source) {
            *self = Self { entries: vec![Entry::new(track)], ..Self::default() };
            return;
        }
        if self.entries[self.cursor].matches(track) {
            return;
        }
        let left = self.entries[..self.cursor].iter().rposition(|entry| entry.matches(track));
        let right = (self.cursor + 1..self.entries.len()).find(|&index| self.entries[index].matches(track));
        let inferred = match (left, right) {
            (Some(_), None) => Some(Direction::Previous),
            (None, Some(_)) => Some(Direction::Next),
            _ => None,
        };
        // Media players can publish the new timeline before they publish the new identity.
        // Consume an explicit direction only once a different track is identified.
        self.direction = self.command.take().filter(|(_, deadline)| now <= *deadline)
            .map(|(direction, _)| direction)
            .or(direction_hint)
            .or(inferred);
        match self.direction.unwrap_or_default() {
            Direction::Previous => {
                if let Some(left) = left {
                    self.cursor = left;
                } else {
                    self.entries.insert(self.cursor, Entry::new(track));
                }
            }
            Direction::Next => {
                if let Some(right) = right {
                    self.cursor = right;
                } else {
                    self.entries.truncate(self.cursor + 1);
                    self.entries.push(Entry::new(track));
                    self.cursor += 1;
                }
            }
        }
        if self.entries.len() > 12 {
            if self.cursor > 0 {
                self.entries.remove(0);
                self.cursor -= 1;
            } else {
                self.entries.pop();
            }
        }
    }

    pub fn remember(&mut self, cover: &Arc<media::Cover>) {
        let Some(entry) = self.entries.get(self.cursor) else { return };
        if entry.cover.as_ref() == Some(cover) {
            return;
        }
        let preview = self.entries.iter().filter_map(|entry| entry.cover.as_ref())
            .find(|cached| *cached == cover).cloned().unwrap_or_else(|| media::Cover::preview(cover));
        self.entries[self.cursor].cover = Some(preview);
    }

    pub fn current_cover(&self) -> Option<Arc<media::Cover>> {
        self.entries.get(self.cursor)?.cover.clone()
    }

    fn artwork_at_history_offset(&self, offset: isize) -> Option<&Image> {
        self.entries.get(self.cursor.checked_add_signed(offset)?)?.cover.as_ref().map(|cover| &cover.image)
    }

    pub fn update(&self, artwork: Option<Arc<media::Cover>>, scroll: bool) -> Artwork {
        Artwork {
            artwork,
            scroll: scroll && self.direction.is_some(),
            direction: self.direction.unwrap_or_default(),
            cards: std::array::from_fn(|i| self.artwork_at_history_offset(i as isize - 3).cloned()),
        }
    }

}

pub(super) struct Artwork {
    pub artwork: Option<Arc<media::Cover>>,
    pub scroll: bool,
    direction: Direction,
    cards: [Option<Image>; 7],
}

impl Artwork {
    pub fn slide(mut self, previous: Option<&Image>, next: Option<&Image>, now: Instant) -> Slide {
        // Later tracks sit to the right. Advancing brings them in from that side.
        let previous_position = -self.direction.step();
        self.cards[3] = next.cloned();
        let scroll = self.scroll && previous.zip(next).is_some_and(|(a, b)| a.unique_id() != b.unique_id());
        if scroll {
            self.cards[(3 + previous_position) as usize] = previous.cloned();
        }
        Slide { cards: self.cards, previous: previous.cloned(), previous_position, scroll, start: now }
    }
}

pub(super) struct Slide {
    cards: [Option<Image>; 7],
    previous: Option<Image>,
    previous_position: isize,
    scroll: bool,
    start: Instant,
}

impl Slide {
    pub fn progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.start).as_secs_f32() / DURATION.as_secs_f32()).min(1.0)
    }

    pub fn draw(&self, canvas: &Canvas, slot: Rect, stage: Rect, progress: f32, opacity: f32) {
        let travel = travel_fraction(progress);
        let from = self.previous_position as f32;
        let old = self.previous.as_ref();
        let new = self.cards[3].as_ref();
        if old.is_none() || new.is_none() {
            if let Some(old) = old { paint_front(canvas, old, slot, opacity * (1.0 - travel)); }
            if let Some(new) = new { paint_front(canvas, new, slot, opacity * travel); }
            return;
        }
        let cards = self.cards.each_ref().map(Option::as_ref);
        if !self.scroll {
            let old = old.unwrap();
            let new = new.unwrap();
            paint_front(canvas, new, slot, opacity);
            if old.unique_id() != new.unique_id() {
                paint_front(canvas, old, slot, opacity * (1.0 - travel));
            }
            return;
        }
        if progress <= 0.0 || progress >= 1.0 {
            paint_front(canvas, if progress <= 0.0 { old.unwrap() } else { new.unwrap() }, slot, opacity);
            return;
        }
        let side_visibility = ease(progress / 0.22) * ease((1.0 - progress) / 0.38);
        draw(canvas, slot, stage, cards, from * (1.0 - travel), opacity, side_visibility);
    }
}

pub(super) fn travel_fraction(progress: f32) -> f32 {
    ease(progress)
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn width(distance: f32) -> f32 {
    1.0 - 0.62 * ease(distance.abs())
}

// Pack the faces against one another. Each seam is shared by the two neighboring
// faces, and the maximum width-change rate stays below the seam travel rate.
fn edges(position: f32) -> [f32; 8] {
    let left = position.floor() as i32;
    let hinge = (left + 4) as usize;
    let mut edges = [0.0; 8];
    edges[hinge] = 0.5 + left as f32 - position;
    for i in (0..hinge).rev() {
        edges[i] = edges[i + 1] - width(i as f32 - 3.0 - position);
    }
    for i in hinge..7 {
        edges[i + 1] = edges[i] + width(i as f32 - 3.0 - position);
    }
    edges
}

fn face_insets(offset: f32) -> [f32; 2] {
    let turn = ease(offset.abs());
    let near = 0.025 * turn;
    let far = 0.26 * turn;
    // The inside edge recedes from the camera, so the face turns toward the center.
    if offset < 0.0 { [near, far] } else { [far, near] }
}

pub(super) fn paint_front(canvas: &Canvas, image: &Image, rect: Rect, opacity: f32) {
    canvas.save();
    canvas.clip_rrect(RRect::new_rect_xy(rect, rect.width() * 0.29, rect.height() * 0.29), None, true);
    paint_cover(canvas, image, rect, opacity);
    canvas.restore();
}

fn draw(
    canvas: &Canvas, slot: Rect, stage: Rect, cards: [Option<&Image>; 7], position: f32, opacity: f32, side_visibility: f32,
) {
    if slot.is_empty() || opacity <= 0.001 { return; }
    let edges = edges(position);
    let draw_faces = |opacity: f32| {
        for (i, artwork) in cards.iter().enumerate() {
            let Some(image) = artwork else { continue };
            let left = edges[i];
            let right = edges[i + 1];
            let x0 = slot.center_x() + left * slot.width();
            let x1 = slot.center_x() + right * slot.width();
            if x1 <= stage.left - 1.0 || x0 >= stage.right + 1.0 { continue; }
            let offset = i as f32 - 3.0 - position;
            let side = offset.abs();
            let [a, b] = face_insets(offset).map(|inset| slot.height() * inset);
            let dst = [
                Point::new(x0, slot.top + a), Point::new(x1, slot.top + b),
                Point::new(x1, slot.bottom - b), Point::new(x0, slot.bottom - a),
            ];
            let src = [
                Point::new(slot.left, slot.top), Point::new(slot.right, slot.top),
                Point::new(slot.right, slot.bottom), Point::new(slot.left, slot.bottom),
            ];
            let Some(matrix) = Matrix::poly_to_poly(&src, &dst) else { continue };
            let focus = 1.0 - ease(side);
            let radius = slot.width() * (0.035 + 0.255 * focus * focus);
            canvas.save();
            canvas.concat(&matrix);
            canvas.clip_rrect(RRect::new_rect_xy(slot, radius, radius), None, true);
            // At rest only the centered cover remains. History cannot reappear at handoff.
            let side_fade = 1.0 - ease((side - 1.73) / 0.95);
            let fade = side_fade * (focus + (1.0 - focus) * side_visibility);
            paint_cover(canvas, image, slot, opacity * fade);
            if focus < 0.999 {
                let mut shade = Paint::default();
                shade.set_color(Color::from_argb((opacity * fade * 55.0 * (1.0 - focus)) as u8, 5, 6, 10));
                canvas.draw_rect(slot, &shade);
            }
            canvas.restore();
        }
    };

    canvas.save();
    canvas.clip_rect(stage, None, true);
    let reflection_top = slot.bottom + 0.5;
    let reflection_bottom = (reflection_top + slot.height() * 0.21).min(stage.bottom);
    let reflection = 0.30 * side_visibility;
    if reflection > 0.001 && reflection_bottom - reflection_top > 1.0 {
        let area = Rect::from_ltrb(stage.left, reflection_top, stage.right, reflection_bottom);
        canvas.save();
        canvas.clip_rect(area, None, true);
        canvas.save_layer_alpha_f(area, 1.0);
        canvas.save();
        canvas.translate((0.0, reflection_top + 0.78 * slot.bottom));
        canvas.scale((1.0, -0.78));
        draw_faces(opacity * reflection);
        canvas.restore();
        if let Some(shader) = skia_safe::gradient_shader::linear(
            ((0.0, reflection_top), (0.0, reflection_bottom)),
            [Color::WHITE, Color::TRANSPARENT].as_slice(), None, skia_safe::TileMode::Clamp, None, None,
        ) {
            let mut paint = Paint::default();
            paint.set_shader(shader);
            paint.set_blend_mode(skia_safe::BlendMode::DstIn);
            canvas.draw_rect(area, &paint);
        }
        canvas.restore();
        canvas.restore();
    }
    draw_faces(opacity);
    canvas.restore();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_with_mipmaps;
    use skia_safe::{EncodedImageFormat, Font, ImageInfo, surfaces};

    #[test]
    fn navigation_uses_the_command_or_the_observed_track_order() {
        let now = Instant::now();
        let track = |title: &str| media::Track {
            source: "fixture".into(), title: title.into(), artist: "artist".into(),
            album: "album".into(), playing: true, cover: None, position: 0,
            start: 0, end: 100_000_000, seekable: true,
        };
        let (a, b, c, d) = (track("A"), track("B"), track("C"), track("D"));
        let mut history = History::default();
        for entry in [&a, &b, &c] {
            history.select(Some(entry), None, now);
            assert!(!history.update(None, true).scroll);
        }
        history.select(Some(&a), None, now);
        assert_eq!(history.direction, Some(Direction::Previous));
        history.select(Some(&c), None, now);
        assert_eq!(history.direction, Some(Direction::Next));
        history.request(Direction::Previous, now);
        history.select(Some(&c), None, now + Duration::from_millis(100));
        history.select(Some(&d), None, now + Duration::from_millis(500));
        assert_eq!(history.update(None, true).direction, Direction::Previous);
        assert!(history.update(None, true).scroll);

        history.request(Direction::Previous, now);
        history.select(Some(&track("E")), Some(Direction::Next), now + Duration::from_secs(4));
        assert_eq!(history.direction, Some(Direction::Next));
    }

    #[test]
    fn history_shares_a_preview_for_tracks_with_the_same_cover() {
        let mut surface = surfaces::raster_n32_premul((300, 240)).unwrap();
        surface.canvas().clear(Color::BLUE);
        let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
        let cover = media::Cover::decode(png.as_bytes(), None).unwrap();
        let mut history = History::default();
        for title in ["First", "Second"] {
            let track = media::Track {
                source: "fixture".into(), title: title.into(), artist: "artist".into(),
                album: "album".into(), playing: true, cover: None, position: 0,
                start: 0, end: 100_000_000, seekable: true,
            };
            history.select(Some(&track), None, Instant::now());
            history.remember(&cover);
        }
        let first = history.entries[0].cover.as_ref().unwrap();
        let second = history.current_cover().unwrap();
        assert_eq!((second.image.width(), second.image.height()), (160, 128));
        assert!(Arc::ptr_eq(first, &second));
    }

    #[test]
    fn strip_moves_every_edge_in_one_direction() {
        let now = Instant::now();
        for (direction, expected_movement) in [(Direction::Next, -1.0), (Direction::Previous, 1.0)] {
            let slide = Artwork { artwork: None, scroll: true, direction, cards: Default::default() }.slide(None, None, now);
            let start = slide.previous_position as f32;
            assert_eq!(start, expected_movement);
            let mut before = edges(start);
            for frame in 1..=240 {
                let position = start * (1.0 - travel_fraction(frame as f32 / 240.0));
                let current = edges(position);
                for (a, b) in before.into_iter().zip(current) {
                    assert!((b - a) * expected_movement >= -0.000002);
                }
                before = current;
            }
        }
        assert_eq!(edges(0.0)[3], -0.5);
        assert_eq!(edges(0.0)[4], 0.5);
    }

    #[test]
    fn side_faces_turn_inward_and_flatten_at_center() {
        for offset in [0.1, 0.5, 1.0, 2.0] {
            let [left_outer, left_inner] = face_insets(-offset);
            let [right_inner, right_outer] = face_insets(offset);
            assert!(left_inner > left_outer && right_inner > right_outer);
            assert_eq!([left_outer, left_inner], [right_outer, right_inner]);
        }
        assert_eq!(face_insets(0.0), [0.0, 0.0]);
    }

    #[test]
    fn refreshed_artwork_stays_in_its_slot_after_a_track_change() {
        let artwork = |color| {
            let mut surface = surfaces::raster_n32_premul((32, 32)).unwrap();
            surface.canvas().clear(color);
            surface.image_snapshot()
        };
        let old = artwork(Color::BLUE);
        let incoming = artwork(Color::RED);
        let refined = artwork(Color::GREEN);
        let now = Instant::now();
        let history = History::default();
        let change = Artwork { artwork: None, scroll: true, direction: Direction::Next, cards: Default::default() };
        assert!(change.slide(Some(&old), Some(&incoming), now).scroll);
        let refresh = history.update(None, false).slide(Some(&incoming), Some(&refined), now);
        assert!(!refresh.scroll);
        assert!(!history.update(None, true).slide(Some(&incoming), Some(&incoming), now).scroll);

        let mut output = surfaces::raster_n32_premul((96, 64)).unwrap();
        let slot = Rect::from_xywh(32.0, 12.0, 32.0, 32.0);
        let stage = Rect::from_wh(96.0, 64.0);
        let info = ImageInfo::new((96, 64), skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul, None);
        for progress in [0.0, 0.25, 0.5, 0.75, 1.0] {
            output.canvas().clear(Color::TRANSPARENT);
            refresh.draw(output.canvas(), slot, stage, progress, 1.0);
            let mut pixels = vec![0; 96 * 64 * 4];
            assert!(output.read_pixels(&info, &mut pixels, 96 * 4, (0, 0)));
            assert_eq!(pixels[(26 * 96 + 48) * 4 + 3], 255);
            assert!(pixels.chunks_exact(4).enumerate().all(|(i, pixel)| {
                let x = i % 96;
                (32..64).contains(&x) || pixel[3] == 0
            }));
        }
    }

    #[test]
    fn strip_renders_both_directions_inside_the_stage() {
        let artwork = |color: Color, mark: Color, flip: bool| {
            let mut surface = surfaces::raster_n32_premul((128, 128)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(color);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(mark);
            canvas.draw_circle((if flip { 96.0 } else { 34.0 }, 42.0), 30.0, &paint);
            canvas.draw_rect(Rect::from_xywh(22.0, 94.0, 84.0, 7.0), &paint);
            image_with_mipmaps(surface.image_snapshot())
        };
        let violet = artwork(Color::from_rgb(50, 37, 100), Color::from_rgb(214, 126, 212), false);
        let green = artwork(Color::from_rgb(27, 108, 108), Color::from_rgb(240, 216, 152), true);
        let blue = artwork(Color::from_rgb(38, 63, 109), Color::from_rgb(119, 205, 244), true);
        let amber = artwork(Color::from_rgb(102, 62, 33), Color::from_rgb(255, 172, 103), true);
        let size = (172, 64);
        let slot = Rect::from_xywh(16.0, 9.0, 44.0, 44.0);
        let stage = Rect::from_ltrb(7.0, 8.0, 70.0, 60.0);
        let mut output = surfaces::raster_n32_premul(size).unwrap();
        let info = ImageInfo::new(size, skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Premul, None);
        let bg = Color::from_rgb(14, 14, 18);
        let now = Instant::now();
        for (direction, label, old, new) in [
            (Direction::Next, "forward", &violet, &green),
            (Direction::Previous, "backward", &green, &violet),
        ] {
            let movement = Artwork {
                artwork: None, scroll: true, direction, cards: [None, Some(blue.clone()), Some(amber.clone()),
                    None, Some(amber.clone()), Some(blue.clone()), None],
            }.slide(Some(old), Some(new), now);
            let render = |output: &mut skia_safe::Surface, progress| {
                let canvas = output.canvas();
                canvas.clear(bg);
                movement.draw(canvas, slot, stage, progress, 1.0);
                let mut pixels = vec![0_u8; size.0 as usize * size.1 as usize * 4];
                assert!(output.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
                assert!(pixels.chunks_exact(4).enumerate().all(|(index, pixel)| {
                    let x = (index % size.0 as usize) as f32;
                    let y = (index / size.0 as usize) as f32;
                    (x >= stage.left && x < stage.right && y >= stage.top && y < stage.bottom)
                        || pixel == [14, 14, 18, 255]
                }));
                pixels
            };
            let first = render(&mut output, 0.0);
            let middle = render(&mut output, 0.5);
            let end = render(&mut output, 1.0);
            assert!(first != middle && middle != end);
            let outgoing_center_x = |pixels: &[u8]| {
                let (sum, count) = pixels.chunks_exact(4).enumerate()
                    .filter(|(_, pixel)| match direction {
                        Direction::Next => pixel[0] >= 35 && pixel[1] < 42
                            && pixel[2] >= pixel[0].saturating_add(32),
                        Direction::Previous => pixel[0] < 40 && pixel[1] > 65
                            && pixel[1].abs_diff(pixel[2]) <= 4,
                    })
                    .fold((0, 0), |(sum, count), (i, _)| (sum + i % size.0 as usize, count + 1));
                assert!(count > 0);
                sum as f32 / count as f32
            };
            let travel = outgoing_center_x(&middle) - outgoing_center_x(&first);
            match direction {
                Direction::Next => assert!(travel < -10.0, "Next must move the old cover left"),
                Direction::Previous => assert!(travel > 10.0, "Previous must move the old cover right"),
            }
            let near_end = render(&mut output, 0.98);
            output.canvas().clear(bg);
            paint_front(output.canvas(), new, slot, 1.0);
            let mut resting = vec![0_u8; end.len()];
            assert!(output.read_pixels(&info, &mut resting, size.0 as usize * 4, (0, 0)));
            assert_eq!(end, resting);
            let outside = |i: usize| {
                let x = i % size.0 as usize;
                x < slot.left as usize - 1 || x > slot.right as usize + 1
            };
            assert!(near_end.chunks_exact(4).enumerate().all(|(i, pixel)| {
                !outside(i) || pixel.iter().zip([14_u8, 14, 18, 255]).all(|(&a, b)| a.abs_diff(b) <= 3)
            }));
            assert!(middle.chunks_exact(4).enumerate().any(|(i, pixel)| {
                i / size.0 as usize >= slot.bottom as usize && pixel != [14, 14, 18, 255]
            }));
            if let Some(directory) = std::env::var_os("WINDOW_ISLAND_COVER_STRIP_PREVIEW") {
                let directory = std::path::PathBuf::from(directory);
                let font = Font::new(skia_safe::FontMgr::default()
                    .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(), 13.0);
                let mut paint = Paint::default();
                paint.set_color(Color::from_rgb(239, 232, 247));
                paint.set_anti_alias(true);
                for frame in 0..=24 {
                    let canvas = output.canvas();
                    canvas.clear(Color::TRANSPARENT);
                    crate::rounded(canvas, Rect::from_wh(size.0 as f32, size.1 as f32), 25.0, bg);
                    movement.draw(canvas, slot, stage, frame as f32 / 24.0, 1.0);
                    canvas.draw_str("Window Island", (78.0, 36.0), &font, &paint);
                    let png = output.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
                    std::fs::write(directory.join(format!("{label}-{frame:02}.png")), png.as_bytes()).unwrap();
                }
            }
        }
    }
}
