use super::{
    button_rect, contains, keycap, media, rounded, App, ButtonAnimations, HoverRegions, Icon,
    BUTTON_SIZE, LEFT, PANEL_TOP, RIGHT,
};
use skia_safe::{Canvas, Color, Rect};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct PlayerLayout {
    button_top: f32,
    seek_area: Rect,
    progress: Rect,
}

impl PlayerLayout {
    pub fn main(base: f32) -> Self {
        Self::new(base + 12.0, base + 49.0, base + 59.0)
    }

    pub fn shortcut() -> Self {
        Self::new(PANEL_TOP + 28.0, PANEL_TOP + 68.0, PANEL_TOP + 78.0)
    }

    fn new(button_top: f32, seek_top: f32, progress_top: f32) -> Self {
        Self {
            button_top,
            seek_area: Rect::from_xywh(LEFT, seek_top, RIGHT - LEFT, 26.0),
            progress: Rect::from_xywh(LEFT, progress_top, RIGHT - LEFT, 4.0),
        }
    }

    pub fn save(self) -> Rect {
        button_rect(260.0, self.button_top)
    }

    fn transport(self, playing: bool) -> [(Rect, Icon, media::Action); 3] {
        let play = if playing { Icon::Pause } else { Icon::Play };
        [
            (
                button_rect(300.0, self.button_top),
                Icon::SkipPrevious,
                media::Action::Previous,
            ),
            (
                button_rect(340.0, self.button_top),
                play,
                media::Action::Toggle,
            ),
            (
                button_rect(380.0, self.button_top),
                Icon::SkipNext,
                media::Action::Next,
            ),
        ]
    }

    fn seek_position(self, track: &media::Track, cursor_x: f64) -> Option<i64> {
        if !track.seekable || track.end <= track.start {
            return None;
        }
        let fraction =
            ((cursor_x as f32 - self.seek_area.left) / self.seek_area.width()).clamp(0.0, 1.0);
        Some(track.start + ((track.end - track.start) as f64 * f64::from(fraction)) as i64)
    }

    pub fn draw_transport(
        self,
        canvas: &Canvas,
        playing: bool,
        alpha: u8,
        hover: &mut HoverRegions,
        buttons: &mut ButtonAnimations,
    ) {
        for (rect, icon, _) in self.transport(playing) {
            keycap(canvas, rect, icon, alpha, hover.hit(rect), buttons);
        }
    }

    pub fn draw_progress(
        self,
        canvas: &Canvas,
        track: &media::Track,
        alpha: u8,
        observed: Instant,
        now: Instant,
    ) {
        if track.end <= track.start {
            return;
        }
        let fraction = ((track.position_at(observed, now) - track.start) as f32
            / (track.end - track.start) as f32)
            .clamp(0.0, 1.0);
        rounded(
            canvas,
            self.progress,
            2.0,
            Color::from_argb(alpha, 39, 43, 52),
        );
        if fraction > 0.0 {
            let fill = Rect::from_xywh(
                self.progress.left,
                self.progress.top,
                self.progress.width() * fraction,
                self.progress.height(),
            );
            rounded(canvas, fill, 2.0, Color::from_argb(alpha, 190, 190, 190));
        }
    }
}

impl App {
    pub(super) fn handle_player_press(&mut self, layout: PlayerLayout) -> bool {
        use super::{matching_spotify_track, quick_access, spotify};

        if !self.shortcuts.hidden(quick_access::Shortcut::Spotify)
            && contains(layout.save(), self.cursor)
            && matching_spotify_track(self.playback.track.as_ref(), &self.playback.spotify_state)
        {
            if let spotify::State::Ready {
                uri: Some(uri),
                saved: Some(saved),
                ..
            } = &self.playback.spotify_state
            {
                let _ = self.playback.spotify_tx.send(spotify::Action::ToggleSaved {
                    uri: uri.clone(),
                    saved: *saved,
                });
            }
            return true;
        }

        if contains(layout.seek_area, self.cursor) {
            if let Some(position) = self
                .playback
                .track
                .as_ref()
                .and_then(|track| layout.seek_position(track, self.cursor.0))
            {
                self.playback.send_action(media::Action::Seek(position));
            }
            return true;
        }

        if let Some((_, _, action)) = layout
            .transport(false)
            .into_iter()
            .find(|(rect, _, _)| contains(*rect, self.cursor))
        {
            self.playback.send_action(action);
            return true;
        }
        (layout.button_top..layout.button_top + BUTTON_SIZE).contains(&(self.cursor.1 as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::Contains;

    #[test]
    fn player_controls_keep_seek_and_transport_in_their_drawn_rows() {
        for layout in [
            PlayerLayout::main(PANEL_TOP + 32.0),
            PlayerLayout::shortcut(),
        ] {
            let transport = layout.transport(true);
            assert!(transport
                .iter()
                .all(|(rect, _, _)| rect.bottom <= layout.seek_area.top));
            assert!(layout.seek_area.contains(layout.progress));
            assert!(transport
                .windows(2)
                .all(|pair| pair[0].0.right < pair[1].0.left));
            assert!(layout.save().right < transport[0].0.left);
        }
    }
}
