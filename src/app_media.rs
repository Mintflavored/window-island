use super::*;

pub(super) struct Playback {
    media_rx: std::sync::mpsc::Receiver<media::Observation>,
    media_tx: std::sync::Arc<std::sync::mpsc::Sender<media::Action>>,
    pub(super) track: Option<media::Track>,
    pub(super) track_observed_at: Instant,
    spotify_rx: std::sync::mpsc::Receiver<spotify::State>,
    spotify_queue_rx: std::sync::mpsc::Receiver<Option<spotify::Upcoming>>,
    spotify_upcoming: Option<spotify::Upcoming>,
    pub(super) spotify_tx: std::sync::mpsc::Sender<spotify::Action>,
    pub(super) spotify_state: spotify::State,
    pub(super) spotify_link_copied: bool,
    pub(super) cover: Option<skia_safe::Image>,
    pub(super) previous_cover: Option<skia_safe::Image>,
    pub(super) blurred_cover: Option<skia_safe::Image>,
    pub(super) previous_blurred_cover: Option<skia_safe::Image>,
    pub(super) cover_palette: Palette,
    pub(super) previous_palette: Palette,
    pub(super) cover_slide: Option<cover_strip::Slide>,
    pending_cover: Option<cover_strip::Artwork>,
    pub(super) cover_wait_until: Option<Instant>,
    cover_history: cover_strip::History,
}

struct PlaybackChanges {
    lyric_discontinuity: bool,
    track_changed: bool,
    hold_lyrics: bool,
}

impl Default for Playback {
    fn default() -> Self {
        let (_, media_rx) = std::sync::mpsc::channel();
        let (media_tx, _) = std::sync::mpsc::channel();
        let (_, spotify_rx) = std::sync::mpsc::channel();
        let (_, spotify_queue_rx) = std::sync::mpsc::channel();
        let (spotify_tx, _) = std::sync::mpsc::channel();
        Self {
            media_rx,
            media_tx: std::sync::Arc::new(media_tx),
            track: None,
            track_observed_at: Instant::now(),
            spotify_rx,
            spotify_queue_rx,
            spotify_upcoming: None,
            spotify_tx,
            spotify_state: spotify::State::Disconnected,
            spotify_link_copied: false,
            cover: None,
            previous_cover: None,
            blurred_cover: None,
            previous_blurred_cover: None,
            cover_palette: Palette::NEUTRAL,
            previous_palette: Palette::NEUTRAL,
            cover_slide: None,
            pending_cover: None,
            cover_wait_until: None,
            cover_history: Default::default(),
        }
    }
}

impl Playback {
    #[cfg(test)]
    pub(super) fn set_test_receiver(
        &mut self,
        receiver: std::sync::mpsc::Receiver<media::Observation>,
    ) {
        self.media_rx = receiver;
    }

    pub(super) fn start(&mut self, proxy: winit::event_loop::EventLoopProxy<()>) {
        (self.media_rx, self.media_tx) = media::start(Some(proxy.clone()));
        (self.spotify_rx, self.spotify_tx, self.spotify_queue_rx) = spotify::start(proxy);
    }

    fn set_cover(
        &mut self,
        cover: Option<&std::sync::Arc<media::Cover>>,
        changed_track: bool,
        now: Instant,
        reduce: bool,
    ) {
        self.cover_wait_until = None;
        if let Some(cover) = cover {
            self.cover_history.remember(cover);
        }
        // A refinement can arrive before the first image for this track reaches the canvas.
        let scroll = changed_track
            || self
                .pending_cover
                .as_ref()
                .is_some_and(|update| update.scroll);
        let update = self.cover_history.update(cover.cloned(), scroll);
        if !reduce
            && self
                .cover_slide
                .as_ref()
                .is_some_and(|slide| slide.progress(now) < 1.0)
        {
            self.pending_cover = Some(update);
        } else {
            self.pending_cover = None;
            self.apply_cover(update, now, reduce);
        }
    }

    fn apply_cover(&mut self, update: cover_strip::Artwork, now: Instant, reduce: bool) {
        let cover = update.artwork.as_ref();
        self.previous_palette = self.cover_palette;
        self.previous_cover = self.cover.clone();
        self.previous_blurred_cover = self.blurred_cover.clone();
        self.cover = cover.map(|cover| cover.image.clone());
        self.blurred_cover = cover
            .and_then(|cover| cover.blurred.clone())
            .or_else(|| self.cover.clone());
        self.cover_palette = cover.map_or(Palette::NEUTRAL, |cover| cover.palette);
        if !reduce && (self.previous_cover.is_some() || self.cover.is_some()) {
            self.cover_slide =
                Some(update.slide(self.previous_cover.as_ref(), self.cover.as_ref(), now));
        } else {
            self.cover_slide = None;
            self.previous_cover = None;
            self.previous_blurred_cover = None;
            self.previous_palette = self.cover_palette;
        }
    }

    pub(super) fn send_action(&mut self, action: media::Action) {
        let direction = match action {
            media::Action::Previous => Some(cover_strip::Direction::Previous),
            media::Action::Next => Some(cover_strip::Direction::Next),
            _ => None,
        };
        if self.media_tx.send(action).is_ok() {
            if let Some(direction) = direction.filter(|_| self.track.is_some()) {
                self.cover_history.request(direction, Instant::now());
            }
        }
    }

    fn poll(&mut self, now: Instant, reduce: bool) -> PlaybackChanges {
        while let Ok(state) = self.spotify_rx.try_recv() {
            if !matches!(&state, spotify::State::Connecting { .. }) {
                self.spotify_link_copied = false;
            }
            if matches!(
                state,
                spotify::State::Disconnected | spotify::State::Error(_)
            ) {
                self.spotify_upcoming = None;
            }
            self.spotify_state = state;
        }
        let queue_update = self.spotify_queue_rx.try_iter().last();
        let queue_changed = queue_update.is_some();
        if let Some(queue) = queue_update.filter(|_| {
            !matches!(
                self.spotify_state,
                spotify::State::Disconnected | spotify::State::Error(_)
            )
        }) {
            self.spotify_upcoming = queue;
        }
        let was_playing = self.track.as_ref().is_some_and(|track| track.playing);
        let mut lyric_discontinuity = false;
        let mut track_changed = false;
        let mut hold_lyrics = false;
        while let Ok(media::Observation { track, sampled_at }) = self.media_rx.try_recv() {
            let old_data = self.track.as_ref().and_then(|t| t.cover.as_ref());
            let new_data = track.as_ref().and_then(|t| t.cover.as_ref());
            let changed_track = match (self.track.as_ref(), track.as_ref()) {
                (Some(old), Some(new)) => !old.same_media(new),
                (None, None) => false,
                _ => true,
            };
            if changed_track {
                self.pending_cover = None;
                let natural_advance =
                    self.track
                        .as_ref()
                        .zip(track.as_ref())
                        .is_some_and(|(old, new)| {
                            old.source == new.source
                                && old.playing
                                && old.end > old.start
                                && old
                                    .end
                                    .saturating_sub(old.position_at(self.track_observed_at, now))
                                    <= 10_000_000
                        });
                let queued = self
                    .track
                    .as_ref()
                    .zip(track.as_ref())
                    .and_then(|(old, new)| self.spotify_upcoming.as_ref()?.transition(old, new));
                let direction = queued.or(natural_advance.then_some(cover_strip::Direction::Next));
                self.cover_history.select(track.as_ref(), direction, now);
                let cached = self
                    .cover_history
                    .current_cover()
                    .or_else(|| self.spotify_upcoming.as_ref()?.cover_for(track.as_ref()?));
                let new_data = new_data.or(cached.as_ref());
                hold_lyrics = track.is_some() && self.track.is_some();
                if track.is_some() && new_data.is_none() && self.cover.is_some() {
                    self.cover_wait_until = Some(now + COVER_LOAD_GRACE);
                } else {
                    self.set_cover(new_data, true, now, reduce);
                }
            } else if old_data != new_data {
                self.set_cover(new_data, self.cover_wait_until.is_some(), now, reduce);
            }
            lyric_discontinuity |= changed_track
                || self
                    .track
                    .as_ref()
                    .zip(track.as_ref())
                    .is_some_and(|(old, new)| {
                        old.position_jumped(self.track_observed_at, new, sampled_at)
                    });
            track_changed |= changed_track;
            self.track = track;
            self.track_observed_at = sampled_at;
        }
        let playing = self.track.as_ref().is_some_and(|track| track.playing);
        if track_changed || was_playing != playing {
            let identity = self
                .track
                .as_ref()
                .filter(|track| is_spotify_source(&track.source))
                .map(|track| (track.title.clone(), track.artist.clone()));
            let _ = self.spotify_tx.send(spotify::Action::PlaybackObserved {
                track: identity,
                playing,
            });
        }
        if let Some(until) = self.cover_wait_until {
            let prefetched = queue_changed
                .then(|| {
                    self.spotify_upcoming
                        .as_ref()?
                        .cover_for(self.track.as_ref()?)
                })
                .flatten();
            if let Some(cover) = prefetched.as_ref() {
                self.set_cover(Some(cover), true, now, reduce);
            } else if now >= until {
                self.set_cover(None, false, now, reduce);
            }
        }
        PlaybackChanges {
            lyric_discontinuity,
            track_changed,
            hold_lyrics,
        }
    }

    pub(super) fn advance_cover(&mut self, now: Instant, reduce: bool) -> f32 {
        if self
            .cover_slide
            .as_ref()
            .is_some_and(|slide| reduce || slide.progress(now) >= 1.0)
        {
            self.cover_slide = None;
            self.previous_cover = None;
            self.previous_blurred_cover = None;
            if let Some(update) = self.pending_cover.take() {
                self.apply_cover(update, now, reduce);
            }
        }
        self.cover_slide
            .as_ref()
            .map_or(1.0, |slide| slide.progress(now))
    }
}

impl App {
    pub(super) fn poll_media(&mut self, now: Instant) -> bool {
        let PlaybackChanges {
            lyric_discontinuity,
            track_changed,
            hold_lyrics,
        } = self.playback.poll(now, self.reduce);
        if track_changed {
            self.lyrics_track_hold_until =
                (hold_lyrics && self.lyrics_visibility.value > 0.8 && !self.reduce)
                    .then_some(now + COVER_LOAD_GRACE + cover_strip::DURATION);
        }
        if lyric_discontinuity {
            self.lyrics_transition = Default::default();
            self.lyric_masks = Default::default();
            self.lyric_subtitles = Default::default();
            self.lyric_motion = Default::default();
        }
        lyric_discontinuity
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn tracks_received_in_one_frame_remain_available_when_returning() {
        let mut playback = Playback::default();
        let (tx, rx) = std::sync::mpsc::channel();
        playback.media_rx = rx;
        let now = Instant::now();
        let mut surface = skia_safe::surfaces::raster_n32_premul((32, 32)).unwrap();
        surface.canvas().clear(Color::RED);
        let png = surface
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .unwrap();
        let red = media::Cover::decode(png.as_bytes(), None).unwrap();
        let track = |title: &str, cover: Option<Arc<media::Cover>>| media::Observation {
            track: Some(media::Track {
                source: "fixture".into(),
                title: title.into(),
                artist: "artist".into(),
                album: "album".into(),
                playing: true,
                cover,
                position: 0,
                start: 0,
                end: 100_000_000,
                seekable: true,
            }),
            sampled_at: now,
        };
        tx.send(track("A", None)).unwrap();
        tx.send(track("B", Some(red.clone()))).unwrap();
        tx.send(track("C", None)).unwrap();
        assert!(playback.poll(now, true).track_changed);
        assert_eq!(playback.track.as_ref().unwrap().title, "C");

        tx.send(track("B", None)).unwrap();
        assert!(playback.poll(now, true).track_changed);
        assert_eq!(
            playback.cover.as_ref().unwrap().unique_id(),
            red.image.unique_id()
        );
    }
}
