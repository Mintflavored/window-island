use std::future::IntoFuture;

use futures::executor::block_on;
use windows::{
    Globalization::Language,
    Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
    },
    Media::Ocr::OcrEngine,
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LanguageChoice {
    Auto,
    Russian,
    English,
}

impl LanguageChoice {
    pub(super) fn load() -> Self {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\WindowIsland")
            .and_then(|key| key.get_value::<u32, _>("OcrLanguage"))
        {
            Ok(1) => Self::Russian,
            Ok(2) => Self::English,
            _ => Self::Auto,
        }
    }

    pub(super) fn save(self) -> std::io::Result<()> {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let value = match self {
            Self::Auto => 0u32,
            Self::Russian => 1,
            Self::English => 2,
        };
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("OcrLanguage", &value))
    }
}

pub(super) fn recognize(image: &[u8], choice: LanguageChoice) -> Result<String, &'static str> {
    let _com = wmi::COMLibrary::without_security()
        .map_err(|_| "Не удалось запустить распознавание Windows")?;
    let engines = recognizers(choice)?;
    let text = recognize_with(&engines, image).map_err(|_| "Не удалось распознать текст")?;
    if text.trim().is_empty() {
        Err("Текст не найден")
    } else {
        Ok(text)
    }
}

fn recognizers(choice: LanguageChoice) -> Result<Vec<(LanguageChoice, OcrEngine)>, &'static str> {
    let languages = OcrEngine::AvailableRecognizerLanguages()
        .map_err(|_| "Распознавание Windows недоступно")?;
    let create = |language| {
        OcrEngine::TryCreateFromLanguage(&language)
            .map_err(|_| "Не удалось запустить распознавание Windows")
    };
    let engine = |choice| match choice {
        LanguageChoice::Russian => installed_language(&languages, "ru")
            .ok_or("Установи русский язык распознавания в Windows")
            .and_then(create),
        LanguageChoice::English => installed_language(&languages, "en")
            .ok_or("Установи английский язык распознавания в Windows")
            .and_then(create),
        LanguageChoice::Auto => OcrEngine::TryCreateFromUserProfileLanguages()
            .or_else(|_| {
                let language = languages.GetAt(0)?;
                OcrEngine::TryCreateFromLanguage(&language)
            })
            .map_err(|_| "Установи язык распознавания в Windows"),
    };
    if choice != LanguageChoice::Auto {
        return Ok(vec![(choice, engine(choice)?)]);
    }

    let engines: Vec<_> = [LanguageChoice::Russian, LanguageChoice::English]
        .into_iter()
        .filter_map(|language| engine(language).ok().map(|engine| (language, engine)))
        .collect();
    if engines.is_empty() {
        Ok(vec![(LanguageChoice::Auto, engine(LanguageChoice::Auto)?)])
    } else {
        Ok(engines)
    }
}

fn installed_language(
    languages: impl IntoIterator<Item = Language>,
    primary: &str,
) -> Option<Language> {
    languages.into_iter().find(|language| {
        language.LanguageTag().is_ok_and(|tag| {
            tag.to_string()
                .split('-')
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case(primary))
        })
    })
}

fn recognize_with(
    engines: &[(LanguageChoice, OcrEngine)],
    image: &[u8],
) -> windows::core::Result<String> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(image)?;
    block_on(writer.StoreAsync()?.into_future())?;
    writer.DetachStream()?;
    stream.Seek(0)?;

    let decoder = block_on(BitmapDecoder::CreateAsync(&stream)?.into_future())?;
    let width = decoder.PixelWidth()?;
    let height = decoder.PixelHeight()?;
    let limit = OcrEngine::MaxImageDimension()?;
    let original = fit_size(width, height, limit, 1);
    let operation = if original == (width, height) {
        decoder.GetSoftwareBitmapConvertedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
        )?
    } else {
        decoder.GetSoftwareBitmapTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &bitmap_transform(original)?,
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
    };
    let bitmap = block_on(operation.into_future())?;
    let text = best_result(engines, &bitmap)?;
    if !text.trim().is_empty() {
        return Ok(text);
    }
    drop(bitmap);

    let size = fit_size(width, height, limit, 3);
    let operation = decoder.GetPixelDataTransformedAsync(
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Premultiplied,
        &bitmap_transform(size)?,
        ExifOrientationMode::IgnoreExifOrientation,
        ColorManagementMode::DoNotColorManage,
    )?;
    let mut pixels = block_on(operation.into_future())?.DetachPixelData()?;
    boost_contrast(&mut pixels);
    let writer = DataWriter::new()?;
    writer.WriteBytes(&pixels)?;
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        size.0 as i32,
        size.1 as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    best_result(engines, &bitmap)
}

fn best_result(
    engines: &[(LanguageChoice, OcrEngine)],
    bitmap: &SoftwareBitmap,
) -> windows::core::Result<String> {
    let mut best = None;
    let mut last_error = None;
    for (language, engine) in engines {
        match recognize_bitmap(engine, bitmap) {
            Ok(text) => {
                let score = reading_score(&text, *language);
                if best.as_ref().is_none_or(|(previous, _)| score > *previous) {
                    best = Some((score, text));
                }
            }
            Err(error) => last_error = Some(error),
        }
    }
    match best {
        Some((_, text)) => Ok(text),
        None => Err(last_error.unwrap_or_else(windows::core::Error::empty)),
    }
}

fn reading_score(text: &str, language: LanguageChoice) -> i64 {
    // OCR exposes no confidence. Count coverage and favor plausible words in the
    // candidate's own alphabet over lookalike letters from the other alphabet.
    let letter = match language {
        LanguageChoice::Russian => |c: char| matches!(c, 'а'..='я' | 'ё'),
        LanguageChoice::English => |c: char| c.is_ascii_lowercase(),
        LanguageChoice::Auto => char::is_alphabetic,
    };
    let (vowels, clusters): (&str, &[&str]) = match language {
        LanguageChoice::Russian => (
            "аеёиоуыэюя",
            &[
                "ов", "ни", "ен", "на", "ст", "ра", "то", "ко", "ре", "по", "ть", "ос", "но", "ск",
            ],
        ),
        LanguageChoice::English => (
            "aeiouy",
            &[
                "th", "ing", "ion", "and", "re", "ti", "on", "in", "er", "st", "en", "ed", "es",
                "le",
            ],
        ),
        LanguageChoice::Auto => ("", &[]),
    };
    let lower = text.to_lowercase();
    let mut score = lower.chars().filter(|c| c.is_alphanumeric()).count() as i64 * 2;
    for word in lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
    {
        let length = word.chars().count() as i64;
        let own = word.chars().filter(|&c| letter(c)).count() as i64;
        if own == length && length > 1 {
            score += own;
            if length >= 4 && !vowels.is_empty() && !word.chars().any(|c| vowels.contains(c)) {
                score -= length;
            }
            let matches: usize = clusters
                .iter()
                .map(|pattern| word.matches(pattern).count())
                .sum();
            score += matches as i64 * 2;
        } else if own > 0 && own < length {
            score -= length;
        }
    }
    score
}

fn recognize_bitmap(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> windows::core::Result<String> {
    let result = block_on(engine.RecognizeAsync(bitmap)?.into_future())?;
    let lines = result
        .Lines()?
        .into_iter()
        .map(|line| line.Text().map(|text| text.to_string()))
        .collect::<windows::core::Result<Vec<_>>>()?;
    Ok(lines.join("\r\n"))
}

fn fit_size(width: u32, height: u32, limit: u32, magnification: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    let target = longest.saturating_mul(magnification).min(limit);
    let scale = |side| (u64::from(side) * u64::from(target) / u64::from(longest)).max(1) as u32;
    (scale(width), scale(height))
}

fn bitmap_transform(size: (u32, u32)) -> windows::core::Result<BitmapTransform> {
    let transform = BitmapTransform::new()?;
    transform.SetScaledWidth(size.0)?;
    transform.SetScaledHeight(size.1)?;
    transform.SetInterpolationMode(BitmapInterpolationMode::Cubic)?;
    Ok(transform)
}

fn boost_contrast(pixels: &mut [u8]) {
    let luma = |pixel: &[u8]| {
        (29 * u16::from(pixel[0]) + 150 * u16::from(pixel[1]) + 77 * u16::from(pixel[2])) >> 8
    };
    let mut histogram = [0usize; 256];
    for pixel in pixels.chunks_exact(4) {
        histogram[luma(pixel) as usize] += 1;
    }
    // Discount isolated pixels so a single edge cannot set the contrast range.
    let threshold = (pixels.len() / 4 / 1000).max(1);
    let reach = || {
        let mut sum = 0;
        move |count: &usize| {
            sum += count;
            sum >= threshold
        }
    };
    let Some(low) = histogram.iter().position(reach()) else {
        return;
    };
    let Some(high) = histogram.iter().rposition(reach()) else {
        return;
    };
    if high <= low {
        return;
    }
    let gain = (240.0 / (high - low) as f32).clamp(1.0, 4.0);
    let middle = (high + low) as f32 / 2.0;
    let levels: [u8; 256] =
        std::array::from_fn(|i| (128.0 + (i as f32 - middle) * gain).clamp(0.0, 255.0) as u8);
    for pixel in pixels.chunks_exact_mut(4) {
        let brightness = levels[luma(pixel) as usize];
        let brightness = brightness.min(pixel[3]);
        pixel[..3].fill(brightness);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::{surfaces, Color, EncodedImageFormat, Font, FontMgr, FontStyle, Paint};

    #[test]
    fn selects_plausible_words_over_lookalike_letters() {
        assert!(
            reading_score("Настройки и уведомления", LanguageChoice::Russian)
                > reading_score("Hacmpouku u ybeA0MneHu9", LanguageChoice::English)
        );
        assert!(
            reading_score("Settings and notifications", LanguageChoice::English)
                > reading_score("Sеttings and notifcations", LanguageChoice::Russian)
        );
        assert!(
            reading_score("123", LanguageChoice::English)
                > reading_score("", LanguageChoice::Russian)
        );
    }

    #[test]
    fn scales_selection_without_exceeding_ocr_limit() {
        assert_eq!(fit_size(480, 60, 2600, 3), (1440, 180));
        assert_eq!(fit_size(5200, 60, 2600, 3), (2600, 30));
        assert_eq!(fit_size(1, 8000, 2600, 1), (1, 2600));
    }

    #[test]
    fn enhances_both_light_and_dark_text() {
        let mut pixels = [212u8, 212, 212, 255, 255, 255, 255, 255];
        boost_contrast(&mut pixels);
        assert!(pixels[4] - pixels[0] >= 150);
        assert_eq!(pixels[3], 255);
        let mut dark = [22u8, 22, 22, 255, 58, 58, 58, 255];
        boost_contrast(&mut dark);
        assert!(dark[4] - dark[0] >= 120);
    }

    #[test]
    #[ignore = "requires an installed Windows OCR language"]
    fn recognizes_generated_text_without_capturing_the_screen() {
        let mut surface = surfaces::raster_n32_premul((520, 155)).unwrap();
        let typeface = FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal())
            .unwrap();
        let font = Font::new(typeface, 42.0);
        let canvas = surface.canvas();
        canvas.clear(Color::WHITE);
        canvas.draw_str("WINDOW 123", (20, 60), &font, &Paint::default());
        canvas.draw_str("ISLAND 456", (20, 117), &font, &Paint::default());
        let png = surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::PNG, None)
            .unwrap();

        let result = recognize(png.as_bytes(), LanguageChoice::Auto).unwrap();
        let (first, second) = result.split_once("\r\n").unwrap();
        assert!(first.contains("123") && second.contains("456"), "{result}");
    }
}
