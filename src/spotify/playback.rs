use super::{authenticated_request, track_matches_identity, ApiError, Auth, State, Upcoming};
use serde_json::Value;
use std::time::{Duration, Instant};
use url::Url;

const QUEUE_URL: &str = "https://api.spotify.com/v1/me/player/queue";
const CURRENT_URL: &str = "https://api.spotify.com/v1/me/player/currently-playing";
const QUEUE_INTERVAL: Duration = Duration::from_secs(90);

pub(super) type SavedCache = Option<(String, bool, Instant)>;

pub(super) struct Client {
    queue_available: bool,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            queue_available: true,
        }
    }
}

impl Client {
    pub fn next_queue_refresh(
        &self,
        now: Instant,
        playing: bool,
        allowed_at: Instant,
    ) -> Option<Instant> {
        (playing && self.queue_available).then(|| (now + QUEUE_INTERVAL).max(allowed_at))
    }

    fn fetch_queue(&mut self, auth: &mut Auth) -> Result<Option<Value>, ApiError> {
        if !self.queue_available {
            return Ok(None);
        }
        match authenticated_request(auth, "GET", QUEUE_URL) {
            Ok(response) => read_playback(response).map(Some),
            Err(error) if matches!(error.status, Some(403 | 404)) => {
                self.queue_available = false;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn refresh_queue(
        &mut self,
        auth: &mut Auth,
        expected: (&str, &str),
    ) -> Result<Option<Upcoming>, ApiError> {
        Ok(self
            .fetch_queue(auth)?
            .as_ref()
            .and_then(|json| Upcoming::parse_matching(json, expected)))
    }

    pub fn current(
        &mut self,
        auth: &mut Auth,
        saved_cache: &mut SavedCache,
        expected: (&str, &str),
        queue_jobs: &std::sync::mpsc::Sender<Option<Upcoming>>,
    ) -> Result<(State, bool), ApiError> {
        let queue = self.fetch_queue(auth)?;
        let current;
        let item = if let Some(json) = queue.as_ref() {
            if let Some(upcoming) = Upcoming::parse_matching(json, expected) {
                let _ = queue_jobs.send(Some(upcoming));
            }
            &json["currently_playing"]
        } else {
            current = read_playback(authenticated_request(auth, "GET", CURRENT_URL)?)?;
            &current["item"]
        };
        let title = item["name"]
            .as_str()
            .unwrap_or("Нет активного трека")
            .to_owned();
        let artists: Vec<_> = item["artists"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|artist| artist["name"].as_str().map(str::to_owned))
            .collect();
        let matched = track_matches_identity(expected, &title, &artists);
        let uri = item["uri"]
            .as_str()
            .filter(|value| matched && value.starts_with("spotify:track:"))
            .map(str::to_owned);
        let saved = uri
            .as_ref()
            .map(|uri| read_saved(auth, saved_cache, uri))
            .transpose()?;
        Ok((
            State::Ready {
                title,
                artists,
                uri,
                saved,
            },
            matched,
        ))
    }
}

fn read_playback(response: ureq::Response) -> Result<Value, ApiError> {
    if response.status() == 204 {
        return Ok(Value::Null);
    }
    response
        .into_json()
        .map_err(|_| invalid_response("Spotify: неверный ответ"))
}

fn invalid_response(message: &str) -> ApiError {
    ApiError {
        message: message.into(),
        status: None,
        retry_after: None,
    }
}

fn read_saved(auth: &mut Auth, cache: &mut SavedCache, uri: &str) -> Result<bool, ApiError> {
    if let Some((cached_uri, value, checked)) = cache.as_ref() {
        if cached_uri == uri && checked.elapsed() < Duration::from_secs(60) {
            return Ok(*value);
        }
    }
    let mut url = Url::parse("https://api.spotify.com/v1/me/library/contains").unwrap();
    url.query_pairs_mut().append_pair("uris", uri);
    let response = authenticated_request(auth, "GET", url.as_str())?;
    let value = response
        .into_json::<Vec<bool>>()
        .ok()
        .and_then(|values| values.first().copied())
        .ok_or_else(|| invalid_response("Spotify: неверный ответ медиатеки"))?;
    *cache = Some((uri.to_owned(), value, Instant::now()));
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_refresh_respects_playback_permission_and_retry_deadline() {
        let now = Instant::now();
        let mut client = Client::default();
        assert_eq!(
            client.next_queue_refresh(now, true, now),
            Some(now + QUEUE_INTERVAL)
        );
        assert_eq!(client.next_queue_refresh(now, false, now), None);
        let cooldown = now + Duration::from_secs(180);
        assert_eq!(
            client.next_queue_refresh(now, true, cooldown),
            Some(cooldown)
        );
        client.queue_available = false;
        assert_eq!(client.next_queue_refresh(now, true, now), None);
    }
}
