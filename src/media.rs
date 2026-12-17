use std::future::{Future, IntoFuture};
use std::task::{Context, Wake, Waker};

use sha2::{Digest, Sha256};
use windows::core::Interface;

const RETRY_DELAY: Duration = Duration::from_secs(5);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;

const ARTWORK_MAX_SIDE: i32 = 768;
const ARTWORK_PREVIEW_SIDE: i32 = 160;
type MediaProperties = windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties;

#[derive(Clone, Copy)]
struct ArtworkRefresh {
    generation: u64,
    due: Instant,
    pending: bool,
    checks: u8,
}

impl ArtworkRefresh {
    fn new(now: Instant) -> Self {
        Self { generation: 0, due: now, pending: false, checks: 0 }
    }

    fn reset(&mut self, now: Instant) {
        self.generation = self.generation.wrapping_add(1);
        self.due = now;
        self.pending = false;
        self.checks = 0;
    }

    fn complete(&mut self, generation: u64, now: Instant, has_cover: bool) -> bool {
        if generation != self.generation { return false; }
        self.pending = false;
        self.checks = self.checks.saturating_add(1);
        self.due = now + match (self.checks, has_cover) {
            (1, _) => Duration::from_millis(650),
            (2, _) => Duration::from_millis(1800),
            (_, false) => Duration::from_secs(8),
            (_, true) => Duration::from_secs(30),
        };
        true
    }
}

fn artwork_worker(wake: Weak<Sender<Action>>) ->
    (Sender<(u64, MediaProperties, Option<Arc<Cover>>)>, Receiver<(u64, Option<Arc<Cover>>)>)
{
    let (send, jobs) = mpsc::channel::<(u64, MediaProperties, Option<Arc<Cover>>)>();
    let (results, receive) = mpsc::channel();
    let _ = thread::Builder::new().name("island-artwork".into()).spawn(move || {
        let Ok(_com) = wmi::COMLibrary::without_security() else { return };
        while let Ok(mut job) = jobs.recv() {
            while let Ok(newer) = jobs.try_recv() { job = newer; }
            let (generation, properties, previous) = job;
            let image = load_cover(&properties, previous.as_ref());
            if results.send((generation, image)).is_err() { break; }
            if let Some(wake) = wake.upgrade() {
                let _ = wake.send(Action::Refresh);
            }
        }
    });
    (send, receive)
}


#[derive(Debug)]
pub struct Cover {
    digest: [u8; 32],
    pub(super) image: skia_safe::Image,
    pub(super) blurred: Option<skia_safe::Image>,
    pub(super) palette: super::cover_gradient::Palette,
}

impl PartialEq for Cover {
    fn eq(&self, other: &Self) -> bool {
        self.digest == other.digest
    }
}

impl Cover {
    pub(super) fn preview(cover: &Arc<Self>) -> Arc<Self> {
        if cover.image.width().max(cover.image.height()) <= ARTWORK_PREVIEW_SIDE {
            return cover.clone();
        }
        let Some(image) = fit_cover(cover.image.clone(), ARTWORK_PREVIEW_SIDE) else {
            return cover.clone();
        };
        Arc::new(Self {
            digest: cover.digest,
            image: super::image_with_mipmaps(image),
            blurred: cover.blurred.clone(),
            palette: cover.palette,
        })
    }

    pub(super) fn decode_preview(bytes: &[u8]) -> Option<Arc<Self>> {
        Self::decode_at_size(bytes, None, ARTWORK_PREVIEW_SIDE)
    }

    pub(super) fn decode(bytes: &[u8], previous: Option<&Arc<Self>>) -> Option<Arc<Self>> {
        Self::decode_at_size(bytes, previous, ARTWORK_MAX_SIDE)
    }

    fn decode_at_size(bytes: &[u8], previous: Option<&Arc<Self>>, max_side: i32) -> Option<Arc<Self>> {
        let digest = Sha256::digest(bytes).into();
        if let Some(previous) = previous.filter(|cover| cover.digest == digest) {
            return Some(previous.clone());
        }
        let data = skia_safe::Data::new_copy(bytes);
        let mut codec = skia_safe::Codec::from_data(data)?;
        let size = codec.dimensions();
        if size.width <= 0 || size.height <= 0 || size.width > 4096 || size.height > 4096
            || i64::from(size.width) * i64::from(size.height) > 8_388_608
        {
            return None;
        }
        let ratio = (max_side as f32 / size.width.max(size.height) as f32).min(1.0);
        let native_size = codec.get_scaled_dimensions(ratio);
        let info = codec.info().with_dimensions(native_size);
        let decoded = codec.get_image(Some(info), None).or_else(|_| codec.get_image(None, None)).ok()?;
        let image = super::image_with_mipmaps(fit_cover(decoded, max_side)?);
        let blurred = super::blurred_cover(&image);
        let palette = super::cover_gradient::Palette::from_cover(Some(&image));
        Some(Arc::new(Self { digest, image, blurred, palette }))
    }
}

fn fit_cover(image: skia_safe::Image, max_side: i32) -> Option<skia_safe::Image> {
    let size = image.width().max(image.height());
    if size <= max_side {
        return Some(image);
    }
    let scale = max_side as f32 / size as f32;
    let width = (image.width() as f32 * scale).round().max(1.0) as i32;
    let height = (image.height() as f32 * scale).round().max(1.0) as i32;
    let mut surface = skia_safe::surfaces::raster_n32_premul((width, height))?;
    surface.canvas().draw_image_rect_with_sampling_options(
        &image, None, skia_safe::Rect::from_wh(width as f32, height as f32),
        skia_safe::CubicResampler::mitchell(), &skia_safe::Paint::default(),
    );
    Some(surface.image_snapshot())
}

struct WakeWorker(thread::Thread);

impl Wake for WakeWorker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

fn wait_until<T>(future: impl Future<Output = T>, timeout: Duration) -> Option<T> {
    let deadline = Instant::now() + timeout;
    let waker = Waker::from(Arc::new(WakeWorker(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(result) = future.as_mut().poll(&mut context) {
            return Some(result);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        thread::park_timeout(left);
    }
}

fn complete<T>(
    operation: impl IntoFuture<Output = windows::core::Result<T>> + Interface + Clone,
) -> windows::core::Result<T> {
    if let Some(result) = wait_until(operation.clone().into_future(), MEDIA_TIMEOUT) {
        return result;
    }
    if let Ok(info) = operation.cast::<windows_future::IAsyncInfo>() {
        let _ = info.Cancel();
    }
    Err(windows::core::HRESULT::from_win32(1460).into())
}
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Weak,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub cover: Option<Arc<Cover>>,
    pub position: i64,
    pub start: i64,
    pub end: i64,
    pub seekable: bool,
}
pub(crate) const POSITION_HORIZON: Duration = Duration::from_millis(750);

impl Track {
    pub fn position_at(&self, sampled_at: Instant, now: Instant) -> i64 {
        let elapsed = if self.playing {
            now.saturating_duration_since(sampled_at).min(POSITION_HORIZON).as_micros() as i64 * 10
        } else {
            0
        };
        let end = if self.end > self.start { self.end } else { i64::MAX };
        self.position.saturating_add(elapsed).clamp(self.start, end)
    }

    pub fn position_jumped(&self, sampled_at: Instant, next: &Self, next_sampled_at: Instant) -> bool {
        self.position_at(sampled_at, next_sampled_at).abs_diff(next.position) > 4_000_000
    }

    pub fn same_media(&self, other: &Self) -> bool {
        self.source == other.source && self.title == other.title
            && self.artist == other.artist && self.album == other.album
    }
}

pub struct Observation {
    pub track: Option<Track>,
    pub sampled_at: Instant,
}

#[derive(Clone, Copy)]
pub enum Action {
    Previous,
    Toggle,
    Next,
    Seek(i64),
    Refresh,
}

fn wake_on_change<
    T: windows::core::RuntimeType + 'static,
    U: windows::core::RuntimeType + 'static,
>(
    sender: Weak<Sender<Action>>,
    pending: Arc<AtomicBool>,
    artwork_changed: Option<Arc<AtomicBool>>,
) -> TypedEventHandler<T, U> {
    TypedEventHandler::new(move |_, _| {
        if let Some(changed) = &artwork_changed {
            changed.store(true, Ordering::Release);
        }
        if let Some(sender) = sender.upgrade() {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = sender.send(Action::Refresh);
            }
        }
        Ok(())
    })
}

struct SessionEvents {
    session: Session,
    playback: Option<i64>,
    properties: Option<i64>,
    timeline: Option<i64>,
}

impl Drop for SessionEvents {
    fn drop(&mut self) {
        if let Some(token) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
        if let Some(token) = self.properties {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
    }
}

pub fn start(
    proxy: Option<winit::event_loop::EventLoopProxy<()>>,
) -> (Receiver<Observation>, Arc<Sender<Action>>) {
    let (tx, rx) = mpsc::channel();
    let (command_tx, command_rx) = mpsc::channel();
    let command_tx = Arc::new(command_tx);
    let sender = Arc::downgrade(&command_tx);
    thread::spawn(move || {
        let _com = loop {
            if let Ok(com) = wmi::COMLibrary::without_security() { break com; }
            if sender.strong_count() == 0 { return; }
            thread::sleep(RETRY_DELAY);
        };
        let manager = loop {
            if let Ok(manager) = Manager::RequestAsync().and_then(complete) {
                break manager;
            }
            if tx.send(Observation { track: None, sampled_at: Instant::now() }).is_err() {
                return;
            }
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(());
            }
            let retry_at = Instant::now() + RETRY_DELAY;
            while Instant::now() < retry_at {
                if matches!(command_rx.recv_timeout(retry_at.saturating_duration_since(Instant::now())),
                    Err(RecvTimeoutError::Disconnected))
                {
                    return;
                }
            }
        };
        let pending = Arc::new(AtomicBool::new(false));
        let artwork_changed = Arc::new(AtomicBool::new(false));
        let manager_token = manager
            .CurrentSessionChanged(&wake_on_change(sender.clone(), pending.clone(), None))
            .ok();
        let mut watched: Option<SessionEvents> = None;
        let mut last: Option<Option<Track>> = None;
        let mut first = true;
        let (mut cover_jobs, mut cover_results) = artwork_worker(sender.clone());
        let mut restart_cover = None;
        let mut artwork = ArtworkRefresh::new(Instant::now());
        let mut previous_cover: Option<Arc<Cover>> = None;
        let mut different_album = false;
        let mut metadata_failures = 0u8;
        let mut metadata_due = Instant::now();
        let mut properties = None;
        let mut last_sampled_at = Instant::now();
        let publish = |track: &Option<Track>, sampled_at| {
            if tx.send(Observation { track: track.clone(), sampled_at }).is_err() {
                return false;
            }
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(());
            }
            true
        };
        loop {
            let delay = if first {
                Duration::ZERO
            } else if last
                .as_ref()
                .and_then(Option::as_ref)
                .is_some_and(|track| track.playing)
                || manager_token.is_none()
                || watched
                    .as_ref()
                    .is_some_and(|events| events.playback.is_none())
            {
                Duration::from_millis(250)
            } else {
                // Recover if a player misses a change notification.
                Duration::from_secs(2)
            };
            first = false;
            match command_rx.recv_timeout(delay) {
                Ok(Action::Refresh) => pending.store(false, Ordering::Release),
                Ok(action) => {
                    if let Ok(session) = manager.GetCurrentSession() {
                        let result = match action {
                            Action::Previous => session.TrySkipPreviousAsync(),
                            Action::Toggle => session.TryTogglePlayPauseAsync(),
                            Action::Next => session.TrySkipNextAsync(),
                            Action::Refresh => unreachable!(),
                            Action::Seek(position) => {
                                session.TryChangePlaybackPositionAsync(position)
                            }
                        };
                        if let Ok(operation) = result {
                            let _ = complete(operation);
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let session = manager.GetCurrentSession().ok();
            let session_changed = watched.as_ref().map(|events| &events.session) != session.as_ref();
            if session_changed {
                watched = session.as_ref().map(|session| SessionEvents {
                    session: session.clone(),
                    playback: session
                        .PlaybackInfoChanged(&wake_on_change(sender.clone(), pending.clone(), None))
                        .ok(),
                    timeline: session
                        .TimelinePropertiesChanged(&wake_on_change(sender.clone(), pending.clone(), None))
                        .ok(),
                    properties: session
                        .MediaPropertiesChanged(&wake_on_change(
                            sender.clone(), pending.clone(), Some(artwork_changed.clone()),
                        ))
                        .ok(),
                });
            }
            let artwork_event = artwork_changed.swap(false, Ordering::AcqRel);
            let now = Instant::now();
            if session_changed || artwork_event || now >= metadata_due {
                metadata_due = now + Duration::from_secs(1);
                match session.as_ref().map(|session| session.TryGetMediaPropertiesAsync().and_then(complete)).transpose() {
                    Ok(props) => {
                        metadata_failures = 0;
                        properties = props;
                    }
                    Err(_) if !session_changed && metadata_failures < 2 => {
                        metadata_failures += 1;
                        metadata_due = now + Duration::from_millis(250);
                    }
                    Err(_) => properties = None,
                }
            }
            let now = Instant::now();
            let props = properties.as_ref();
            let mut track = session.zip(props).and_then(|(session, props)| {
                let title = props.Title().ok()?.to_string();
                if title.trim().is_empty() {
                    return None;
                }
                let source = session.SourceAppUserModelId()
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                let artist = props.Artist().map(|v| v.to_string()).unwrap_or_default();
                let album = props.AlbumTitle().map(|v| v.to_string()).unwrap_or_default();
                let playback = session.GetPlaybackInfo().ok();
                let playing = playback.as_ref().and_then(|p| p.PlaybackStatus().ok())
                    == Some(Playback::Playing);
                let cached = last
                    .as_ref()
                    .and_then(|track| track.as_ref())
                    .filter(|old| !session_changed && old.source == source && old.title == title
                        && old.artist == artist && old.album == album);
                let cover = cached.and_then(|old| old.cover.clone());

                let timeline = session.GetTimelineProperties().ok();
                let start = timeline
                    .as_ref()
                    .and_then(|t| t.StartTime().ok())
                    .map(|v| v.Duration)
                    .unwrap_or_else(|| cached.map_or(0, |track| track.start));
                let end = timeline
                    .as_ref()
                    .and_then(|t| t.EndTime().ok())
                    .map(|v| v.Duration)
                    .filter(|&end| end > start)
                    .unwrap_or_else(|| cached.map_or(0, |track| track.end));
                let reported = timeline.as_ref().and_then(|t| t.Position().ok()).map(|v| v.Duration);
                let fallback = cached.map_or(start, |track| track.position_at(last_sampled_at, now));
                let reported_position = reported.unwrap_or(fallback);
                // Timeline position is measured at LastUpdatedTime, not necessarily now.
                let position = if playing && reported.is_some() {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|d| i64::try_from(d.as_nanos() / 100).ok())
                        .and_then(|ticks| ticks.checked_add(116_444_736_000_000_000));
                    let updated = timeline
                        .as_ref()
                        .and_then(|t| t.LastUpdatedTime().ok())
                        .map(|v| v.UniversalTime);
                    match (now, updated) {
                        (Some(now), Some(updated)) if updated > 0 && now >= updated => reported_position
                            .saturating_add(now - updated)
                            .min(if end > start { end } else { i64::MAX }),
                        _ => reported_position,
                    }
                } else {
                    reported_position
                };
                let seekable = end > start
                    && playback.as_ref().and_then(|info| info.Controls().ok())
                        .and_then(|controls| controls.IsPlaybackPositionEnabled().ok())
                        .unwrap_or(false);
                Some(Track {
                    source,
                    position,
                    start,
                    end,
                    seekable,
                    title,
                    artist,
                    album,
                    playing,
                    cover,
                })
            });
            let previous = last.as_ref().and_then(Option::as_ref);
            let changed = session_changed || match (previous, track.as_ref()) {
                (Some(old), Some(new)) => !old.same_media(new),
                (None, None) => false,
                _ => true,
            };
            if changed {
                if let Some(cover) = previous.and_then(|old| old.cover.clone()) {
                    previous_cover = Some(cover);
                }
                different_album = match (previous, track.as_ref()) {
                    (Some(old), Some(new)) => old.source != new.source || old.album != new.album,
                    _ => false,
                };
                artwork.reset(now);
            } else if artwork_event {
                artwork.checks = 0;
                artwork.due = artwork.due.min(now + Duration::from_millis(180));
            }
            if restart_cover.is_some_and(|due| now >= due) {
                (cover_jobs, cover_results) = artwork_worker(sender.clone());
                restart_cover = None;
                artwork.reset(now);
            }
            while restart_cover.is_none() {
                let (generation, cover) = match cover_results.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        restart_cover = Some(now + RETRY_DELAY);
                        break;
                    }
                };
                if !artwork.complete(generation, now, cover.is_some()) { continue; }
                if let (Some(current), Some(cover)) = (&mut track, cover) {
                    let is_previous = artwork.checks == 1 && different_album
                        && previous_cover.as_ref() == Some(&cover);
                    if !is_previous {
                        previous_cover = Some(cover.clone());
                        current.cover = Some(cover);
                    }
                }
            }
            if let (Some(current), Some(properties)) = (track.as_ref(), props) {
                if restart_cover.is_none() && !artwork.pending && now >= artwork.due {
                    let cached = current.cover.clone().or_else(|| previous_cover.clone());
                    artwork.pending = cover_jobs.send((artwork.generation, properties.clone(), cached)).is_ok();
                    if !artwork.pending { artwork.due = now + RETRY_DELAY; }
                }
            } else {
                previous_cover = None;
            }
            if last.as_ref() != Some(&track) {
                if !publish(&track, now) { break; }
                last = Some(track);
                last_sampled_at = now;
            }
        }
        drop(watched);
        if let Some(token) = manager_token {
            let _ = manager.RemoveCurrentSessionChanged(token);
        }
    });
    (rx, command_tx)
}

fn load_cover(
    props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties,
    previous: Option<&Arc<Cover>>,
) -> Option<Arc<Cover>> {
    use windows::Storage::Streams::DataReader;
    let thumbnail = props.Thumbnail().ok()?;
    let stream = complete(thumbnail.OpenReadAsync().ok()?).ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_COVER_BYTES {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = complete(reader.LoadAsync(size as u32).ok()?).ok()?;
    if loaded != size as u32 {
        return None;
    }
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Cover::decode(&bytes, previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sampled_media_clock_respects_pause_end_and_stale_samples() {
        let mut track = Track {
            source: String::new(), title: String::new(), artist: String::new(), album: String::new(),
            playing: true, cover: None, position: 15_000_000, start: 5_000_000, end: 30_000_000, seekable: true,
        };
        let observed = Instant::now();
        assert_eq!(track.position_at(observed, observed + Duration::from_millis(200)), 17_000_000);
        assert_eq!(track.position_at(observed, observed + Duration::from_secs(3)), 22_500_000);
        track.position = 29_000_000;
        assert_eq!(track.position_at(observed, observed + Duration::from_millis(250)), track.end);
        track.playing = false;
        assert_eq!(track.position_at(observed, observed + Duration::from_secs(3)), 29_000_000);
        let mut next = track.clone();
        next.position -= 500_000;
        assert!(!track.position_jumped(observed, &next, observed + Duration::from_millis(240)));
        next.position = 10_000_000;
        assert!(track.position_jumped(observed, &next, observed + Duration::from_millis(240)));
    }

    #[test]
    fn media_wait_returns_on_timeout_and_immediate_completion() {
        assert_eq!(wait_until(std::future::ready(7), Duration::ZERO), Some(7));
        assert_eq!(wait_until(std::future::pending::<()>(), Duration::from_millis(5)), None);
    }

    #[test]
    fn artwork_refresh_rechecks_the_first_thumbnail_and_rejects_late_generations() {
        let now = Instant::now();
        let mut refresh = ArtworkRefresh::new(now);
        refresh.reset(now);
        assert!(refresh.complete(1, now, true));
        assert_eq!(refresh.due - now, Duration::from_millis(650));
        refresh.reset(now);
        assert!(!refresh.complete(1, now, false));
        assert!(refresh.complete(2, now, false));
        assert_eq!(refresh.due - now, Duration::from_millis(650));
    }

    #[test]
    fn bad_or_oversized_cover_is_rejected_before_rendering() {
        let png = |size| skia_safe::surfaces::raster_n32_premul(size).unwrap()
            .image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();

        assert!(Cover::decode(b"not an image", None).is_none());
        assert!(Cover::decode(png((4097, 1)).as_bytes(), None).is_none());
        let large = Cover::decode(png((1200, 900)).as_bytes(), None).unwrap();
        assert_eq!((large.image.width(), large.image.height()), (768, 576));
        let ordinary = png((64, 64));
        let cover = Cover::decode(ordinary.as_bytes(), None).expect("cover decodes");
        assert_eq!(cover.image.width(), 64);
        assert!(cover.blurred.is_some());
        let cached = Cover::decode(ordinary.as_bytes(), Some(&cover)).unwrap();
        assert!(Arc::ptr_eq(&cover, &cached));
    }

    #[test]
    fn worker_reports_media_state() {
        let (receiver, commands) = start(None);
        let state = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("media worker did not report");
        if let Some(track) = state.track {
            assert!(!track.title.trim().is_empty());
        }
        drop(commands);
    }
}
