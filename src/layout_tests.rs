use super::*;

#[test]
fn drag_hover_and_drop_use_distinct_animation_targets() {
    assert_eq!(file_hover_geometry(240.0, 46.0, 0.0), (240.0, 46.0));
    assert_eq!(file_hover_geometry(240.0, 46.0, 1.0), (340.0, 90.0));
    assert_eq!(file_hover_geometry(340.0, 94.0, 1.0), (440.0, 138.0));
    assert_eq!(file_animation_targets(false, false, true, false, false), (1.0, 0.0));
    assert_eq!(file_animation_targets(false, false, false, true, false), (0.0, 1.0));
    assert_eq!(file_animation_targets(false, false, true, true, false), (1.0, 0.0));
    assert_eq!(file_animation_targets(false, false, false, false, false), (0.0, 0.0));
    assert_eq!(file_animation_targets(false, true, true, true, false), (0.0, 0.0));
    assert_eq!(file_animation_targets(true, false, false, true, false), (0.0, 0.0));
    // A banner temporarily takes the file's space without removing the file.
    assert_eq!(file_animation_targets(false, false, false, true, true), (0.0, 0.0));
    assert_eq!(file_animation_targets(false, false, true, true, true), (1.0, 0.0));
}
#[test]
fn combined_island_extensions_fit_the_render_surface() {
    for base in [240.0, 340.0, 380.0, 400.0, 448.0, 480.0] {
        for step in 0..=1000 {
            let t = step as f32 / 1000.0;
            for side in [-1, 1] {
                let update = updates_ui::SIDE * t;
                let discord = DISCORD_SIDE_WIDTH * t;
                let reserved = update + discord;
                let (base, left, with_file, width) = island_geometry(base, t, side, DOWNLOAD_SIDE_WIDTH * t, reserved);
                assert!(left - reserved >= 2.0 - 0.001 && left + width <= W as f32 - 2.0 + 0.001);
                assert!(width >= with_file && with_file >= base);
                if t == 1.0 {
                    let update_button = update_slot_badge(left - discord, update, 27.0);
                    assert!(update_button.left - (left - reserved) >= 5.0);
                    assert!(update_button.right + 5.0 <= left - discord);
                    assert!(left - update - discord >= 2.0 - 0.001);
                    assert_eq!(update_button.center_y(), 27.0);
                }
            }
        }
    }
}
#[test]
fn discord_reuses_the_space_beside_artwork_and_clock() {
    let width = DISCORD_SIDE_WIDTH;
    assert_eq!(discord_extra_width(width, 70.0, 122.0), 0.0);
    assert_eq!(discord_extra_width(width, 120.0, 135.0), 19.0);
    assert_eq!(discord_extra_width(width, 120.0, 216.0), 0.0);
    for (base, cover_left) in [(240.0, 135.0), (340.0, 122.0)] {
        let update = updates_ui::SIDE;
        let (_, before, _, _) = island_geometry(base, 0.0, 1, 0.0, update);
        let extra = discord_extra_width(width, before, cover_left);
        let (_, content_left, _, _) = island_geometry(base, 0.0, 1, 0.0, update + extra);
        let slot_left = content_left - extra;
        let badge = update_slot_badge(slot_left, update, 23.0);
        let x = discord_inline_left(slot_left, cover_left, width, 0.0);
        assert!(badge.right < x);
        assert!(x + width <= cover_left - DISCORD_ANCHOR_GAP + 0.001);
    }
}

#[test]
fn discord_centers_between_capsule_edge_and_cover_with_lyrics() {
    let cover_left = 122.0;
    let width = DISCORD_SIDE_WIDTH;
    let edge = 40.0;
    for update in [0.0, updates_ui::SIDE] {
        let slot_left = edge + update;
        let near_cover = discord_inline_left(slot_left, cover_left, width, 0.0);
        let centered = discord_inline_left(slot_left, cover_left, width, 1.0);
        let halfway = discord_inline_left(slot_left, cover_left, width, 0.5);

        assert_eq!(centered + width / 2.0, (slot_left + cover_left) / 2.0);
        assert_eq!(halfway, (near_cover + centered) / 2.0);
        assert!(centered >= slot_left);
        assert!(centered + width <= cover_left);
    }

    assert_eq!(discord_inline_left(120.0, 130.0, width, 1.0), 120.0);
}

#[test]
fn music_discord_centers_without_touching_cover_update_or_file() {
    let width = DISCORD_SIDE_WIDTH;
    for style in MusicStyle::ALL {
        let intensity = style.intensity();
        let base_width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * intensity;
        let media = music_mode_layout(
            compact_media_layout(0.0, base_width, 55.0), 1.0, intensity, MUSIC_TEXT_MAX_WIDTH,
        );
        for update in [0.0, updates_ui::SIDE] {
            for (file, side) in [(0.0, 1), (1.0, 1), (1.0, -1)] {
                let (base, content_left, file_width, _) = island_geometry(
                    base_width, file, side, DOWNLOAD_SIDE_WIDTH, update + width,
                );
                let slot_left = content_left - width;
                let main_left = content_left + if side < 0 { file_width - base } else { 0.0 };
                let shift = main_left + base / 2.0 - W as f32 / 2.0;
                let cover_size = 34.0 + media.cover_extra + 8.0;
                let cover_left = (media.cover_center_x + shift - cover_size / 2.0)
                    .max(main_left + COMPACT_MEDIA_GAP);
                let chip = compact_file_chip(content_left, file_width, side, 1.0);
                let file_left = (file > 0.0 && side < 0).then_some(chip.left);
                let x = music_discord_left(slot_left, cover_left, file_left, width);
                let right = file_left.unwrap_or(cover_left).min(cover_left);
                assert!((x + width / 2.0 - (slot_left + right) / 2.0).abs() < 0.001);
                assert!(x + width <= right + 0.001);
                if update > 0.0 {
                    assert!(update_slot_badge(slot_left, update, media.center_y).right < x);
                }
            }
        }
    }
}

#[test]
fn file_shelf_recovers_after_notification_without_shifting_banner() {
    for side in [-1, 1] {
        let mut shelf = Motion { value: 1.0, velocity: 0.0 };
        for _ in 0..90 {
            let target = file_animation_targets(false, false, false, true, true).1;
            shelf.step(target, 1.0 / 60.0, 16.0, false);
        }
        assert_eq!(shelf.value, 0.0);
        let (left, width) = file_island_geometry(340.0, file_island_reveal(shelf.value, 0.0), side);
        assert_eq!((left, width), (70.0, 340.0));
        for _ in 0..90 {
            let target = file_animation_targets(false, false, false, true, false).1;
            shelf.step(target, 1.0 / 60.0, 16.0, false);
        }
        assert_eq!(shelf.value, 1.0);
        let (left, width) = file_island_geometry(240.0, file_island_reveal(shelf.value, 0.0), side);
        let chip = file_chip_rect(left, width, side);
        assert!(chip.left >= left && chip.right <= left + width);
    }
}
#[test]
fn file_island_expands_only_on_selected_side() {
    assert_eq!(drag_hint_phase(3.0, true), 0.0);
    assert!((drag_hint_phase(1.25, false) - drag_hint_phase(0.0, false)).abs() < 0.001);
    for base in [240.0, 340.0] {
        let initial_left = (W as f32 - base) / 2.0;
        for side in [-1, 1] {
            for amount in [0.0, 0.5, 1.0] {
                let (left, width) = file_island_geometry(base, amount, side);
                assert!(left >= 0.0 && left + width <= W as f32);
                if side < 0 { assert_eq!(left + width, initial_left + base); }
                else { assert_eq!(left, initial_left); }
                if amount == 1.0 {
                    assert_eq!(width - base, 32.0);
                    let chip = file_chip_rect(left, width, side);
                    assert!(chip.left >= left && chip.right <= left + width);
                    if side < 0 { assert_eq!(chip.right, initial_left + 8.0); }
                    else { assert_eq!(chip.left, initial_left + base - 8.0); }
                }
            }
        }
    }
}
#[test]
fn file_with_lyrics_moves_closer_without_covering_music() {
    assert_eq!(file_island_reveal(1.0, 0.0), 1.0);
    assert_eq!(file_island_reveal(1.0, 1.0), 0.5);
    let base = 340.0;
    let music = compact_media_layout(1.0, base, 55.0);
    let (left, width) = file_island_geometry(base, file_island_reveal(1.0, 1.0), -1);
    let file = file_chip_rect(left, width, -1);
    assert!(file.right + 8.0 <= music.cover_center_x - (34.0 + music.cover_extra) / 2.0);
    let (left, width) = file_island_geometry(base, file_island_reveal(1.0, 1.0), 1);
    let file = file_chip_rect(left, width, 1);
    let wave_end = music.bar_start + 8.0 * music.bar_gap + music.bar_width;
    assert!(wave_end + 8.0 <= file.left);
}
#[test]
fn shelf_layout_scales_and_keeps_controls_apart() {
    for count in 0..=12 {
        let height = shelf_height(count);
        for i in 0..count.min(4) {
            let row = shelf_row(i);
            assert!(row.bottom < height);
            let path = trailing_button(row.right, row.top, 2);
            let copy = trailing_button(row.right, row.top, 1);
            let remove = trailing_button(row.right, row.top, 0);
            assert_eq!(copy.left - path.right, CONTROL_GAP);
            assert_eq!(remove.left - copy.right, CONTROL_GAP);
        }
        if count > 4 {
            let (prev, next) = page_buttons(shelf_footer(count));
            assert_eq!(prev.top - shelf_row(3).bottom, FOOTER_GAP);
            assert_eq!(height - next.bottom, PANEL_BOTTOM_PAD);
        }
    }
}
#[test]
fn codex_source_icon_path_parses() {
    let svg = include_str!("../assets/codex-icon.svg");
    let path = svg
        .split(" d=\"")
        .nth(1)
        .and_then(|part| part.split('\"').next())
        .and_then(skia_safe::Path::from_svg);
    assert!(path.is_some_and(|path| !path.is_empty()));
}

#[test]
fn answered_codex_banner_requires_a_matching_question() {
    let notice = notifications::Item {
        id: 5,
        created_at: 90,
        app_id: "OpenAI.Codex_2p2nqsd0c76g0!App".into(),
        title: "Codex".into(),
        body: "Ответьте: Какой вариант выбрать?".into(),
    };
    assert!(notice_matches_codex_question(
        &notice,
        "Какой вариант выбрать?"
    ));
    assert!(codex_banner_is_already_answered(&notice, Some(100)));
    assert!(!codex_banner_is_already_answered(&notice, Some(89)));
    assert!(!codex_banner_is_already_answered(&notice, None));
    assert!(!notice_matches_codex_question(&notice, "Другой вопрос"));
    assert!(!notice_matches_codex_question(&notice, ""));
    let mut other = notice;
    other.app_id = "another.app".into();
    assert!(!codex_banner_is_already_answered(&other, Some(100)));
    assert!(!notice_matches_codex_question(
        &other,
        "Какой вариант выбрать?"
    ));
}

#[test]
fn lyric_capsule_keeps_antialiased_corners_inside_the_native_region() {
    #[link(name = "gdi32")]
    extern "system" { fn PtInRegion(region: H, x: i32, y: i32) -> i32; }

    for scale in [0.72, 1.0, 1.25, 1.5, 2.0, 2.5] {
        for (width, height) in [(279.25, 66.5), (340.0, 94.0), (374.0, 122.0)] {
            let left = (W as f32 - width) / 2.0;
            let rect = Rect::from_xywh(left, 0.0, width, height);
            let radius = 29.0;
            let shape = RRect::new_rect_xy(rect, radius, radius);
            let size = ((W as f32 * scale).ceil() as i32, ((height + 4.0) * scale).ceil() as i32);
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::TRANSPARENT);
            canvas.scale((scale, scale));
            let mut fill = Paint::default();
            fill.set_color(Color::BLACK);
            let mut background = rect;
            background.outset((1.0, 1.0));
            canvas.draw_rect(background, &fill);
            fill.set_color(Color::from_rgb(105, 50, 165));
            canvas.draw_rect(rect, &fill);
            mask_lyric_capsule(canvas, shape);

            let stride = size.0 as usize * 4;
            let mut pixels = vec![0u8; stride * size.1 as usize];
            let info = skia_safe::ImageInfo::new_n32_premul(size, None);
            assert!(surface.read_pixels(&info, &mut pixels, stride, (0, 0)));

            let outline = IslandShape::scaled(left, width, height, radius, scale);
            let region = make_island_region(outline.window_region(true));
            assert!(!region.is_null());
            let (center_x, center_y) = outline.sample_point();
            let mut partial = 0;
            let mut clipped = 0;
            for (y, row) in pixels.chunks_exact(stride).enumerate() {
                for (x, pixel) in row.chunks_exact(4).enumerate() {
                    if pixel[3] > 0 && unsafe { PtInRegion(region, x as i32, y as i32) } == 0 {
                        clipped += 1;
                    }
                    if (1..255).contains(&pixel[3]) {
                        partial += 1;
                    }
                }
            }
            unsafe { DeleteObject(region); }
            assert_eq!(clipped, 0, "native region cut the Skia coverage at {scale} scale");
            assert!(partial > 20);
            assert_eq!(pixels[(center_y as usize) * stride + (center_x as usize) * 4 + 3], 255);
            let corner_x = (left * scale).ceil() as usize;
            assert_eq!(pixels[corner_x * 4 + 3], 0);
            assert!(pixels[stride * (size.1 as usize - 1)..].iter().all(|&channel| channel == 0));
        }
    }
}

#[test]
fn window_region_matches_collapsed_and_expanded_shapes() {
    #[link(name = "gdi32")]
    extern "system" {
        fn PtInRegion(region: H, x: i32, y: i32) -> i32;
    }
    for scale in [0.72, 1.0, 1.25, 1.5, 2.0, 2.5] {
        for (left, width, height, radius) in [(120.0, 240.0, 46.0, 23.0), (40.25, 399.5, 399.7, 30.0)] {
            let shape = IslandShape::scaled(left, width, height, radius, scale);
            let bounds = shape.window_region(false);
            let region = make_island_region(bounds);
            assert!(!region.is_null());
            let (x, y) = shape.sample_point();
            unsafe {
                assert_ne!(PtInRegion(region, x, y), 0);
                assert_eq!(PtInRegion(region, bounds.left - 1, y), 0);
                assert_eq!(PtInRegion(region, x, bounds.bottom + 1), 0);
                for y in (0..bounds.bottom).step_by(3) {
                    for x in (bounds.left..bounds.right).step_by(3) {
                        if shape.contains(x as f32 + 0.5, y as f32 + 0.5) {
                            assert_ne!(PtInRegion(region, x, y), 0, "missing interior at {x}, {y}, scale {scale}");
                        }
                    }
                }
                DeleteObject(region);
            }
        }
    }
}

#[test]
fn pointer_motion_only_invalidates_changed_hover_regions() {
    let mut hover = HoverRegions::default();
    hover.begin_frame((15.0, 15.0));
    assert!(hover.hit(Rect::from_xywh(10.0, 10.0, 20.0, 20.0)));
    assert!(!hover.hit(Rect::from_xywh(20.0, 10.0, 20.0, 20.0)));

    assert!(!hover.changed((15.0, 15.0), (19.0, 19.0)));
    assert!(hover.changed((19.0, 19.0), (20.0, 19.0)));
    assert!(hover.changed((21.0, 19.0), (30.0, 19.0)));
    assert!(hover.changed((35.0, 19.0), (40.0, 19.0)));

    hover.begin_frame((15.0, 15.0));
    assert!(!hover.changed((15.0, 15.0), (45.0, 45.0)));
}

#[test]
fn buttons_animate_quick_clicks_and_respect_reduced_motion() {
    let rect = button_rect(10.0, 10.0);
    let mut animations = ButtonAnimations::default();
    animations.begin_frame(0.016, false);
    let (hover, _) = animations.values(rect, true);
    assert!(hover > 0.0 && hover < 1.0);
    animations.press((20.0, 20.0));
    animations.release();
    animations.begin_frame(0.016, false);
    let (_, pressed) = animations.values(rect, true);
    assert!(pressed > 0.0);
    animations.begin_frame(0.016, true);
    let (hover, pressed) = animations.values(rect, false);
    assert_eq!((hover, pressed), (0.0, 0.0));
    assert!(!animations.moving);
}

#[test]
fn icon_changes_animate_and_reduced_motion_finishes_immediately() {
    let rect = button_rect(260.0, PANEL_TOP + 12.0);
    let mut buttons = ButtonAnimations::default();
    buttons.begin_frame(0.016, false);
    assert!(buttons.icon_transition(rect, Icon::Plus).0.is_none());
    buttons.begin_frame(0.016, false);
    let (old, progress) = buttons.icon_transition(rect, Icon::Check);
    assert!(matches!(old, Some(Icon::Plus)) && progress > 0.0 && progress < 1.0);
    assert!(buttons.moving);
    buttons.begin_frame(0.016, true);
    let (old, progress) = buttons.icon_transition(rect, Icon::Check);
    assert!(old.is_none() && progress == 1.0 && !buttons.moving);
}

#[test]
fn windows_input_host_is_excluded_without_hiding_normal_windows() {
    assert!(is_windows_input_host(
        r"C:\Windows\SystemApps\TextInputHost.exe",
        "Любое имя"
    ));
    assert!(is_windows_input_host("", "Окно ввода Windows"));
    assert!(is_windows_input_host("", "Windows Input Experience"));
    assert!(!is_windows_input_host(r"C:\Apps\example.exe", "Редактор"));
}

#[test]
fn download_actions_fit_the_existing_file_panel() {
    let tab = downloads_tab_button();
    assert!(tab.top > settings_button().bottom);
    assert_eq!(shelf_row(0).top - tab.bottom, CONTROL_GAP);
    for index in 0..4 {
        let row = shelf_row(index);
        let (open, reveal) = download_actions(row);
        assert_eq!(open.top, row.top);
        assert_eq!(reveal.bottom, row.bottom);
        assert!(open.right < reveal.left && reveal.right == row.right);
    }
}

#[test]
fn screen_mirror_has_an_independent_utility_button_and_panel() {
    use quick_access::Shortcut;
    let entries = ordered_shortcuts(&Shortcut::ALL, quick_access::Shortcuts::benchmark(0), true);
    assert!(entries.contains(&Shortcut::ScreenMirror));
    assert!(entries.contains(&Shortcut::Files));
    let power = airplay_power_button();
    let height = quick_height(Shortcut::ScreenMirror, 0);
    assert!(power.top > settings_button().bottom);
    let autostart = airplay_autostart_row();
    assert!(autostart.top > TOOLBAR_LIST_TOP + 37.0);
    assert_eq!(height, autostart.bottom + PANEL_BOTTOM_PAD);
    assert!(height < shelf_height(4));
}

#[test]
fn notification_list_fits_and_pagination_stays_separate() {
    let clear = notification_clear_button();
    assert_eq!(clear.right, RIGHT);
    assert_eq!(clear.width(), BUTTON_SIZE);
    assert!(clear.top > settings_button().bottom);
    assert_eq!(notification_row(0).top - clear.bottom, CONTROL_GAP);
    for count in [0, 1, 2, 3, 4, 40, 100] {
        let height = notification_panel_height(count);
        assert!(height < HT as f32);
        for index in 0..count.min(NOTIFICATION_PAGE_SIZE) {
            let row = notification_row(index);
            assert!(row.left >= LEFT && row.right <= RIGHT);
            let remove = notification_remove_button(row);
            assert!(remove.left > row.left + 300.0 && remove.right <= row.right);
            assert!(remove.top >= row.top && remove.bottom <= row.bottom);
            assert!(row.bottom <= notification_footer(count));
            if index > 0 {
                assert_eq!(row.top - notification_row(index - 1).bottom, CONTROL_GAP);
            }
        }
        if count > NOTIFICATION_PAGE_SIZE {
            let (previous, next) = page_buttons(notification_footer(count));
            assert_eq!(previous.top - notification_footer(count), FOOTER_GAP);
            assert!(previous.right < next.left && next.bottom < height);
        }
    }
}
#[test]
fn notification_width_tracks_slide_without_early_collapse() {
    assert_eq!(notification_visuals(1.0, true), (0.0, 0.0));
    assert_eq!(notification_visuals(0.0, true), (1.0, 1.0));
    assert_eq!(notification_visuals(-0.5, true), (1.0, 1.0));
    assert_eq!(notification_visuals(-0.85, true).0, 1.0);
    assert_eq!(notification_visuals(-1.0, true), (0.0, 0.0));
    assert_eq!(notification_visuals(0.0, false), (0.0, 0.0));
}
#[test]
fn notification_opening_retires_displayed_or_exiting_banner() {
    assert!(retire_notification_on_open(false, true, true, 0.0));
    assert!(retire_notification_on_open(false, true, true, -0.95));
    assert!(!retire_notification_on_open(false, true, true, 1.0));
    assert!(!retire_notification_on_open(true, true, true, 0.0));
    assert!(!retire_notification_on_open(false, true, false, 0.0));
}

#[test]
fn retiring_notification_fades_without_reappearing() {
    let mut fade = Motion {
        value: 1.0,
        velocity: 0.0,
    };
    let mut last = fade.value;
    for _ in 0..120 {
        fade.step(0.0, 1.0 / 120.0, 22.0, false);
        assert!(fade.value <= last && fade.value >= 0.0);
        last = fade.value;
    }
    assert_eq!(fade.value, 0.0);
    let mut reduced = Motion {
        value: 1.0,
        velocity: 0.0,
    };
    reduced.step(0.0, 0.001, 22.0, true);
    assert_eq!(reduced.value, 0.0);
}

#[test]
fn notification_slide_moves_right_to_center_then_left() {
    let mut slide = Motion {
        value: 1.0,
        velocity: 0.0,
    };
    slide.step(0.0, 0.05, 15.0, false);
    assert!(slide.value > 0.0 && slide.value < 1.0);
    slide.step(0.0, 1.0, 15.0, false);
    assert_eq!(slide.value, 0.0);
    slide.step(-1.0, 0.05, 15.0, false);
    assert!(slide.value < 0.0 && slide.value > -1.0);
    slide.step(-1.0, 0.01, 15.0, true);
    assert_eq!(slide.value, -1.0);
}
#[test]
fn notification_exit_has_time_to_travel_before_collapse() {
    let mut slide = Motion {
        value: 0.0,
        velocity: 0.0,
    };
    slide.step(-1.0, 0.3, 6.5, false);
    assert!(slide.value > -0.65 && slide.value < -0.4);
    assert_eq!(notification_visuals(slide.value, true).0, 1.0);
    slide.step(-1.0, 1.5, 6.5, false);
    assert!(slide.value < -0.99);
}
#[test]
fn notification_transition_handles_rapid_changes_and_reduced_motion() {
    let a = notifications::Item {
        title: "a".into(),
        body: "one".into(),
        ..Default::default()
    };
    let b = notifications::Item {
        title: "b".into(),
        body: "two".into(),
        ..Default::default()
    };
    let mut transition = NotificationTransition::default();
    transition.replace(None, false);
    assert!(!transition.step(0.016, false));
    transition.replace(Some(&a), false);
    assert!(transition.step(0.04, false));
    transition.replace(Some(&b), false);
    assert_eq!(transition.previous.as_ref().unwrap().title, "a");
    assert!(!transition.step(0.016, true));
    assert!(transition.previous.is_none());
    assert_eq!(transition.eased(), 1.0);
}
#[test]
fn lyric_transition_handles_rapid_changes_and_reduced_motion() {
    let mut transition = LyricTransition::default();
    transition.set("first", false);
    assert!(!transition.step(0.016, false));
    transition.set("second", false);
    assert!(transition.step(0.04, false));
    assert_eq!(transition.previous, "first");
    transition.set("third", false);
    assert_eq!(transition.previous, "first");
    assert_eq!(transition.current, "third");
    assert!(!transition.step(0.016, true));
    assert!(transition.previous.is_empty());
    assert_eq!(transition.eased(), 1.0);
}

#[test]
fn lyric_layout_collapses_when_no_line_is_visible() {
    let lines = lyrics::parse_lrc("[00:01.00]one\n[00:02.00]\n[00:03.00]two");
    let active = lyrics::current_line(&lines, 1500).is_some();
    let gap = lyrics::current_line(&lines, 2500).is_some();
    assert!(lyrics_layout_visible(false, true, true, active));
    assert!(!lyrics_layout_visible(false, true, true, gap));
    assert!(!lyrics_layout_visible(false, true, false, active));
    assert!(!lyrics_layout_visible(true, true, true, active));
    assert!(!lyrics_layout_visible(false, false, true, active));
}
#[test]
fn cover_render_uses_downsampled_detail() {
    let mut source = skia_safe::surfaces::raster_n32_premul((128, 128)).unwrap();
    let mut paint = Paint::default();
    source.canvas().clear(Color::BLACK);
    paint.set_color(Color::WHITE);
    for x in (0..128).step_by(4) {
        source.canvas().draw_rect(Rect::from_xywh(x as f32, 0.0, 1.0, 128.0), &paint);
    }
    let image = image_with_mipmaps(source.image_snapshot());
    let mut result = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
    paint_cover(result.canvas(), &image, Rect::from_wh(1.0, 1.0), 1.0);
    let info = skia_safe::ImageInfo::new((1, 1), skia_safe::ColorType::RGBA8888,
        skia_safe::AlphaType::Unpremul, None);
    let mut pixel = [0u8; 4];
    assert!(result.image_snapshot().read_pixels(&info, &mut pixel, 4, (0, 0),
        skia_safe::image::CachingHint::Disallow));
    assert!((pixel[0] as i32 - 64).abs() <= 4, "rendered pixel: {pixel:?}");
}

#[test]
fn mipmapped_downscale_preserves_fine_detail_average() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((128, 128)).unwrap();
    let canvas = surface.canvas();
    canvas.clear(Color::BLACK);
    let mut paint = Paint::default();
    paint.set_color(Color::WHITE);
    for x in (0..128).step_by(4) {
        canvas.draw_rect(Rect::from_xywh(x as f32, 0.0, 1.0, 128.0), &paint);
    }
    let original = surface.image_snapshot();
    let mipmapped = image_with_mipmaps(original.clone());
    assert!(mipmapped.has_mipmaps());
    let sample = |image: &skia_safe::Image, options: skia_safe::SamplingOptions| {
        let mut result = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        result.canvas().draw_image_rect_with_sampling_options(
            image, None, Rect::from_wh(1.0, 1.0), options, &Paint::default(),
        );
        let info = skia_safe::ImageInfo::new((1, 1), skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul, None);
        let mut pixels = [0u8; 4];
        assert!(result.image_snapshot().read_pixels(&info, &mut pixels, 4, (0, 0),
            skia_safe::image::CachingHint::Disallow));
        pixels[0] as i32
    };
    let old = sample(&original, skia_safe::SamplingOptions::new(
        skia_safe::FilterMode::Linear, skia_safe::MipmapMode::None));
    let new = sample(&mipmapped, image_sampling());
    assert!((new - 64).abs() < (old - 64).abs(), "linear={old}, mipmapped={new}");
}

#[test]
fn album_background_is_blurred_once() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((96, 96)).unwrap();
    let canvas = surface.canvas();
    canvas.clear(Color::BLACK);
    let mut paint = Paint::default();
    paint.set_color(Color::WHITE);
    canvas.draw_rect(Rect::from_xywh(48.0, 0.0, 48.0, 96.0), &paint);
    let original = surface.image_snapshot();
    let blurred = blurred_cover(&original).unwrap();
    let info = skia_safe::ImageInfo::new(
        (1, 1),
        skia_safe::ColorType::RGBA8888,
        skia_safe::AlphaType::Unpremul,
        None,
    );
    let mut px = [0u8; 4];
    assert!(blurred.read_pixels(
        &info,
        &mut px,
        4,
        (47, 48),
        skia_safe::image::CachingHint::Disallow
    ));
    assert!(px[0] > 10 && px[0] < 245, "edge was not blurred: {px:?}");
}

#[test]
fn artwork_background_crops_without_stretching() {
    let wide = cover_fill_source(100.0, 100.0, 400.0, 200.0).unwrap();
    assert!((wide.width() / wide.height() - 2.0).abs() < 0.001);
    assert!((wide.top - 25.0).abs() < 0.001);
    let tall = cover_fill_source(100.0, 100.0, 200.0, 400.0).unwrap();
    assert!((tall.width() / tall.height() - 0.5).abs() < 0.001);
    assert!(cover_fill_source(0.0, 100.0, 200.0, 400.0).is_none());
}

#[test]
fn download_badge_moves_to_the_side_then_returns() {
    let now = Instant::now();
    let mut feedback = CompactFeedback::new(
        CompactFeedbackKind::Downloading(downloads::Transfer { path: "file.zip".into(), bytes: 32 }),
        now, Duration::from_secs(8),
    );
    let after_hold = now + DOWNLOAD_START_HOLD;
    assert_eq!(feedback.download_dock_target(now + FEEDBACK_IN), 0.0);
    assert_eq!(feedback.download_dock_target(after_hold), 1.0);
    assert!(feedback.step(after_hold, 0.016, false));
    let first = feedback.download_dock();
    assert!(first > 0.0 && first < 0.2);
    feedback.step(after_hold, 0.016, false);
    assert!(feedback.download_dock() > first);
    feedback.step(after_hold, 0.016, true);
    assert_eq!(feedback.download_dock(), 1.0);

    let card = compact_feedback_bounds(380.0, 94.0, 1.0, false);
    let halfway = download_badge_bounds(card, 450.0, 0.5, 0.0, 23.0);
    assert!(halfway.center_x() > card.left + 32.0 && halfway.center_y() < card.center_y());
    for base in [240.0, 340.0] {
        for side in [-1, 1] {
            let (left, width) = file_island_geometry(base, 1.0, side);
            let left = fit_island_left(left, width + DOWNLOAD_SIDE_WIDTH);
            let outer_right = left + width + DOWNLOAD_SIDE_WIDTH;
            assert!(outer_right <= W as f32 - 2.0);
            let badge = download_badge_bounds(card, outer_right, 1.0, 0.0, 23.0);
            let file = file_chip_rect(left, width, side);
            assert!(badge.left >= file.right + 4.0);
            let hovered_right = badge.center_x() + badge.width() * 1.12 / 2.0;
            assert!(hovered_right <= outer_right - 14.0 && badge.bottom < 46.0);
        }
    }
    feedback.show_details = Some(true);
    assert_eq!(feedback.download_dock_target(after_hold), 0.0);
    feedback.step(after_hold, 0.016, false);
    assert!(feedback.download_dock() < 1.0 && feedback.download_dock() > 0.8);
    feedback.kind = CompactFeedbackKind::Download("file.zip".into());
    feedback.step(after_hold, 0.016, true);
    assert_eq!(feedback.download_dock(), 0.0);
}

#[test]
fn another_download_completing_keeps_the_active_badge() {
    let now = Instant::now();
    let mut feedback = CompactFeedback::new(
        CompactFeedbackKind::Downloading(downloads::Transfer { path: "active.zip".into(), bytes: 32 }),
        now, Duration::from_secs(3),
    );
    assert!(!feedback.complete_download(std::path::Path::new("other.zip"), now));
    assert!(matches!(feedback.kind, CompactFeedbackKind::Downloading(_)));
    assert!(feedback.complete_download(std::path::Path::new("active.zip"), now));
    assert!(matches!(feedback.kind, CompactFeedbackKind::Download(_)));
}

#[test]
fn compact_download_badge_animates_in_grayscale() {
    let badge = Rect::from_xywh(12.0, 12.0, 24.0, 24.0);
    let info = skia_safe::ImageInfo::new_n32_premul((48, 48), None);
    let frame = |phase| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((48, 48)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        draw_download_badge(canvas, badge, 255, 1.0, 0.0, phase, 0.0, FeedbackColors::ORDINARY);
        let mut pixels = vec![0; 48 * 48 * 4];
        assert!(surface.read_pixels(&info, &mut pixels, 48 * 4, (0, 0)));
        pixels
    };
    let resting = frame(0.0);
    assert_ne!(resting, frame(0.25));
    assert!(resting.chunks_exact(4).all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2]));

    let mut surface = skia_safe::surfaces::raster_n32_premul((48, 48)).unwrap();
    surface.canvas().clear(Color::TRANSPARENT);
    compact_discord_icon(surface.canvas(), Rect::from_xywh(10.0, 12.0, 13.0, 24.0), 255);
    let mut pixels = vec![0; 48 * 48 * 4];
    assert!(surface.read_pixels(&info, &mut pixels, 48 * 4, (0, 0)));
    let visible = |x: usize, y: usize| pixels[(y * 48 + x) * 4 + 3] > 28;
    assert!((14..20).any(|x| (12..36).any(|y| visible(x, y))));
    assert!(!(0..48).filter(|x| !(13..21).contains(x)).any(|x| (0..48).any(|y| visible(x, y))));

    if let Some(path) = std::env::var_os("WINDOW_ISLAND_BADGE_PREVIEW") {
        let mut surface = skia_safe::surfaces::raster_n32_premul((480, 400)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::from_rgb(34, 35, 40));
        let font = Font::new(
            skia_safe::FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap(),
            15.0,
        );
        for (row, base, height, phase) in [(10.0, 240.0, 46.0, 0.1), (66.0, 340.0, 94.0, 0.5)] {
            canvas.save();
            canvas.translate((0.0, row));
            let (left, width) = file_island_geometry(base, 1.0, 1);
            let left = fit_island_left(left, width + DOWNLOAD_SIDE_WIDTH);
            let outer_right = left + width + DOWNLOAD_SIDE_WIDTH;
            let slot_width = 27.0;
            let dock_y = if height > 46.0 { 27.0 } else { 23.0 };
            rounded(canvas, Rect::from_xywh(left - slot_width, 0.0, width + DOWNLOAD_SIDE_WIDTH + slot_width, height), 23.0, Color::BLACK);
            compact_discord_icon(canvas, Rect::from_xywh(left - slot_width, dock_y - 12.0, slot_width, 24.0), 255);
            let file = file_chip_rect(left, width, 1);
            rounded(canvas, file, 10.0, Color::from_rgb(36, 37, 43));
            draw_button_icon(canvas, file, Icon::File, 255, 1.0);
            let card = compact_feedback_bounds(base, height, 1.0, false);
            let badge = download_badge_bounds(card, outer_right, 1.0, 0.0, dock_y);
            let hover = if height > 46.0 { 1.0 } else { 0.0 };
            draw_download_badge(canvas, badge, 255, 1.0, hover, phase, 0.0, FeedbackColors::ORDINARY);
            draw_label(canvas, &font, "17:28", 220.0, 29.0, Color::WHITE);
            if height > 46.0 {
                draw_label(canvas, &font, "Текст песни", 196.0, 68.0, Color::WHITE);
            }
            canvas.restore();
        }
        let now = Instant::now();
        let path_label = std::path::PathBuf::from("Название файла с длинным именем — выпуск 2026.zip");
        for (row, kind, check) in [
            (170.0, CompactFeedbackKind::Downloading(downloads::Transfer { path: path_label.clone(), bytes: 1_600_000 }), 0.0),
            (248.0, CompactFeedbackKind::Download(path_label), 1.0),
        ] {
            let feedback = CompactFeedback::new(kind, now, Duration::from_secs(4));
            let bounds = Rect::from_xywh(50.0, row, 380.0, 62.0);
            draw_compact_feedback(canvas, &feedback, &font, bounds, 255, 0.55, FeedbackColors::ORDINARY);
            let badge = download_badge_bounds(bounds, bounds.right, 0.0, 0.0, 23.0);
            draw_download_badge(canvas, badge, 255, 0.0, 0.0, 0.1, check, FeedbackColors::ORDINARY);
        }
        let left_side = updates_ui::SIDE + DISCORD_SIDE_WIDTH;
        let (_, content_left, _, width) = island_geometry(320.0, 0.0, 1, 0.0, left_side);
        let left = content_left - left_side;
        let capsule = Rect::from_xywh(left, 338.0, width + left_side, 52.0);
        let shape = RRect::new_rect_xy(capsule, 26.0, 26.0);
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(Color::from_rgb(27, 35, 54));
        canvas.draw_rrect(shape, &paint);
        let center_y = capsule.center_y();
        let discord = Rect::from_xywh(left + updates_ui::SIDE, center_y - 12.0, DISCORD_SIDE_WIDTH, 24.0);
        compact_discord_icon(canvas, discord, 255);
        let mut updates = updates_ui::UpdateUi::default();
        updates.draw_compact(
            canvas, &font, shape, capsule, update_slot_badge(content_left - DISCORD_SIDE_WIDTH, updates_ui::SIDE, center_y),
            updates_ui::Compact { dock: 1.0, visibility: 1.0, moving: false }, true,
            &mut HoverRegions::default(), &mut ButtonAnimations::default(),
        );
        draw_label(canvas, &font, "17:28", 220.0, center_y + 5.0, Color::WHITE);
        let png = surface.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
        std::fs::write(path, png.as_bytes()).unwrap();
    }
}

#[test]
fn music_notice_aligns_icon_and_text_within_the_available_header() {
    for (left, width) in [(68.0, 344.0), (76.0, 336.0), (58.0, 336.0)] {
        let header = Rect::from_xywh(left, 0.0, width, 62.0);
        let resting = compact_notice_layout(header, 0.0, 1.0);
        assert_eq!(resting.icon.center_y(), header.center_y());
        assert_eq!(resting.tile.center_y(), header.center_y());
        assert_eq!(resting.tile.left - resting.veil.left, 13.0);
        assert_eq!(resting.veil.right - resting.text_right, 13.0);
        assert_eq!(resting.text_left - resting.tile.right, 10.0);
        for shift in [-100.0, 100.0] {
            let moving = compact_notice_layout(header, shift, 1.0);
            assert_eq!(moving.icon.left - resting.icon.left, shift);
            assert_eq!(moving.text_left - resting.text_left, shift);
            assert_eq!(moving.text_right - moving.text_left, resting.text_right - resting.text_left);
        }
    }
    let ordinary = compact_notice_layout(Rect::from_xywh(70.0, 0.0, 340.0, 46.0), 0.0, 0.0);
    assert_eq!(ordinary.icon.left, 78.0);
    assert_eq!(ordinary.text_left, 106.0);
    assert_eq!(ordinary.text_right - ordinary.text_left, 278.0);
}

#[test]
fn music_notification_replaces_media_only_under_the_moving_panel() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((120, 82)).unwrap();
    let canvas = surface.canvas();
    let cover_color = Color::from_rgb(83, 33, 110);
    canvas.clear(cover_color);
    let header = Rect::from_xywh(10.0, 0.0, 100.0, 62.0);
    canvas.save_layer_alpha_f(header, 1.0);
    let mut media = Paint::default();
    media.set_color(Color::WHITE);
    canvas.draw_rect(Rect::from_xywh(20.0, 20.0, 80.0, 24.0), &media);
    mask_music_notice(canvas, header, Rect::from_xywh(60.0, 0.0, 100.0, 62.0), 1.0);
    canvas.restore();
    canvas.draw_rect(Rect::from_xywh(30.0, 68.0, 60.0, 4.0), &media);

    let info = skia_safe::ImageInfo::new(
        (1, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Premul, None,
    );
    for (point, expected) in [
        ((40, 25), [255, 255, 255, 255]),
        ((80, 25), [83, 33, 110, 255]),
        ((80, 69), [255, 255, 255, 255]),
    ] {
        let mut pixel = [0; 4];
        assert!(surface.read_pixels(&info, &mut pixel, 4, point));
        assert_eq!(pixel, expected);
    }
}

#[test]
fn music_feedback_preserves_the_color_behind_volume_and_download() {
    let font = Font::new(
        skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", FontStyle::normal()).unwrap(),
        15.0,
    );
    let now = Instant::now();
    let volume = CompactFeedbackKind::Volume(Ok(system_status::AppVolume {
        name: "Music".into(),
        path: None,
        level: 68,
        previous_level: 68,
        muted: false,
    }));
    let downloading = CompactFeedbackKind::Downloading(downloads::Transfer {
        path: "example.zip".into(),
        bytes: 2_400_000,
    });
    let downloaded = CompactFeedbackKind::Download("example.zip".into());
    for kind in [volume, downloading, downloaded] {
        let feedback = CompactFeedback::new(kind, now, Duration::from_secs(4));
        for color in [Color::from_rgb(108, 19, 29), Color::from_rgb(29, 19, 108)] {
            let mut surface = skia_safe::surfaces::raster_n32_premul((344, 66)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(color);
            let bounds = Rect::from_xywh(6.0, 2.0, 332.0, 62.0);
            let colors = FeedbackColors {
                music: 1.0,
                accent: [f32::from(color.r()), f32::from(color.g()), f32::from(color.b())],
            };
            draw_compact_feedback(canvas, &feedback, &font, bounds, 255, 0.55, colors);

            let info = skia_safe::ImageInfo::new(
                (1, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Opaque, None,
            );
            let mut pixel = [0_u8; 4];
            assert!(surface.read_pixels(&info, &mut pixel, 4, (270, 10)));
            assert_eq!(pixel[0] > pixel[2], color.r() > color.b());
            assert!(pixel[0].abs_diff(pixel[2]) > 60);
        }
    }
}

#[test]
fn enlarged_visualizer_uses_the_header_without_overlapping_text_or_side_slots() {
    for lyrics in [0.0, 1.0] {
        for mode in [0.0, 1.0] {
            for file_side in [-1, 1] {
                let clock_width = 101.0;
                let width = if mode == 1.0 { MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH }
                    else { 240.0 + 100.0 * lyrics };
                let width = width + (1.0 - mode) * CIRCULAR_VISUALIZER_WIDTH;
                let (base, left, with_file, _) =
                    island_geometry(width, 1.0, file_side, DOWNLOAD_SIDE_WIDTH, 0.0);
                let main_left = left + if file_side < 0 { with_file - base } else { 0.0 };
                let right = main_left + base;
                let mut layout = compact_media_layout(lyrics, width, clock_width);
                fit_compact_media(&mut layout, clock_width, right, 0.0);
                let mut layout = music_mode_layout(layout, mode, 1.0, MUSIC_CIRCULAR_TEXT_MAX_WIDTH);
                let original_height = layout.bar_amplitude;
                let bottom = 46.0 + (1.0 - mode) * CIRCULAR_VISUALIZER_HEIGHT
                    + mode * (MUSIC_MODE_EXTRA_HEIGHT + MUSIC_STYLE_EXTRA_HEIGHT);
                let mut previous = layout;
                grow_circular_visualizer(&mut previous, 1.0, 0.0, bottom + mode * CIRCULAR_VISUALIZER_HEIGHT);
                grow_circular_visualizer(&mut layout, 1.0, mode, bottom);
                assert_eq!(layout.bar_amplitude, previous.bar_amplitude);
                layout.bar_start += (main_left + base / 2.0 - W as f32 / 2.0) * mode;
                let start = layout.bar_start;
                let end = if file_side > 0 {
                    (right - COMPACT_MEDIA_GAP).min(compact_file_chip(left, with_file, file_side, mode).left - COMPACT_MEDIA_GAP)
                } else { right - COMPACT_MEDIA_GAP };
                fit_spectrum(&mut layout, start, end);
                let edge = layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width;
                assert!(edge <= end.max(start) + 0.01);
                assert!(layout.bar_amplitude > original_height + 16.0);
                let height = layout.bar_amplitude + 2.5;
                if mode == 1.0 {
                    assert!(edge - start >= height * (0.47 / 0.42));
                    assert!(start - visualizer::REVEAL_SHIFT >= MUSIC_TEXT_LEFT
                        + MUSIC_CIRCULAR_TEXT_MAX_WIDTH + COMPACT_MEDIA_GAP + main_left + base / 2.0 - W as f32 / 2.0);
                } else {
                    assert!(layout.center_y - height / 2.0 > 0.0 && layout.center_y + height / 2.0 < bottom);
                }
            }
        }
    }
}

#[test]
fn music_header_keeps_file_and_download_slots_clear_of_media() {
    for lyrics in [0.0, 1.0] {
        let header = 46.0 + MUSIC_MODE_EXTRA_HEIGHT;
        let card = compact_feedback_bounds(MUSIC_MODE_WIDTH, header + 48.0 * lyrics, 1.0, false);
        let media = music_mode_layout(compact_media_layout(lyrics, MUSIC_MODE_WIDTH, 55.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
        for side in [-1, 1] {
            let (base, left, with_file, total) =
                island_geometry(MUSIC_MODE_WIDTH, 1.0, side, DOWNLOAD_SIDE_WIDTH, 0.0);
            let file = compact_file_chip(left, with_file, side, 1.0);
            let main_left = left + if side < 0 { with_file - base } else { 0.0 };
            let shift = main_left + base / 2.0 - W as f32 / 2.0;
            let badge = download_badge_bounds(card, left + total, 1.0, 1.0, media.center_y);
            assert_eq!(file.center_y(), media.center_y);
            assert_eq!(badge.center_y(), media.center_y);
            assert!(badge.left > file.right && badge.right < left + total);
            assert!(file.bottom < header && badge.bottom < header);
            if side < 0 {
                let cover_left = media.cover_center_x + shift - (34.0 + media.cover_extra + 5.0) / 2.0;
                assert!(file.right < cover_left);
            } else {
                let spectrum_right = media.bar_start + shift + 8.0 * media.bar_gap + media.bar_width;
                assert!(spectrum_right < file.left);
            }
            assert_eq!(base, MUSIC_MODE_WIDTH);
            assert!(card.top >= header + 48.0 * lyrics);
            let in_transit = download_badge_bounds(card, left + total, 0.5, 1.0, media.center_y);
            assert!(in_transit.top > header + 48.0 * lyrics);
        }
    }
}

#[test]
fn compact_feedback_extends_below_music_and_shrinks_on_exit() {
    for base in [46.0, 62.0, 94.0, 110.0] {
        let shown = compact_feedback_bounds(380.0, base, 1.0, false);
        let entering = compact_feedback_bounds(290.0, base, 0.45, false);
        let exiting = compact_feedback_bounds(290.0, base, 0.45, true);
        assert!(shown.top > base);
        assert!(shown.bottom < base + FEEDBACK_ROW);
        assert!(shown.width() > entering.width());
        assert!(entering.top > shown.top && exiting.top < shown.top);
    }
    let born = Instant::now();
    let feedback = CompactFeedback::new(
        CompactFeedbackKind::Download("long-filename.zip".into()), born, Duration::from_secs(4),
    );
    assert_eq!(feedback.phase_visible(born, true), 1.0);
    assert_eq!(feedback.phase(born), 0.0);
    assert_eq!(feedback.phase(born + FEEDBACK_IN), 1.0);
    assert!(feedback.phase(feedback.expires - FEEDBACK_OUT / 2) < 1.0);
    assert_eq!(feedback.phase(feedback.expires), 0.0);
}

#[test]
fn music_styles_migrate_and_fit_the_capsule() {
    assert_eq!(decode_music_mode(None, true), Some(MusicStyle::Classic));
    assert_eq!(decode_music_mode(None, false), None);
    assert_eq!(decode_music_mode(Some(0), true), None);
    assert_eq!(decode_music_mode(Some(2), false), Some(MusicStyle::Classic));
    assert_eq!(decode_music_mode(Some(3), false), Some(MusicStyle::Classic));
    assert_eq!(decode_music_mode(Some(4), false), Some(MusicStyle::Wave));
    assert_eq!(decode_music_mode(Some(5), false), Some(MusicStyle::Spectrum));
    assert_eq!(decode_music_mode(Some(6), false), Some(MusicStyle::Trajectories));
    assert_eq!(decode_music_mode(Some(7), false), Some(MusicStyle::RedNoise));
    assert_eq!(decode_music_mode(Some(8), false), Some(MusicStyle::Crt));
    assert!(music_style_back().right < music_style_color().left);
    assert!(music_style_color().right < music_style_off().left);
    assert!(music_style_color().bottom < music_style_row(0).top);
    let last_mode = music_style_row(MusicStyle::ALL.len() - 1);
    for index in 0..visualizer::Style::ALL.len() {
        let button = visualizer_style_button(index);
        assert!(button.top > last_mode.bottom && button.bottom < music_style_menu_height());
        assert!(button.left >= LEFT + 68.0 && button.right <= RIGHT);
        if index > 0 {
            assert_eq!(button.left - visualizer_style_button(index - 1).right, 6.0);
        }
    }
    let mut previous_width = 0.0;
    for (index, style) in MusicStyle::ALL.into_iter().enumerate() {
        let intensity = style.intensity();
        let width = MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH * intensity;
        let height = 46.0 + MUSIC_MODE_EXTRA_HEIGHT + MUSIC_STYLE_EXTRA_HEIGHT * intensity;
        let layout = music_mode_layout(compact_media_layout(1.0, width, 130.0), 1.0, intensity, MUSIC_TEXT_MAX_WIDTH);
        if !style.has_scene() { assert!(width > previous_width); }
        assert!(width <= MUSIC_MODE_WIDTH + MUSIC_STYLE_EXTRA_WIDTH);
        assert!(layout.center_y + (34.0 + layout.cover_extra) / 2.0 < height);
        assert!(layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width < (W as f32 + width) / 2.0 - 8.0);
        let menu_row = music_style_row(index);
        assert!(menu_row.bottom < music_style_menu_height());
        assert!(menu_row.top > music_style_off().bottom);
        for previous in 0..index {
            let other = music_style_row(previous);
            assert!(other.right < menu_row.left || other.bottom < menu_row.top);
        }
        assert!(menu_row.right <= RIGHT);
        previous_width = width;
    }
}

#[test]
fn music_mode_keeps_artwork_text_wave_and_controls_separate() {
    let layout = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 130.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
    let cover_radius = 27.5;
    let left = (W as f32 - MUSIC_MODE_WIDTH) / 2.0;
    assert!(layout.cover_center_x - cover_radius >= left + 8.0);
    assert!(layout.cover_center_x + cover_radius < 143.0);
    assert!(MUSIC_TEXT_LEFT + MUSIC_TEXT_MAX_WIDTH + COMPACT_MEDIA_GAP <= layout.bar_start - visualizer::REVEAL_SHIFT);
    assert!(layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width < left + MUSIC_MODE_WIDTH - 12.0);
    assert!(layout.center_y + cover_radius < 46.0 + MUSIC_MODE_EXTRA_HEIGHT);
    let short = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 130.0), 1.0, 0.0, 84.0);
    assert!((short.bar_gap - layout.bar_gap) * 8.0 > 20.0);
    assert_eq!(short.bar_start + 8.0 * short.bar_gap + short.bar_width,
        layout.bar_start + 8.0 * layout.bar_gap + layout.bar_width);
    assert_eq!(spectrum_bar_count(8.0 * short.bar_gap + short.bar_width), audio_meter::VISUAL_BANDS);
    assert_eq!(spectrum_bar_count(45.0), 9);
}

#[test]
fn compact_music_layout_expands_with_lyrics() {
    let small = compact_media_layout(0.0, 240.0, 120.0);
    let large = compact_media_layout(1.0, 340.0, 120.0);
    assert!(large.cover_center_x < small.cover_center_x);
    assert!(large.cover_extra > small.cover_extra);
    assert_eq!(large.center_y - small.center_y, 4.0);
    assert!(large.bar_gap > small.bar_gap && large.bar_amplitude > small.bar_amplitude);
    let right_edge = large.bar_start + 8.0 * large.bar_gap + large.bar_width;
    assert!(right_edge < W as f32 / 2.0 + 170.0);
    let wave_center = (large.bar_start + right_edge) / 2.0;
    assert!((large.cover_center_x + wave_center - W as f32).abs() < 0.01);
    assert!((large.cover_center_x - (W as f32 / 2.0 - (340.0 + 120.0) / 4.0)).abs() < 0.01);
    assert!(large.cover_center_x - (34.0 + large.cover_extra) / 2.0 > W as f32 / 2.0 - 170.0);
}

#[test]
fn reply_input_wrap_preserves_every_character() {
    let face = skia_safe::FontMgr::default()
        .match_family_style("Segoe UI", FontStyle::normal())
        .unwrap();
    let font = Font::from_typeface(face, 13.0);
    let text = "текст  с  пробелами";
    let lines = wrap_reply_input(&font, text, 65.0, 3).unwrap();
    assert_eq!(lines.concat(), text);
    assert!(lines
        .iter()
        .all(|line| text_fallback::width(&font, line) <= 65.0));
}

#[test]
fn lyrics_wrap_in_two_readable_lines() {
    let typeface = skia_safe::FontMgr::default()
        .match_family_style("Segoe UI", FontStyle::normal())
        .unwrap();
    let font = Font::from_typeface(typeface, 13.0);
    let text = "Пусть эта строка песни уместится в две строчки";
    let lines = lyric_lines(&font, text, 150.0);
    assert_eq!(lines.len(), 2);
    assert!(lines
        .iter()
        .all(|line| text_fallback::width(&font, line) <= 150.0));
    assert!(!lines[0].ends_with(' '));
    assert!(lyric_lines(&font, "", 150.0).is_empty());
}

#[test]
fn audio_device_layout_has_separate_rows_and_navigation() {
    for outputs in 0..=8 {
        for inputs in 0..=8 {
            let out_top = device_output_top();
            let in_top = device_input_top(outputs);
            let out_bottom = device_row(out_top, outputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom;
            assert_eq!(device_nav(in_top).0.top - out_bottom, SECTION_GAP);
            assert_eq!(device_nav(out_top).0.top - microphone_button().bottom, SECTION_GAP);
            let input_end = device_row(in_top, inputs.clamp(1, DEVICE_PAGE_SIZE) - 1).bottom;
            assert_eq!(devices_height(outputs, inputs, false) - input_end, PANEL_BOTTOM_PAD);
            assert!(devices_height(outputs, inputs, true) - input_end >= PANEL_BOTTOM_PAD + SECTION_GAP);
            assert!(devices_height(outputs, inputs, false) < HT as f32);
            assert!(devices_button().right < W as f32 / 2.0 - 40.0);
        }
    }
}

#[test]
fn window_controls_fit_and_null_target_is_safe() {
    assert!(!valid_target(null_mut(), null_mut()));
    assert_eq!(target_title(null_mut()), "Нет активного окна");
    window_action(null_mut(), false);
    window_action(null_mut(), true);
    let minimize = window_minimize_button();
    let maximize = window_maximize_button();
    assert!(minimize.right <= maximize.left && maximize.right <= RIGHT);
    assert!(window_list_top() - maximize.bottom >= CONTROL_GAP);
    assert!(windows_button().right < settings_button().left);
    for count in [0, 1, 4, 5, 13] {
        assert!(window_view_height(count) < HT as f32);
        let rows = count.min(WINDOW_PAGE_SIZE);
        for index in 0..rows {
            assert!(window_list_row(index).bottom <= window_list_footer(count));
        }
        if count > WINDOW_PAGE_SIZE {
            let (previous, next) = page_buttons(window_list_footer(count));
            assert!(previous.right < next.left && next.bottom < window_view_height(count));
        }
    }
}

#[test]
fn embedded_windows_follow_content_and_shortcuts_stay_at_top() {
    for media in [false, true] {
        for master in [false, true] {
            for brightness in [false, true] {
                for mixer_visible in [false, true] {
                    for windows_count in [0, 1, 2, 3, 12] {
                        let panel = Panel {
                            media,
                            master,
                            brightness,
                            mixer_visible,
                            sessions: if mixer_visible { 8 } else { 0 },
                            inline_windows: true,
                            windows_count,
                            shortcut_offset: 44.0,
                        };
                        assert!(panel.height() < HT as f32);
                        assert!(panel.base() >= PANEL_TOP + BUTTON_SIZE);
                        assert!(panel.inline_windows_row(0).top > panel.content_height());
                        let (minimize, maximize) =
                            inline_window_buttons(panel.inline_windows_row(0));
                        assert!(minimize.right < maximize.left && maximize.right <= RIGHT);
                        assert!(
                            panel
                                .inline_windows_row(windows_count.min(2).max(1) - 1)
                                .bottom
                                <= panel.inline_windows_footer()
                        );
                        if windows_count > 2 {
                            assert!(
                                page_buttons(panel.inline_windows_footer()).1.bottom
                                    < panel.height()
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn spotify_match_requires_title_and_artist() {
    let track = media::Track {
        source: "Spotify.exe".into(),
        title: "Song".into(),
        artist: "Artist feat. Guest".into(),
        album: String::new(),
        playing: true,
        cover: None,
        position: 0,
        start: 0,
        end: 10,
        seekable: false,
    };
    assert!(spotify_track_matches(&track, "song", &["Artist".into()]));
    assert!(!spotify_track_matches(
        &track,
        "song",
        &["Different".into()]
    ));
    assert!(!spotify_track_matches(&track, "Other", &["Artist".into()]));
    assert!(!spotify_track_matches(&track, "song", &[]));
}
#[test]
fn lyrics_use_spotify_and_dotify_sessions_without_api_state() {
    let mut track = media::Track {
        source: "Spotify.exe".into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: String::new(),
        playing: true,
        cover: None,
        position: 0,
        start: 0,
        end: 180_000_0000,
        seekable: false,
    };
    assert_eq!(media_lyrics_query(&track).unwrap().duration, 180);
    assert!(spotify_lyrics_id(&track, &spotify::State::Disconnected).is_none());
    let id = "1VoTe7qVyqyMNLgZpQeugO";
    let state = spotify::State::Ready {
        title: track.title.clone(),
        artists: vec![track.artist.clone()],
        uri: Some(format!("spotify:track:{id}")),
        saved: None,
    };
    assert_eq!(spotify_lyrics_id(&track, &state), Some(id));
    assert!(lyrics::spotify_track_id("spotify:track:../invalid").is_none());
    track.source = "Dotify.exe".into();
    assert_eq!(media_lyrics_query(&track).unwrap().duration, 180);
    assert!(spotify_lyrics_id(&track, &state).is_none());
    assert!(!spotify_track_matches(&track, "Song", &["Artist".into()]));
    track.end = track.start;
    assert_eq!(media_lyrics_query(&track).unwrap().duration, 0);
    track.end = 180_000_0000;
    track.source = "Spotify.exe".into();
    track.title = "Another song".into();
    assert!(spotify_lyrics_id(&track, &state).is_none());
    track.source = "other-player".into();
    assert!(media_lyrics_query(&track).is_none());
}
#[test]
fn compact_battery_stays_clear_of_cover_and_spectrum() {
    let typeface = skia_safe::FontMgr::default()
        .match_family_style("Segoe UI", FontStyle::normal())
        .unwrap();
    let font = Font::from_typeface(typeface, 18.0);
    let center = W as f32 / 2.0;
    for charge in [1, 98, 100] {
        let text_width = font.measure_str(format!("16:27  ·  {charge}%"), None).0;
        for lyrics in [0.0, 0.5, 1.0] {
            for focus in [0.0, 0.5, 1.0] {
                let width = 240.0 + 100.0 * lyrics;
                let right = center + (width + 16.0 * focus * (1.0 - lyrics)) / 2.0;
                let mut media = compact_media_layout(lyrics, width, text_width);
                fit_compact_media(&mut media, text_width, right, focus);
                let cover_end = media.cover_center_x + (34.0 + media.cover_extra) / 2.0;
                assert!(cover_end <= center - text_width / 2.0 - COMPACT_MEDIA_GAP + 0.001);
                assert!(media.bar_start - visualizer::REVEAL_SHIFT
                    >= center + text_width / 2.0 + COMPACT_MEDIA_GAP - 0.001);
                let end = media.bar_start + 8.0 * media.bar_gap + media.bar_width;
                assert!(end <= right - COMPACT_MEDIA_GAP - focus * (FOCUS_HIT_WIDTH + FOCUS_GAP) + 0.001);
                assert!(end - media.bar_start >= 20.0);
            }
        }
    }
}

#[test]
fn focus_indicator_stays_in_header_and_clear_of_side_items() {
    for clock_width in [48.0, 58.0, 86.0] {
        for (lyrics, width, file_inset) in [(0.0, 240.0, 0.0), (0.0, 256.0, 8.0), (1.0, 340.0, 8.0)] {
            let center = W as f32 / 2.0;
            let right = center + width / 2.0;
            let mut media = compact_media_layout(lyrics, width, clock_width);
            let idle = compact_focus_bounds(right, 0.0, clock_width, &media, 0.0);
            assert_eq!(idle.left - (center + clock_width / 2.0), 9.0);
            fit_compact_media(&mut media, clock_width, right - file_inset, 1.0);
            let focus = compact_focus_bounds(right, 0.0, clock_width, &media, 1.0);
            let wave_end = media.bar_start + 8.0 * media.bar_gap + media.bar_width;
            assert!(media.bar_start > center + clock_width / 2.0);
            assert!((focus.left - wave_end - FOCUS_GAP).abs() < 0.001);
            assert_eq!(focus.center_y(), media.center_y);
            assert!(focus.bottom <= 46.0 && focus.right <= right - file_inset);
        }
    }
    for side in [-1, 1] {
        let (_, left, file_width, width) = island_geometry(
            MUSIC_MODE_WIDTH, 1.0, side, DOWNLOAD_SIDE_WIDTH + FOCUS_SIDE_WIDTH, 0.0,
        );
        let right = left + width;
        let media = music_mode_layout(compact_media_layout(1.0, MUSIC_MODE_WIDTH, 58.0), 1.0, 0.0, MUSIC_TEXT_MAX_WIDTH);
        let focus = compact_focus_bounds(right, 1.0, 58.0, &media, 1.0);
        let file = compact_file_chip(left, file_width, side, 1.0);
        let card = compact_feedback_bounds(380.0, 110.0, 1.0, false);
        let download = download_badge_bounds(card, right - FOCUS_SIDE_WIDTH, 1.0, 1.0, media.center_y);
        assert_eq!(focus.center_y(), 31.0);
        assert!(focus.bottom <= 46.0 + MUSIC_MODE_EXTRA_HEIGHT);
        assert!(file.right < download.left && download.right < focus.left);
        assert!(focus.right < right && right <= W as f32 - 2.0);
    }
}

#[test]
fn focus_controls_fit_in_the_notification_toolbar() {
    let first = notification_focus_preset(0);
    let second = notification_focus_preset(1);
    let focus = notification_focus_button();
    let clear = notification_clear_button();
    assert!(first.left >= LEFT + 100.0);
    assert!(first.right < second.left && second.right < focus.left);
    assert!(focus.right < clear.left && focus.top == clear.top);
    assert_eq!(notification_row(0).top - clear.bottom, CONTROL_GAP);
}

#[test]
fn timer_controls_fit_and_stay_separate() {
    for mode in [timers::Mode::Timer, timers::Mode::Stopwatch] {
        let buttons = timer_buttons(mode);
        assert!(timer_tab(0).right < timer_tab(1).left);
        assert_eq!(buttons[2].top - timer_tab(0).bottom, SECTION_GAP);
        assert!(buttons[2].right < buttons[3].left);
        assert!(buttons[3].bottom < quick_height(quick_access::Shortcut::Timer, 0));
        if mode == timers::Mode::Timer {
            let value = timer_value_rect();
            assert!(buttons[0].right < value.left && value.right < buttons[1].left);
            assert!(buttons[1].right < buttons[2].left);
        }
    }
}

#[test]
fn claude_request_routing_keeps_pending_requests_safe() {
    use AssistantRequestRoute::{Queue, Return, Show};
    assert_eq!(claude_request_route(false, true, false, false), Show);
    assert_eq!(claude_request_route(false, true, true, false), Queue);
    assert_eq!(claude_request_route(false, true, true, true), Return);
    assert_eq!(claude_request_route(false, true, false, true), Return);
    assert_eq!(claude_request_route(true, true, false, false), Return);
    assert_eq!(claude_request_route(false, false, false, false), Return);
}

#[test]
fn discord_title_controls_and_members_fit_in_the_compact_panel() {
    for has_bot in [false, true] {
        let title = discord_call_title(has_bot);
        let button_count = if has_bot { 5 } else { 4 };
        assert!(title.width() >= 120.0);
        assert_eq!(title.right + CONTROL_GAP, trailing_button(RIGHT, PANEL_TOP, button_count - 1).left);
        assert_eq!(title.bottom + CONTROL_GAP, discord_row(0).top);
        for index in 1..button_count {
            let left = trailing_button(RIGHT, PANEL_TOP, index);
            let right = trailing_button(RIGHT, PANEL_TOP, index - 1);
            assert_eq!(right.left - left.right, CONTROL_GAP);
        }
    }
    for count in 1..=PAGE_SIZE {
        assert_eq!(discord_height(count), discord_row(count - 1).bottom + PANEL_BOTTOM_PAD);
    }
    let (previous, next) = discord_page_buttons();
    assert_eq!(previous.top - discord_row(PAGE_SIZE - 1).bottom, DISCORD_ROW_GAP);
    assert_eq!(discord_height(PAGE_SIZE + 1), next.bottom + PANEL_BOTTOM_PAD);
    assert_eq!(discord_elapsed("2 часа, 32 минуты, 4 секунды").as_deref(), Some("2:32:04"));
    assert_eq!(discord_elapsed("5 minutes, 7 seconds").as_deref(), Some("05:07"));
    let svg = include_str!("../assets/discord-icon.svg");
    let (_, tail) = svg.split_once(" d=\"").unwrap();
    let data = tail.split_once('"').unwrap().0;
    assert!(skia_safe::Path::from_svg(data).is_some());
    assert_eq!(svg.matches("<path ").count(), 1);
    assert!(svg.contains("fill=\"white\"") && !svg.contains("<rect"));
}

#[test]
fn more_tools_keep_quick_settings_separate_and_fit_the_panel() {
    let hidden = quick_access::Shortcut::ScreenMirror;
    let mut shortcuts = quick_access::Shortcuts::benchmark(hidden.mask());
    shortcuts.benchmark_hide_quick(hidden);
    assert_eq!(shortcuts.placement(hidden), quick_access::Placement::More);
    assert!(!shortcuts.hidden(hidden));
    assert!(!ordered_shortcuts(&quick_access::Shortcut::ALL, shortcuts, true).contains(&hidden));
    assert!(secondary_shortcuts(shortcuts, true).contains(&hidden));
    shortcuts.benchmark_hide_feature(hidden);
    assert!(!secondary_shortcuts(shortcuts, true).contains(&hidden));

    let count = quick_access::Shortcut::DEFAULT_QUICK.len();
    let panel = Panel {
        brightness: true, sessions: 12, media: true, master: true, mixer_visible: true,
        inline_windows: true, windows_count: 12, shortcut_offset: SHORTCUT_ROW_STEP,
    };
    let base = panel.height();
    assert!(more_tools_height(base, count, true) < HT as f32);
    for index in 0..count {
        let item = more_tool_row(base, index);
        assert!(item.left >= LEFT && item.right <= RIGHT);
    }
    assert!(more_tools_button(base).bottom < more_tool_row(base, 0).top);
    assert_eq!(more_tools_height(base, 0, true), base);
    let tile = shortcut_setting_row(0, 0.0);
    assert_eq!(placement_function_toggle(tile).right, tile.right);
}

#[test]
fn settings_controls_have_consistent_spacing() {
    let group = music_settings_bounds();
    let system_group = system_settings_bounds();
    let placement_group = placement_settings_bounds();
    let (lyrics, mode) = music_setting_rows();
    assert_eq!(lyrics.right, mode.left);
    assert_eq!(lyrics.top, mode.top);
    assert!(account_button().bottom < lyrics.top);
    assert!(mode.bottom < group.bottom);
    assert_eq!(system_group.top - group.bottom, SETTINGS_GROUP_GAP);
    assert_eq!(placement_group.top - system_group.bottom, SETTINGS_GROUP_GAP);
    for row in 0..PLACEMENT_PAGE_SIZE - 1 {
        let first = shortcut_setting_row(row, 0.0);
        let next = shortcut_setting_row(row + 1, 0.0);
        assert_eq!(next.top - first.bottom, PLACEMENT_ROW_GAP);
        let choices: Vec<_> = placement_choices(first, quick_access::Shortcut::Mixer).collect();
        assert!(choices.windows(2).all(|pair| pair[0].1.right < pair[1].1.left));
        let toggle = placement_function_toggle(first);
        assert!(choices.first().unwrap().1.left >= first.left + 100.0);
        assert!(choices.last().unwrap().1.right < toggle.left);
        assert_eq!(toggle.left - placement_selector(first).right, CONTROL_GAP);
    }
    let [(_, light, _), (_, gpu, _)] = renderer_buttons();
    let restart = renderer_restart_button();
    let notification = notifications_setting_row();
    assert!(notification.bottom < light.top);
    assert!(restart.left >= SETTINGS_LABEL_LEFT + 56.0);
    assert_eq!(light.left - restart.right, RENDERER_BUTTON_GAP);
    assert_eq!(gpu.left - light.right, RENDERER_BUTTON_GAP);
    assert_eq!(autostart_row().top, notification.top);
    assert_eq!(autostart_row().left, notification.right);
    let [(_, auto, _), (_, russian, _), (_, english, _)] = ocr_language_buttons();
    assert!(restart.bottom < auto.top);
    assert!(auto.left >= SETTINGS_LABEL_LEFT + 72.0);
    assert_eq!(russian.left - auto.right, 8.0);
    assert_eq!(english.left - russian.right, 8.0);
    for right in [account_button().right, settings_icon_button(mode).right,
        settings_icon_button(autostart_row()).right, gpu.right, english.right,
        settings_icon_button(placement_button()).right] {
        assert_eq!(right, SETTINGS_RIGHT);
    }
    assert_eq!(settings_height(false, 0.0), placement_button().bottom + SETTINGS_GROUP_PAD + SWIPE_HINT_HEIGHT + PANEL_BOTTOM_PAD);
    let (previous, next, reset) = placement_header();
    assert!(previous.right < next.left && next.right < reset.left);
    assert!(reset.bottom < shortcut_preview_rect(settings_button()).top);
    assert_eq!(settings_height(true, 0.0),
        shortcut_setting_row(PLACEMENT_PAGE_SIZE - 1, 0.0).bottom + PANEL_BOTTOM_PAD);
    assert!(settings_height(true, 0.0) < settings_height(false, 0.0));
    for count in 0..=quick_access::Shortcut::ALL.len() {
        for clock_width in [56.0, 155.0, 220.0] {
            let (buttons, _, offset) = shortcut_positions(count, clock_width);
            let grid = shortcut_setting_row(0, offset);
            let settings = settings_button();
            for rect in buttons.into_iter().chain([settings]).map(shortcut_preview_rect) {
                assert!(rect.left >= LEFT && rect.right <= RIGHT);
                assert!(rect.bottom + CONTROL_GAP <= grid.top);
            }
            assert!(settings_height(true, offset) < HT as f32);
        }
    }
}

#[test]
fn quick_access_controls_fit_all_combinations() {
    for clock_width in [48.0, 100.0, 160.0, 220.0] {
        for count in 0..=quick_access::Shortcut::ALL.len() {
            let (rects, header, offset) = shortcut_positions(count, clock_width);
            assert_eq!(rects.len(), count);
            let clock_left = W as f32 / 2.0 - clock_width / 2.0;
            let clock_right = W as f32 / 2.0 + clock_width / 2.0;
            for (i, rect) in rects.iter().enumerate() {
                for previous in &rects[..i] {
                    if rect.top == previous.top {
                        let gap = if rect.left >= previous.right {
                            rect.left - previous.right
                        } else if previous.left >= rect.right {
                            previous.left - rect.right
                        } else {
                            -1.0
                        };
                        let minimum = 8.0;
                        assert!(gap >= minimum, "shortcut gap must be at least {minimum}px");
                    }
                }
                if i < header {
                    assert!(rect.left >= 52.0 && rect.right <= 388.0);
                    assert!(rect.right <= clock_left - 8.0 || rect.left >= clock_right + 8.0);
                } else {
                    assert!(rect.top >= HEADER_HEIGHT && rect.bottom < PANEL_TOP + offset);
                    assert!(rect.right <= 204.0 || rect.left >= 276.0);
                }
                for previous in &rects[..i] {
                    assert!(
                        rect.right <= previous.left
                            || rect.left >= previous.right
                            || rect.top >= previous.bottom
                            || rect.bottom <= previous.top
                    );
                }
            }
        }
    }
    let face = skia_safe::FontMgr::default().match_family_style("Segoe UI", FontStyle::normal()).unwrap();
    let clock_font = Font::from_typeface(face, 18.0);
    for hour in 0..24 {
        for minute in 0..60 {
            let width = clock_font.measure_str(format!("{hour:02}:{minute:02}"), None).0;
            assert_eq!(shortcut_positions(8, width).1, 7, "clock width: {width}");
        }
    }
    for count in 0..=8 {
        let (rects, header, _) = shortcut_positions(count, 56.0);
        let left = rects[..header].iter().filter(|r| r.right <= W as f32 / 2.0).count();
        let right = rects[..header].iter().filter(|r| r.left >= W as f32 / 2.0).count();
        assert!(left.abs_diff(right) <= 1, "unbalanced at {count} buttons: {left}/{right}");
    }
    let (header_rects, header, offset) = shortcut_positions(9, 56.0);
    assert_eq!(header, 7);
    assert_eq!(header_rects[..header].iter().filter(|r| r.right <= W as f32 / 2.0).count(), 4);
    assert_eq!(header_rects[..header].iter().filter(|r| r.left >= W as f32 / 2.0).count(), 3);
    assert_eq!(offset, SHORTCUT_ROW_STEP);
    assert!(header_rects[7].top > header_rects[0].bottom);
    assert_eq!(header_rects[7].left, header_rects[0].left);
    assert_eq!(header_rects[8].right, settings_button().right);
    let settings = settings_button();
    assert_eq!(settings.top, header_rects[0].top);
    for rect in &header_rects {
        assert!(settings.right <= rect.left || settings.left >= rect.right
            || settings.bottom <= rect.top || settings.top >= rect.bottom);
    }
    let (outer, _, _) = shortcut_positions(2, 56.0);
    assert_eq!(outer[0].left, 52.0);
    assert_eq!(outer[1].left, 356.0);
    let (rects, _, _) = shortcut_positions(9, 100.0);
    let layout: Vec<_> = quick_access::Shortcut::ALL.into_iter().zip(rects).collect();
    let message_width = header_message_width(&layout);
    let center = W as f32 / 2.0;
    for (_, rect) in layout.iter().filter(|(_, rect)| rect.top < HEADER_HEIGHT) {
        assert!(
            rect.right <= center - message_width / 2.0
                || rect.left >= center + message_width / 2.0
        );
    }
    for count in 0..=quick_access::Shortcut::ALL.len() {
        let (rects, header, _) = shortcut_positions(count, 56.0);
        let settings = settings_button();
        let (beside_clock, below_clock) = rects.split_at(header);
        assert_eq!(header, count.min(7));
        assert!(beside_clock.iter().all(|rect| rect.top == settings.top));
        for row in below_clock.chunk_by(|a, b| a.top == b.top) {
            assert_eq!(row[0].left, 52.0);
            assert!(row.len() <= 8 && row[0].top >= settings.bottom + SECTION_GAP);
            for pair in row.chunks_exact(2) {
                assert_eq!(pair[0].left + pair[1].right, W as f32);
            }
            for group in [row.iter().step_by(2), row[1..].iter().step_by(2)] {
                for (before, after) in group.clone().zip(group.skip(1)) {
                    assert_eq!((after.left - before.left).abs(), LIST_STEP);
                }
            }
        }
    }
    let (with_overflow, header, offset) = shortcut_positions(8, 56.0);
    let (without_overflow, _, _) = shortcut_positions(7, 56.0);
    assert_eq!(header, 7);
    assert_eq!(offset, SHORTCUT_ROW_STEP);
    assert_eq!(with_overflow[header].top, settings_button().top + SHORTCUT_ROW_STEP);
    assert_eq!(&with_overflow[..header], without_overflow.as_slice());
    let mask = quick_access::Shortcut::ScreenMirror.mask();
    let order: Vec<_> = [quick_access::Shortcut::ScreenMirror].into_iter()
        .chain(quick_access::Shortcut::ALL.into_iter().filter(|shortcut| *shortcut != quick_access::Shortcut::ScreenMirror))
        .collect();
    let ordered = ordered_shortcuts(
        &order, quick_access::Shortcuts::benchmark(mask), true,
    );
    assert_eq!(ordered[0], quick_access::Shortcut::ScreenMirror);
    assert_eq!(ordered.iter().filter(|&&shortcut| shortcut == ordered[0]).count(), 1);
    for n in [0, 1, 4, 5, 20] {
        assert!(quick_height(quick_access::Shortcut::Mixer, n) < HT as f32);
    }
}

#[test]
fn player_and_settings_buttons_do_not_overlap() {
    let save = button_rect(260.0, PANEL_TOP + 12.0);
    let previous = button_rect(300.0, PANEL_TOP + 12.0);
    assert!(save.right <= previous.left);
    assert!(settings_button().top >= 0.0 && settings_button().bottom < 46.0);
    assert!(music_setting_rows().0.top - account_button().bottom >= 6.0);
}

#[test]
fn mixer_buttons_fit_and_stay_clear_of_sliders() {
    for brightness in [false, true] {
        for sessions in [0, 1, PAGE_SIZE, PAGE_SIZE + 1] {
            let panel = Panel {
                brightness,
                sessions,
                media: true,
                master: true,
                mixer_visible: true,
                inline_windows: false,
                windows_count: 0,
                shortcut_offset: 0.0,
            };
            for index in 0..sessions.min(PAGE_SIZE) {
                let top = panel.row(index);
                let button = mute_button(top);
                assert!(button.top >= top && button.bottom <= top + ROW);
                assert!(button.left > TRACK_END + 5.0);
                assert!(!row_hover(
                    (f64::from(button.left + 1.0), f64::from(button.top + 1.0)),
                    top
                ));
            }
            if panel.pages() > 1 {
                let (previous, next) = page_buttons(panel.footer());
                assert!(previous.top > panel.footer() && previous.right < next.left);
                assert_eq!(previous.left + next.right, W as f32);
                assert!(next.bottom + 8.0 <= panel.height());
            }
            assert!(panel.height() < HT as f32);
        }
    }
}
