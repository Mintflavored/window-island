use skia_safe::{gradient_shader, Canvas, Color, Matrix, Paint, Rect, TileMode};

type Accent = [f32; 3];
const RIPPLE_LIFE: f32 = 0.50;

#[derive(Clone, Copy, Default)]
struct Ripple {
    age: f32,
    strength: f32,
}

#[derive(Default)]
pub(super) struct GradientMotion {
    phase: f32,
    ripples: [Ripple; 2],
    next_ripple: usize,
}

impl GradientMotion {
    pub fn fade_ripples(&mut self, dt: f32) {
        for ripple in &mut self.ripples {
            ripple.age += dt;
            if ripple.age >= RIPPLE_LIFE {
                *ripple = Ripple::default();
            }
        }
    }

    pub fn step(&mut self, dt: f32, onset: Option<f32>) {
        self.phase = (self.phase + dt / 11.0).fract();
        self.fade_ripples(dt);
        if let Some(strength) = onset {
            self.ripples[self.next_ripple] = Ripple { age: 0.0, strength };
            self.next_ripple ^= 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Palette {
    background: Accent,
    accents: [Accent; 2],
}

impl Palette {
    pub const NEUTRAL: Self = Self {
        background: [76.0; 3],
        accents: [[190.0; 3], [122.0; 3]],
    };

    pub fn from_cover(image: Option<&skia_safe::Image>) -> Self {
        const SIDE: usize = 24;
        let Some(image) = image else { return Self::NEUTRAL };
        let Some(mut sample) = skia_safe::surfaces::raster_n32_premul((SIDE as i32, SIDE as i32)) else {
            return Self::NEUTRAL;
        };
        let canvas = sample.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.draw_image_rect_with_sampling_options(
            image,
            None,
            Rect::from_wh(SIDE as f32, SIDE as f32),
            super::image_sampling(),
            &Paint::default(),
        );
        let info = skia_safe::ImageInfo::new(
            (SIDE as i32, SIDE as i32),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            None,
        );
        let mut pixels = [0; SIDE * SIDE * 4];
        if !sample.read_pixels(&info, &mut pixels, SIDE * 4, (0, 0)) {
            return Self::NEUTRAL;
        }
        Self::from_pixels(&pixels)
    }

    fn from_pixels(pixels: &[u8]) -> Self {
        #[derive(Clone, Copy, Default)]
        struct Bucket {
            weight: f32,
            sum: Accent,
        }
        let mut buckets = [Bucket::default(); 216];
        for pixel in pixels.chunks_exact(4).filter(|pixel| pixel[3] >= 128) {
            let rgb = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
            if peak(rgb) < 24.0 {
                continue;
            }
            let weight = f32::from(pixel[3]) / 255.0;
            let bucket = |value: u8| usize::from(value / 43).min(5);
            let bin = &mut buckets[bucket(pixel[0]) * 36 + bucket(pixel[1]) * 6 + bucket(pixel[2])];
            bin.weight += weight;
            for (sum, channel) in bin.sum.iter_mut().zip(rgb) {
                *sum += channel * weight;
            }
        }

        let candidates: Vec<_> = buckets.into_iter().filter(|bin| bin.weight > 0.0)
            .map(|bin| (bin.sum.map(|sum| sum / bin.weight), bin.weight))
            .collect();
        let base_score = |color: Accent, coverage: f32| coverage * (0.45 + 0.55 * chroma(color));
        let Some(&(background, coverage)) = candidates.iter().max_by(|a, b| {
            base_score(a.0, a.1).total_cmp(&base_score(b.0, b.1))
        }) else {
            return Self::NEUTRAL;
        };

        let choose_accent = |references: &[Accent]| candidates.iter()
            .filter(|(_, area)| *area >= (coverage * 0.06).max(1.0))
            .map(|&(color, area)| {
                let color = brighten(color);
                let separation = references.iter().map(|other| distance(color, *other))
                    .fold(f32::INFINITY, f32::min);
                let score = area * (0.35 + 0.65 * chroma(color))
                    * (0.70 + 0.30 * (separation / 165.0).min(1.0));
                (color, separation, score)
            })
            .filter(|(_, separation, _)| *separation >= 58.0)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(color, _, _)| color);

        let base_tone = brighten(background);
        let first = choose_accent(&[base_tone]);
        let second = first.and_then(|color| choose_accent(&[base_tone, color]));
        let accents = match (first, second) {
            (Some(first), Some(second)) => [first, second],
            (Some(first), None) => [first, base_tone.map(|channel| channel * 0.82)],
            (None, _) => {
                let soft = base_tone.map(|channel| channel * 0.82 + luma(base_tone) * 0.18);
                [base_tone, soft.map(|channel| channel * 0.68)]
            }
        };
        Self { background, accents }
    }

    pub fn blend(self, to: Self, amount: f32) -> Self {
        Self {
            background: mix(self.background, to.background, amount),
            accents: std::array::from_fn(|i| mix(self.accents[i], to.accents[i], amount)),
        }
    }

    pub fn primary(self) -> Accent {
        self.accents[0]
    }

    pub fn draw(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, opacity: f32) {
        if bounds.is_empty() || opacity <= 0.001 {
            return;
        }
        let t = motion.phase * std::f32::consts::TAU;
        let background = background_tone(self.background);
        let [r, g, b] = background.map(|channel| channel.round() as u8);
        let mut paint = Paint::default();
        paint.set_dither(true);
        paint.set_color(Color::from_argb((255.0 * opacity).round() as u8, r, g, b));
        canvas.draw_rect(bounds, &paint);
        paint.set_alpha(255);

        let lobes = [
            (0.14 + 0.15 * t.sin(), 0.33 + 0.28 * (2.0 * t + 0.6).cos(), 0.65, 1.12, 0.67),
            (0.87 - 0.13 * (t + 0.8).cos(), 0.61 - 0.29 * (2.0 * t).sin(), 0.63, 1.14, 0.62),
        ];
        let accents = self.accents.map(|color| {
            let limit = (190.0 / peak(color).max(1.0)).min(1.0);
            mix(color.map(|channel| channel * limit), background, 0.16)
        });
        for (color, (x, y, width, height, gain)) in accents.into_iter().zip(lobes) {
            let gain = opacity * gain * (1.0 + 0.12 * pulse);
            glow(canvas, bounds, &mut paint, (x, y), (width, height), color, gain);
        }

        for (index, ripple) in motion.ripples.iter().enumerate() {
            if ripple.strength == 0.0 {
                continue;
            }
            let progress = (ripple.age / RIPPLE_LIFE).clamp(0.0, 1.0);
            let spread = 1.0 - (1.0 - progress).powi(2);
            let x = if index == 0 { 0.07 + spread * 0.80 } else { 0.93 - spread * 0.80 };
            let fade = (progress * 13.0).min(1.0) * (1.0 - progress).powi(3);
            glow(
                canvas, bounds, &mut paint, (x, 0.75 - 0.23 * spread),
                (0.25 + 0.20 * spread, 0.68 + 0.22 * spread),
                accents[index], opacity * ripple.strength * fade * 0.72,
            );
        }
    }
}

fn glow(
    canvas: &Canvas, bounds: Rect, paint: &mut Paint, center: (f32, f32),
    radius: (f32, f32), accent: Accent, opacity: f32,
) {
    if opacity <= 0.001 {
        return;
    }
    let center = (bounds.left + bounds.width() * center.0, bounds.top + bounds.height() * center.1);
    let radii = (bounds.width() * radius.0, bounds.height() * radius.1);
    let matrix = Matrix::scale_translate(radii, center);
    let [r, g, b] = accent.map(|channel| (channel * 0.82).round() as u8);
    let alpha = (255.0 * opacity) as u8;
    let colors = [
        Color::from_argb(alpha, r, g, b),
        Color::from_argb((f32::from(alpha) * 0.62) as u8, r, g, b),
        Color::from_argb((f32::from(alpha) * 0.15) as u8, r, g, b),
        Color::from_argb(0, r, g, b),
    ];
    let stops = [0.0, 0.38, 0.72, 1.0];
    if let Some(shader) = gradient_shader::radial(
        (0.0, 0.0), 1.0, colors.as_slice(), stops.as_slice(), TileMode::Clamp, None, &matrix,
    ) {
        paint.set_shader(shader);
        canvas.draw_rect(bounds, paint);
    }
}

fn mix(a: Accent, b: Accent, amount: f32) -> Accent {
    std::array::from_fn(|i| a[i] * (1.0 - amount) + b[i] * amount)
}

fn peak(color: Accent) -> f32 {
    color[0].max(color[1]).max(color[2])
}

fn chroma(color: Accent) -> f32 {
    (peak(color) - color[0].min(color[1]).min(color[2])) / 255.0
}

fn luma([r, g, b]: Accent) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn distance(a: Accent, b: Accent) -> f32 {
    a.into_iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt()
}

fn background_tone(color: Accent) -> Accent {
    let exposure = (37.0 + 0.055 * peak(color)) / peak(color).max(1.0);
    mix(color, [luma(color); 3], 0.16).map(|channel| 5.0 + channel * exposure)
}

fn brighten(color: Accent) -> Accent {
    let lift = (180.0 / peak(color).max(1.0)).max(1.0);
    color.map(|channel| (channel * lift).min(255.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_retains_distinct_cover_colors_and_falls_back_without_visible_art() {
        assert_eq!(Palette::from_pixels(&[0, 0, 0, 255, 255, 0, 0, 0]), Palette::NEUTRAL);
        let mixed = Palette::from_pixels(&[
            238, 33, 20, 255, 230, 28, 20, 255, 235, 30, 22, 255,
            20, 40, 235, 255, 28, 42, 233, 255,
            43, 205, 75, 255, 48, 197, 75, 255,
        ]);
        assert!(mixed.background[0] > mixed.background[1] + 80.0);
        assert!(mixed.accents.iter().any(|c| c[2] > c[0] + 80.0 && c[2] > c[1] + 80.0));
        assert!(mixed.accents.iter().any(|c| c[1] > c[0] + 80.0 && c[1] > c[2] + 80.0));
        assert_eq!(mixed.blend(Palette::NEUTRAL, 0.0), mixed);
        assert_eq!(mixed.blend(Palette::NEUTRAL, 1.0), Palette::NEUTRAL);

        let single = Palette::from_pixels(&[25, 108, 219, 255]);
        assert_eq!(single.background, [25.0, 108.0, 219.0]);
        assert!(single.accents.iter().all(|color| color[2] > color[1] && color[1] > color[0]));
        assert_ne!(single.accents[0], single.accents[1]);
    }

    #[test]
    fn gradient_moves_and_keeps_center_dark_for_light_covers() {
        let palette = Palette::from_pixels(&[255, 255, 255, 255]);
        let frame = |motion: &GradientMotion, pulse| {
            let (width, height) = (344, 62);
            let mut surface = skia_safe::surfaces::raster_n32_premul((width, height)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::BLACK);
            palette.draw(canvas, Rect::from_wh(width as f32, height as f32), motion, pulse, 1.0);
            let mut pixels = vec![0; (width * height * 4) as usize];
            let info = skia_safe::ImageInfo::new_n32_premul((width, height), None);
            assert!(surface.read_pixels(&info, &mut pixels, width as usize * 4, (0, 0)));
            pixels
        };
        let first = frame(&GradientMotion::default(), 0.0);
        let mut motion = GradientMotion { phase: 0.30, ..Default::default() };
        assert_ne!(first, frame(&motion, 0.0));
        assert!(first.chunks_exact(4).all(|pixel| pixel[..3].iter().all(|&c| c >= 50)));
        motion.step(0.0, Some(1.0));
        motion.step(0.09, None);
        let idle = GradientMotion { phase: motion.phase, ..Default::default() };
        let beat = frame(&motion, 1.0);
        assert_ne!(beat, frame(&idle, 1.0));
        assert!(beat.chunks_exact(4).skip(344 * 28 + 140).take(160)
            .all(|px| px[0] < 132 && px[1] < 132 && px[2] < 132));
        motion.fade_ripples(RIPPLE_LIFE);
        assert_eq!(frame(&motion, 0.0), frame(&idle, 0.0));

        if let Some(path) = std::env::var_os("WINDOW_ISLAND_GRADIENT_PREVIEW") {
            let mut sheet = skia_safe::surfaces::raster_n32_premul((416, 300)).unwrap();
            let canvas = sheet.canvas();
            canvas.clear(Color::from_rgb(25, 26, 30));
            let mut motion = GradientMotion::default();
            let palette = Palette::from_pixels(&[
                52, 44, 110, 255, 53, 45, 111, 255, 51, 43, 109, 255,
                243, 65, 85, 255, 244, 66, 86, 255,
                35, 205, 175, 255, 36, 206, 176, 255,
            ]);
            let font = skia_safe::Font::new(
                skia_safe::FontMgr::default()
                    .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(),
                15.0,
            );
            for (index, (phase, onset)) in [(0.0, false), (0.32, true), (0.67, true)].into_iter().enumerate() {
                let bounds = Rect::from_xywh(36.0, 16.0 + index as f32 * 95.0, 344.0, 76.0);
                motion.phase = phase;
                if onset {
                    motion.step(0.0, Some(1.0));
                    motion.step(0.10, None);
                }
                canvas.save();
                canvas.clip_rrect(skia_safe::RRect::new_rect_xy(bounds, 27.0, 27.0), skia_safe::ClipOp::Intersect, true);
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(Color::BLACK);
                canvas.draw_rect(bounds, &paint);
                palette.draw(canvas, bounds, &motion, if onset { 0.85 } else { 0.0 }, 1.0);
                paint.set_color(Color::from_rgb(239, 239, 239));
                canvas.draw_str("Night Drive", (bounds.left + 76.0, bounds.top + 30.0), &font, &paint);
                paint.set_color(Color::from_rgb(211, 211, 211));
                canvas.draw_str("Arctic Lights", (bounds.left + 76.0, bounds.top + 49.0), &font, &paint);
                for bar in 0..9 {
                    let amp = [11.0, 23.0, 17.0, 28.0, 25.0, 18.0, 12.0, 8.0, 6.0][bar];
                    paint.set_color(Color::from_rgb(244, 117, 99));
                    canvas.draw_round_rect(Rect::from_xywh(bounds.right - 94.0 + bar as f32 * 9.0,
                        bounds.center_y() - amp / 2.0, 5.0, amp), 2.5, 2.5, &paint);
                }
                canvas.restore();
            }
            let png = sheet.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }
}
