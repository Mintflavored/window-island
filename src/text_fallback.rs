use skia_safe::{Canvas, Font, FontMgr, FontStyle, Paint, Typeface};
use std::{cell::RefCell, collections::HashMap};

thread_local! {
    static SYSTEM_FONTS: FontMgr = FontMgr::default();
    static JAPANESE_FACE: Option<Typeface> = SYSTEM_FONTS.with(|fonts| {
        fonts.match_family_style("Yu Gothic UI", FontStyle::normal())
    });
    static FALLBACKS: RefCell<HashMap<(u32, char), Option<Typeface>>> = RefCell::new(HashMap::new());
}

fn fallback(base: &Typeface, character: char) -> Option<Typeface> {
    let codepoint = character as i32;
    let japanese = matches!(character as u32,
        0x3000..=0x30ff | 0x31f0..=0x31ff | 0x3400..=0x9fff |
        0xf900..=0xfaff | 0xff61..=0xff9f | 0x1b000..=0x1b16f | 0x20000..=0x323af);
    if japanese {
        let preferred = JAPANESE_FACE.with(|face| {
            face.as_ref().filter(|face| face.unichar_to_glyph(codepoint) != 0).cloned()
        });
        if preferred.is_some() {
            return preferred;
        }
    }
    FALLBACKS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (base.unique_id(), character);
        if let Some(result) = cache.get(&key) {
            return result.clone();
        }
        let language: &[&str] = if japanese { &["ja"] } else { &[] };
        let result = SYSTEM_FONTS.with(|fonts| {
            fonts.match_family_style_character("", base.font_style(), language, codepoint)
                .filter(|face| face.unichar_to_glyph(codepoint) != 0)
        });
        if cache.len() >= 1024 {
            cache.clear();
        }
        cache.insert(key, result.clone());
        result
    })
}

fn visit_runs(font: &Font, text: &str, mut visit: impl FnMut(&Font, &str)) {
    if text.is_ascii() {
        visit(font, text);
        return;
    }
    let base = font.typeface();
    let base_id = base.unique_id();
    let mut run_face = base_id;
    let mut run_font = None;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        let face = if !character.is_ascii() && font.unichar_to_glyph(character as i32) == 0 {
            fallback(&base, character)
        } else {
            None
        };
        let face_id = face.as_ref().map_or(base_id, Typeface::unique_id);
        if face_id != run_face {
            if index > start {
                visit(run_font.as_ref().unwrap_or(font), &text[start..index]);
            }
            run_face = face_id;
            run_font = face.map(|face| {
                let mut alternate = font.clone();
                alternate.set_typeface(face);
                alternate
            });
            start = index;
        }
    }
    visit(run_font.as_ref().unwrap_or(font), &text[start..]);
}

pub fn width(font: &Font, text: &str) -> f32 {
    let mut advance = 0.0;
    visit_runs(font, text, |font, run| advance += font.measure_str(run, None).0);
    advance
}

pub fn draw(canvas: &Canvas, font: &Font, text: &str, (mut x, y): (f32, f32), paint: &Paint) {
    if text.is_ascii() {
        canvas.draw_str(text, (x, y), font, paint);
        return;
    }
    let mut remaining = text.len();
    visit_runs(font, text, |font, run| {
        canvas.draw_str(run, (x, y), font, paint);
        remaining -= run.len();
        if remaining != 0 {
            x += font.measure_str(run, None).0;
        }
    });
}

pub fn prepare(font: &Font, text: &str) -> Option<(skia_safe::TextBlob, f32)> {
    let mut blob = skia_safe::TextBlobBuilder::new();
    let mut width = 0.0;
    visit_runs(font, text, |font, run| {
        let glyphs = font.str_to_glyphs_vec(run);
        if !glyphs.is_empty() {
            blob.alloc_run(font, glyphs.len(), (width, 0.0), None).copy_from_slice(&glyphs);
            width += font.measure_str(run, None).0;
        }
    });
    blob.make().map(|blob| (blob, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_font_fallback_renders_mixed_japanese_labels() {
        let font = Font::from_typeface(
            FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap(),
            16.0,
        );
        let text = "Now playing — 夜に駆ける・カタカナ";
        let mut resolved = 0;
        visit_runs(&font, text, |face, part| {
            for character in part.chars().filter(|ch| !ch.is_ascii()) {
                assert_ne!(face.unichar_to_glyph(character as i32), 0, "{character}");
                resolved += 1;
            }
        });
        assert!(resolved >= 11);
        assert!(width(&font, "夜に駆ける") > 65.0);
        let fitted = crate::fit_label(&font, "夜に駆ける・カタカナ", 65.0);
        assert!(fitted.ends_with('…'));
        assert!(width(&font, &fitted) <= 65.0);

        let mut surface = skia_safe::surfaces::raster_n32_premul((320, 52)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(skia_safe::Color::BLACK);
        let mut paint = Paint::default();
        paint.set_color(skia_safe::Color::WHITE);
        paint.set_anti_alias(true);
        draw(canvas, &font, text, (8.0, 32.0), &paint);
        if let Some(path) = std::env::var_os("WINDOW_ISLAND_JAPANESE_PREVIEW") {
            let png = surface.image_snapshot()
                .encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }
}
