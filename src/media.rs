use std::future::{Future, IntoFuture};
use std::task::{Context, Wake, Waker};

use sha2::{Digest, Sha256};
use windows::core::Interface;

const RETRY_DELAY: Duration = Duration::from_secs(5);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;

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
    pub(super) fn decode(bytes: &[u8], previous: Option<&Arc<Self>>) -> Option<Arc<Self>> {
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
        let image = super::image_with_mipmaps(codec.get_image(None, None).ok()?);
        let blurred = super::blurred_cover(&image);
        let palette = super::cover_gradient::Palette::from_cover(Some(&image));
        Some(Arc::new(Self { digest, image, blurred, palette }))
    }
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
}

impl Drop for SessionEvents {
    fn drop(&mut self) {
        if let Some(token) = self.playback {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.properties {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
    }
}

pub fn start(
    proxy: Option<winit::event_loop::EventLoopProxy<()>>,
) -> (Receiver<Option<Track>>, Arc<Sender<Action>>) {
    let (tx, rx) = mpsc::channel();
    let (command_tx, command_rx) = mpsc::channel();
    let command_tx = Arc::new(command_tx);
    let sender = Arc::downgrade(&command_tx);
    thread::spawn(move || {
        let Ok(_com) = wmi::COMLibrary::without_security() else {
            return;
        };
        let manager = loop {
            if let Ok(manager) = Manager::RequestAsync().and_then(complete) {
                break manager;
            }
            if tx.send(None).is_err() {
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
        let mut cover_retry = Instant::now();
        let mut refresh_artwork = false;
        let mut metadata_failures = 0u8;
        let publish = |track: &Option<Track>| {
            if tx.send(track.clone()).is_err() {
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
                    properties: session
                        .MediaPropertiesChanged(&wake_on_change(
                            sender.clone(), pending.clone(), Some(artwork_changed.clone()),
                        ))
                        .ok(),
                });
            }
            let props = session.as_ref().map(|session| session.TryGetMediaPropertiesAsync().and_then(complete)).transpose();
            let props = match props {
                Ok(props) => {
                    metadata_failures = 0;
                    props
                }
                Err(_) if !session_changed && metadata_failures < 2 => {
                    metadata_failures += 1;
                    continue;
                }
                Err(_) => None,
            };
            refresh_artwork |= artwork_changed.swap(false, Ordering::AcqRel);
            let mut fetch_cover = false;
            let mut track = session.zip(props.as_ref()).and_then(|(session, props)| {
                let title = props.Title().ok()?.to_string();
                if title.trim().is_empty() {
                    return None;
                }
                let source = session.SourceAppUserModelId()
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                let artist = props.Artist().map(|v| v.to_string()).unwrap_or_default();
                let album = props.AlbumTitle().map(|v| v.to_string()).unwrap_or_default();
                let playing = session
                    .GetPlaybackInfo()
                    .ok()
                    .and_then(|p| p.PlaybackStatus().ok())
                    == Some(Playback::Playing);
                let cached = last
                    .as_ref()
                    .and_then(|track| track.as_ref())
                    .filter(|old| !session_changed && old.source == source && old.title == title
                        && old.artist == artist && old.album == album);
                let cover = cached.and_then(|old| old.cover.clone());
                fetch_cover = cached.is_none()
                    || ((cover.is_none() || refresh_artwork) && Instant::now() >= cover_retry);
                let timeline = session.GetTimelineProperties().ok();
                let start = timeline
                    .as_ref()
                    .and_then(|t| t.StartTime().ok())
                    .map(|v| v.Duration)
                    .unwrap_or(0);
                let end = timeline
                    .as_ref()
                    .and_then(|t| t.EndTime().ok())
                    .map(|v| v.Duration)
                    .unwrap_or(0);
                let reported = timeline
                    .as_ref()
                    .and_then(|t| t.Position().ok())
                    .map(|v| v.Duration)
                    .unwrap_or(start);
                // Timeline position is measured at LastUpdatedTime, not necessarily now.
                let position = if playing {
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
                        (Some(now), Some(updated)) if updated > 0 && now >= updated => reported
                            .saturating_add(now - updated)
                            .min(if end > start { end } else { i64::MAX }),
                        _ => reported,
                    }
                } else {
                    reported
                };
                let seekable = end > start
                    && session
                        .GetPlaybackInfo()
                        .ok()
                        .and_then(|info| info.Controls().ok())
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
            if last.as_ref() != Some(&track) {
                if !publish(&track) {
                    break;
                }
                last = Some(track.clone());
            }
            if fetch_cover {
                cover_retry = Instant::now() + RETRY_DELAY;
                let previous = track.as_ref().and_then(|current| current.cover.as_ref());
                if let Some(cover) = props.as_ref().and_then(|props| load_cover(props, previous)) {
                    refresh_artwork = false;
                    if let Some(current) = &mut track {
                        current.cover = Some(cover);
                    }
                    if last.as_ref() != Some(&track) {
                        if !publish(&track) {
                            break;
                        }
                        last = Some(track);
                    }
                }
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
    fn media_wait_returns_on_timeout_and_immediate_completion() {
        assert_eq!(wait_until(std::future::ready(7), Duration::ZERO), Some(7));
        assert_eq!(wait_until(std::future::pending::<()>(), Duration::from_millis(5)), None);
    }

    #[test]
    fn bad_or_oversized_cover_is_rejected_before_rendering() {
        let png = |size| skia_safe::surfaces::raster_n32_premul(size).unwrap()
            .image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();

        assert!(Cover::decode(b"not an image", None).is_none());
        assert!(Cover::decode(png((4097, 1)).as_bytes(), None).is_none());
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
        if let Some(track) = state {
            assert!(!track.title.trim().is_empty());
        }
        drop(commands);
    }
}
