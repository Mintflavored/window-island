use std::future::IntoFuture;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Weak,
    },
    thread,
    time::Duration,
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
    pub cover: Option<std::sync::Arc<Vec<u8>>>,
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
) -> TypedEventHandler<T, U> {
    TypedEventHandler::new(move |_, _| {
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
        let manager = Manager::RequestAsync()
            .and_then(|request| futures::executor::block_on(request.into_future()));
        let Ok(manager) = manager else {
            let _ = tx.send(None);
            return;
        };
        let pending = Arc::new(AtomicBool::new(false));
        let manager_token = manager
            .CurrentSessionChanged(&wake_on_change(sender.clone(), pending.clone()))
            .ok();
        let mut watched: Option<SessionEvents> = None;
        let mut last: Option<Option<Track>> = None;
        let mut first = true;
        let mut cover_retry = std::time::Instant::now();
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
                            let _ = futures::executor::block_on(operation.into_future());
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let session = manager.GetCurrentSession().ok();
            if watched.as_ref().map(|events| &events.session) != session.as_ref() {
                watched = session.as_ref().map(|session| SessionEvents {
                    session: session.clone(),
                    playback: session
                        .PlaybackInfoChanged(&wake_on_change(sender.clone(), pending.clone()))
                        .ok(),
                    properties: session
                        .MediaPropertiesChanged(&wake_on_change(sender.clone(), pending.clone()))
                        .ok(),
                });
            }
            let track = session.and_then(|session| {
                let props = futures::executor::block_on(
                    session.TryGetMediaPropertiesAsync().ok()?.into_future(),
                )
                .ok()?;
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
                    .filter(|old| old.source == source && old.title == title
                        && old.artist == artist && old.album == album);
                let cover = if let Some(existing) = cached.and_then(|old| old.cover.clone()) {
                    Some(existing)
                } else if cached.is_none() || std::time::Instant::now() >= cover_retry {
                    cover_retry = std::time::Instant::now() + Duration::from_secs(5);
                    load_cover(&props)
                } else {
                    None
                };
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
                last = Some(track.clone());
                if tx.send(track).is_err() {
                    break;
                }
                if let Some(proxy) = &proxy {
                    let _ = proxy.send_event(());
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
) -> Option<std::sync::Arc<Vec<u8>>> {
    use windows::Storage::Streams::DataReader;
    let thumbnail = props.Thumbnail().ok()?;
    let stream = futures::executor::block_on(thumbnail.OpenReadAsync().ok()?.into_future()).ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 8 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded =
        futures::executor::block_on(reader.LoadAsync(size as u32).ok()?.into_future()).ok()?;
    if loaded != size as u32 {
        return None;
    }
    let mut bytes = vec![0; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(std::sync::Arc::new(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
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
