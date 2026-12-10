use super::track_matches_identity;
use std::{
    io::Read,
    sync::{
        mpsc::{self, Sender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone)]
struct QueueTrack {
    title: String,
    artists: Vec<String>,
    album: String,
    image_url: Option<Url>,
    cover: Option<Arc<crate::media::Cover>>,
}

impl QueueTrack {
    fn parse(item: &serde_json::Value) -> Option<Self> {
        let title = item["name"].as_str()?.to_owned();
        let artists: Vec<_> = item["artists"]
            .as_array()?
            .iter()
            .filter_map(|artist| artist["name"].as_str().map(str::to_owned))
            .collect();
        if artists.is_empty() || title.trim().is_empty() {
            return None;
        }
        let album = item["album"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let image_url = item["album"]["images"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|image| {
                let url = Url::parse(image["url"].as_str()?).ok()?;
                if url.scheme() != "https"
                    || url.host_str() != Some("i.scdn.co")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.port().is_some()
                {
                    return None;
                }
                Some((image["width"].as_u64().unwrap_or(640).abs_diff(300), url))
            })
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, url)| url);
        Some(Self {
            title,
            artists,
            album,
            image_url,
            cover: None,
        })
    }

    fn matches(&self, track: &crate::media::Track) -> bool {
        track_matches_identity((&track.title, &track.artist), &self.title, &self.artists)
            && (self.album.is_empty()
                || track.album.is_empty()
                || self.album.trim().eq_ignore_ascii_case(track.album.trim()))
    }
}

#[derive(Clone)]
pub struct Upcoming {
    anchor: QueueTrack,
    tracks: Vec<QueueTrack>,
    sampled_at: Instant,
}

const QUEUE_MATCH_MAX_AGE: Duration = Duration::from_secs(600);

impl Upcoming {
    fn parse(json: &serde_json::Value) -> Option<Self> {
        Some(Self {
            anchor: QueueTrack::parse(&json["currently_playing"])?,
            tracks: json["queue"]
                .as_array()?
                .iter()
                .take(3)
                .filter_map(QueueTrack::parse)
                .collect(),
            sampled_at: Instant::now(),
        })
    }

    pub(super) fn parse_matching(json: &serde_json::Value, expected: (&str, &str)) -> Option<Self> {
        let queue = Self::parse(json)?;
        track_matches_identity(expected, &queue.anchor.title, &queue.anchor.artists).then_some(queue)
    }

    fn position(&self, track: &crate::media::Track) -> Option<usize> {
        if !crate::is_spotify_source(&track.source)
            || self.sampled_at.elapsed() > QUEUE_MATCH_MAX_AGE
        {
            return None;
        }
        let mut matches = std::iter::once(&self.anchor)
            .chain(&self.tracks)
            .enumerate()
            .filter(|(_, entry)| entry.matches(track));
        let (position, _) = matches.next()?;
        matches.next().is_none().then_some(position)
    }

    fn at(&self, position: usize) -> &QueueTrack {
        if position == 0 {
            &self.anchor
        } else {
            &self.tracks[position - 1]
        }
    }

    pub fn cover_for(&self, track: &crate::media::Track) -> Option<Arc<crate::media::Cover>> {
        self.at(self.position(track)?).cover.clone()
    }

    pub fn transition(
        &self,
        old: &crate::media::Track,
        new: &crate::media::Track,
    ) -> Option<crate::cover_strip::Direction> {
        if old.source != new.source {
            return None;
        }
        match self.position(old)?.cmp(&self.position(new)?) {
            std::cmp::Ordering::Less => Some(crate::cover_strip::Direction::Next),
            std::cmp::Ordering::Greater => Some(crate::cover_strip::Direction::Previous),
            std::cmp::Ordering::Equal => None,
        }
    }

    fn apply_cached(&mut self, cache: &mut CoverCache) {
        for track in std::iter::once(&mut self.anchor).chain(&mut self.tracks) {
            if let Some(url) = track.image_url.as_ref() {
                track.cover = cache.get(url);
            }
        }
    }
}

const COVER_CACHE_CAPACITY: usize = 6;
type CoverCacheEntries = std::collections::VecDeque<(Url, Arc<crate::media::Cover>)>;

#[derive(Default)]
struct CoverCache {
    entries: CoverCacheEntries,
    failures: std::collections::VecDeque<(Url, Instant)>,
}

impl CoverCache {
    fn get(&mut self, url: &Url) -> Option<Arc<crate::media::Cover>> {
        let index = self.entries.iter().position(|(key, _)| key == url)?;
        let entry = self.entries.remove(index)?;
        let cover = entry.1.clone();
        self.entries.push_back(entry);
        Some(cover)
    }

    fn may_fetch(&mut self, url: &Url, now: Instant) -> bool {
        self.failures.retain(|(_, retry_at)| now < *retry_at);
        !self.failures.iter().any(|(key, _)| key == url)
    }

    fn put(&mut self, url: Url, cover: Option<Arc<crate::media::Cover>>, now: Instant) {
        if let Some(cover) = cover {
            self.entries.push_back((url, cover));
            if self.entries.len() > COVER_CACHE_CAPACITY {
                self.entries.pop_front();
            }
        } else {
            self.failures
                .push_back((url, now + Duration::from_secs(30)));
            if self.failures.len() > COVER_CACHE_CAPACITY {
                self.failures.pop_front();
            }
        }
    }
}

fn download_cover(agent: &ureq::Agent, url: &Url) -> Option<Arc<crate::media::Cover>> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let response = agent.get(url.as_str()).call().ok()?;
    if response.status() != 200 {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    crate::media::Cover::decode_preview(&bytes)
}

pub(super) fn preload_queue(
    proxy: winit::event_loop::EventLoopProxy<()>,
    output: Sender<Option<Upcoming>>,
) -> Sender<Option<Upcoming>> {
    let (tx, rx) = mpsc::channel::<Option<Upcoming>>();
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(3))
            .build();
        let mut cache = CoverCache::default();
        let publish = |queue| {
            if output.send(queue).is_err() {
                return false;
            }
            let _ = proxy.send_event(());
            true
        };
        let mut pending = rx.recv();
        'updates: while let Ok(update) = pending {
            let Some(mut queue) = rx.try_iter().last().unwrap_or(update) else {
                cache = CoverCache::default();
                if !publish(None) {
                    break;
                }
                pending = rx.recv();
                continue;
            };
            queue.apply_cached(&mut cache);
            if !publish(Some(queue.clone())) {
                break;
            }

            for index in 0..queue.tracks.len() {
                if let Some(newer) = rx.try_iter().last() {
                    pending = Ok(newer);
                    continue 'updates;
                }
                let track = &queue.tracks[index];
                let Some(url) = track
                    .image_url
                    .as_ref()
                    .filter(|_| track.cover.is_none())
                    .cloned()
                else {
                    continue;
                };
                if !cache.may_fetch(&url, Instant::now()) {
                    continue;
                }
                let cover = download_cover(&agent, &url);
                let found = cover.is_some();
                cache.put(url, cover, Instant::now());
                if let Some(newer) = rx.try_iter().last() {
                    pending = Ok(newer);
                    continue 'updates;
                }
                if found {
                    queue.apply_cached(&mut cache);
                    if !publish(Some(queue.clone())) {
                        break 'updates;
                    }
                }
            }
            pending = rx.recv();
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    #[test]
    fn upcoming_queue_matches_the_current_session_and_keeps_three_tracks() {
        let item = |name| {
            serde_json::json!({
                "name": name,
                "artists": [{"name": "Artist"}],
                "album": {"name": "Album", "images": [
                    {"width": 640, "url": "https://i.scdn.co/image/large"},
                    {"width": 300, "url": "https://i.scdn.co/image/preview"},
                    {"width": 300, "url": "https://example.com/image/wrong-host"}
                ]}
            })
        };
        let json = serde_json::json!({
            "currently_playing": item("Current"),
            "queue": [item("Next"), item("Second"), item("Third"), item("Fourth")]
        });
        let mut queue = super::Upcoming::parse(&json).unwrap();
        let track = |title: &str| crate::media::Track {
            source: "Spotify.exe".into(),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            playing: true,
            cover: None,
            position: 0,
            start: 0,
            end: 100_000_000,
            seekable: true,
        };
        assert_eq!(queue.tracks.len(), 3);
        assert_eq!(
            queue.tracks[0].image_url.as_ref().unwrap().path(),
            "/image/preview"
        );
        use crate::cover_strip::Direction;
        assert_eq!(
            queue.transition(&track("Current"), &track("Next")),
            Some(Direction::Next)
        );
        assert_eq!(
            queue.transition(&track("Next"), &track("Third")),
            Some(Direction::Next)
        );
        assert_eq!(
            queue.transition(&track("Third"), &track("Next")),
            Some(Direction::Previous)
        );
        assert!(queue.transition(&track("Other"), &track("Next")).is_none());
        assert!(queue
            .transition(&track("Current"), &track("Fourth"))
            .is_none());
        let mut wrong_album = track("Next");
        wrong_album.album = "Other Album".into();
        assert!(queue.transition(&track("Current"), &wrong_album).is_none());
        let mut wrong_source = track("Next");
        wrong_source.source = "OtherPlayer.exe".into();
        assert!(queue.transition(&track("Current"), &wrong_source).is_none());
        queue.tracks.push(queue.tracks[0].clone());
        assert!(queue
            .transition(&track("Current"), &track("Next"))
            .is_none());
        queue.sampled_at -= std::time::Duration::from_secs(601);
        assert!(queue
            .transition(&track("Current"), &track("Next"))
            .is_none());
    }

    #[test]
    fn artwork_cache_keeps_recent_hits_and_backs_off_failed_downloads() {
        let now = std::time::Instant::now();
        let url = |index| super::Url::parse(&format!("https://i.scdn.co/image/{index}")).unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((256, 192)).unwrap();
        surface.canvas().clear(skia_safe::Color::BLUE);
        let bytes = surface
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .unwrap();
        let cover = crate::media::Cover::decode_preview(bytes.as_bytes()).unwrap();
        assert_eq!((cover.image.width(), cover.image.height()), (160, 120));
        let mut cache = super::CoverCache::default();
        for index in 0..super::COVER_CACHE_CAPACITY {
            cache.put(url(index), Some(cover.clone()), now);
        }
        assert!(cache.get(&url(0)).is_some());
        cache.put(url(7), Some(cover.clone()), now);
        assert!(cache.get(&url(1)).is_none());
        assert!(super::Arc::ptr_eq(&cache.get(&url(0)).unwrap(), &cover));
        cache.put(url(9), None, now);
        assert!(!cache.may_fetch(&url(9), now + std::time::Duration::from_secs(29)));
        assert!(cache.may_fetch(&url(9), now + std::time::Duration::from_secs(30)));
    }
}
