use std::{
    sync::{Arc, mpsc::{self, Receiver, Sender}},
    thread,
    time::Duration,
};
use winit::event_loop::EventLoopProxy;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: u64,
}
#[derive(Clone, Debug)]
pub struct Line {
    pub millis: u64,
    pub text: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub query: Query,
    pub source: Source,
}
#[derive(Clone, PartialEq, Eq)]
pub enum Source {
    Lrclib,
    Amll(String),
}

// Keep both providers for the newest song, including simultaneous retries.
fn enqueue(queue: &mut std::collections::VecDeque<Request>, next: Request) {
    queue.retain(|old| old.query == next.query
        && std::mem::discriminant(&old.source) != std::mem::discriminant(&next.source));
    queue.push_back(next);
}
pub struct ResultSet {
    pub request: Request,
    pub lines: Arc<[Line]>,
    pub instrumental: bool,
    pub retry_after: Option<Duration>,
}
impl ResultSet {
    pub fn needs_fallback(&self) -> bool {
        matches!(self.request.source, Source::Lrclib) && !self.instrumental && self.lines.is_empty()
    }
}

pub fn parse_lrc(source: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in source.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        let mut timestamps = Vec::new();
        while let Some(tag) = rest.strip_prefix('[') {
            let Some((time, after)) = tag.split_once(']') else {
                break;
            };
            let Some((min, sec)) = time.split_once(':') else {
                break;
            };
            let (Ok(min), Ok(sec)) = (min.parse::<u64>(), sec.parse::<f64>()) else {
                break;
            };
            if !sec.is_finite() || !(0.0..60.0).contains(&sec) {
                break;
            }
            timestamps.push(
                min.saturating_mul(60_000)
                    .saturating_add((sec * 1000.0).round() as u64),
            );
            rest = after;
        }
        for millis in timestamps {
            lines.push(Line {
                millis,
                text: rest.trim().to_owned(),
            });
        }
    }
    lines.sort_by_key(|line| line.millis);
    lines
}
#[cfg(test)]
pub fn current_line(lines: &[Line], position_ms: u64) -> Option<&str> {
    current_cue(lines, position_ms, 0).map(|(text, _)| text)
}

pub fn next_timestamp(lines: &[Line], position_ms: u64) -> Option<u64> {
    lines.get(lines.partition_point(|line| line.millis <= position_ms)).map(|line| line.millis)
}

pub fn current_cue(lines: &[Line], position_ms: u64, duration_ms: u64) -> Option<(&str, f32)> {
    let index = lines.partition_point(|line| line.millis <= position_ms).checked_sub(1)?;
    let line = &lines[index];
    let text = lyric_text(&line.text)?;
    let end = lines.get(index + 1).map(|line| line.millis).unwrap_or_else(|| {
        if duration_ms > line.millis { duration_ms } else { line.millis.saturating_add(5_000) }
    });
    let span = end.saturating_sub(line.millis).max(1);
    let elapsed = position_ms.saturating_sub(line.millis).min(span);
    Some((text, elapsed as f32 / span as f32))
}
fn lyric_text(text: &str) -> Option<&str> {
    let line = text.trim();
    if line.is_empty()
        || line.chars().all(|ch| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '♪' | '♫' | '♬' | '♩' | '♭' | '♮' | '♯' | '🎵' | '🎶' | '\u{fe0e}' | '\u{fe0f}'
                )
        })
    {
        None
    } else {
        Some(line)
    }
}
fn synced_lines(source: &str) -> Vec<Line> {
    let lines = parse_lrc(source);
    if lines.iter().any(|line| lyric_text(&line.text).is_some()) {
        lines
    } else {
        Vec::new()
    }
}

pub fn spotify_track_id(uri: &str) -> Option<&str> {
    let id = uri.strip_prefix("spotify:track:")?;
    (id.len() == 22 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())).then_some(id)
}

type Response = (Vec<Line>, bool);
type Lookup = Result<Response, Duration>;

fn retry_delay(error: &ureq::Error) -> Duration {
    if let ureq::Error::Status(429, response) = error {
        return Duration::from_secs(response.header("Retry-After")
            .and_then(|value| value.parse::<u64>().ok()).unwrap_or(30).max(5));
    }
    Duration::from_secs(8)
}

fn lrclib(client: &ureq::Agent, query: &Query) -> Lookup {
    let mut url = url::Url::parse("https://lrclib.net/api/get").unwrap();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("track_name", &query.title).append_pair("artist_name", &query.artist);
        if !query.album.is_empty() { pairs.append_pair("album_name", &query.album); }
        if (1..=3600).contains(&query.duration) { pairs.append_pair("duration", &query.duration.to_string()); }
    }
    match get(client, url.as_str(), Duration::from_secs(5)) {
        Ok(response) => {
            let json = response.into_json::<serde_json::Value>().map_err(|_| Duration::from_secs(8))?;
            let instrumental = json["instrumental"].as_bool().unwrap_or(false);
            let lines = json["syncedLyrics"].as_str().map(synced_lines).unwrap_or_default();
            if instrumental || !lines.is_empty() { return Ok((lines, instrumental)); }
        }
        Err(ureq::Error::Status(404, _)) => {}
        Err(error) => return Err(retry_delay(&error)),
    }

    let romanized = transliterate(&query.artist);
    let artist = (romanized != query.artist.to_lowercase()).then_some(romanized.as_str());
    for name in [artist, None].into_iter().skip(usize::from(artist.is_none())) {
        match lrclib_search(client, query, name) {
            Ok(lines) if !lines.is_empty() => return Ok((lines, false)),
            Ok(_) | Err(ureq::Error::Status(404, _)) => {}
            Err(error) => return Err(retry_delay(&error)),
        }
    }
    Ok((Vec::new(), false))
}

fn lrclib_search(client: &ureq::Agent, query: &Query, artist: Option<&str>) -> Result<Vec<Line>, ureq::Error> {
    let mut search = url::Url::parse("https://lrclib.net/api/search").unwrap();
    search.query_pairs_mut().append_pair("track_name", &query.title);
    if let Some(artist) = artist {
        search.query_pairs_mut().append_pair("artist_name", artist);
    }
    let hits = get(client, search.as_str(), Duration::from_secs(5))?
        .into_json::<Vec<serde_json::Value>>()?;
    Ok(matching_search_lines(query, &hits))
}

fn transliterate(value: &str) -> String {
    const CYRILLIC: &str = "абвгдеёжзийклмнопрстуфхцчшщъыьэюя";
    const LATIN: [&str; 33] = [
        "a", "b", "v", "g", "d", "e", "yo", "zh", "z", "i", "y", "k", "l", "m", "n",
        "o", "p", "r", "s", "t", "u", "f", "kh", "ts", "ch", "sh", "shch", "", "y",
        "", "e", "yu", "ya",
    ];
    let mut key = String::new();
    for ch in value.chars().flat_map(char::to_lowercase) {
        if let Some(index) = CYRILLIC.chars().position(|letter| letter == ch) {
            key.push_str(LATIN[index]);
        } else {
            key.push(ch);
        }
    }
    key
}

fn match_key(value: &str) -> String {
    transliterate(value).chars().filter(|ch| ch.is_alphanumeric()).collect()
}

fn artist_keys(value: &str) -> Vec<String> {
    let normal = value.to_lowercase().replace(" feat. ", ",").replace(" featuring ", ",")
        .replace(" ft. ", ",").replace(" & ", ",");
    let mut names: Vec<_> = normal.split([',', '，']).map(match_key).filter(|name| !name.is_empty()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn matching_search_lines(query: &Query, hits: &[serde_json::Value]) -> Vec<Line> {
    let title = match_key(&query.title);
    let artists = artist_keys(&query.artist);
    let album = match_key(&query.album);
    if title.is_empty() || artists.is_empty() {
        return Vec::new();
    }
    hits.iter().filter_map(|hit| {
        let difference = if query.duration == 0 { 0.0 }
            else { (hit["duration"].as_f64()? - query.duration as f64).abs() };
        if difference > 2.0 || match_key(hit["trackName"].as_str()?) != title
            || artist_keys(hit["artistName"].as_str()?) != artists
            || hit["instrumental"].as_bool() == Some(true)
        {
            return None;
        }
        let lines = synced_lines(hit["syncedLyrics"].as_str()?);
        if lines.is_empty() {
            return None;
        }
        let album_matches = !album.is_empty() && match_key(hit["albumName"].as_str().unwrap_or_default()) == album;
        Some((!album_matches, difference, lines))
    })
    .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
    .map(|(_, _, lines)| lines)
    .unwrap_or_default()
}

fn amll(client: &ureq::Agent, id: &str) -> Lookup {
    let url = format!("https://raw.githubusercontent.com/amll-dev/amll-ttml-db/refs/heads/main/spotify-lyrics/{id}.lrc");
    match get(client, &url, Duration::from_secs(5)) {
        Ok(response) => response.into_string().map(|source| (synced_lines(&source), false))
            .map_err(|_| Duration::from_secs(8)),
        Err(ureq::Error::Status(404, _)) => Ok((Vec::new(), false)),
        Err(error) => Err(retry_delay(&error)),
    }
}

fn get(client: &ureq::Agent, url: &str, timeout: Duration) -> Result<ureq::Response, ureq::Error> {
    client.get(url).set("User-Agent", "WindowIsland/0.4 (Windows music widget)").timeout(timeout).call()
}

pub fn start(proxy: EventLoopProxy<()>) -> (Sender<Request>, Receiver<ResultSet>) {
    let (send, requests) = mpsc::channel::<Request>();
    let (results, receive) = mpsc::channel();
    thread::spawn(move || {
        use std::{collections::VecDeque, time::Instant};
        let client = ureq::AgentBuilder::new().build();
        let mut cache: VecDeque<(Request, Arc<[Line]>, bool)> = VecDeque::new();
        let mut blocked_until: [Option<Instant>; 2] = [None; 2];
        let mut queue = VecDeque::new();
        loop {
            if queue.is_empty() {
                let Ok(first) = requests.recv() else { break };
                enqueue(&mut queue, first);
            }
            while let Ok(newer) = requests.try_recv() { enqueue(&mut queue, newer); }
            let Some(request) = queue.pop_front() else { continue };
            let now = Instant::now();
            let index = usize::from(matches!(request.source, Source::Amll(_)));
            let lookup = if let Some((_, lines, instrumental)) = cache.iter().find(|(cached, _, _)| cached == &request) {
                Ok((lines.clone(), *instrumental))
            } else if let Some(remaining) = blocked_until[index].and_then(|until| until.checked_duration_since(now)) {
                Err(remaining)
            } else {
                let found = match &request.source {
                    Source::Lrclib => lrclib(&client, &request.query),
                    Source::Amll(id) => amll(&client, id),
                }.map(|(lines, instrumental)| (Arc::<[Line]>::from(lines), instrumental));
                match &found {
                    Ok((lines, instrumental)) if !lines.is_empty() || *instrumental => {
                        if cache.len() >= 16 { cache.pop_front(); }
                        cache.push_back((request.clone(), lines.clone(), *instrumental));
                    }
                    Err(delay) => { blocked_until[index] = Instant::now().checked_add(*delay); }
                    _ => {}
                }
                found
            };
            let (lines, instrumental, retry_after) = match lookup {
                Ok((lines, instrumental)) => (lines, instrumental, None),
                Err(delay) => (Arc::from([]), false, Some(delay)),
            };
            if results.send(ResultSet { request, lines, instrumental, retry_after }).is_err() { break; }
            let _ = proxy.send_event(());
        }
    });
    (send, receive)
}

pub fn enabled() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .ok()
        .and_then(|key| key.get_value::<u32, _>("LyricsEnabled").ok())
        .unwrap_or(0)
        != 0
}
pub fn set_enabled(enabled: bool) -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("LyricsEnabled", &(enabled as u32)))
        .is_ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retries_keep_both_providers_but_drop_previous_track_and_stale_ids() {
        let request = |title: &str, source| Request {
            query: Query { title: title.into(), artist: String::new(), album: String::new(), duration: 90 },
            source,
        };
        let mut queue = std::collections::VecDeque::new();
        enqueue(&mut queue, request("A", Source::Lrclib));
        enqueue(&mut queue, request("A", Source::Amll("old".into())));
        enqueue(&mut queue, request("A", Source::Amll("new".into())));
        assert_eq!(queue.len(), 2);
        assert!(queue[0].source == Source::Lrclib);
        assert!(queue[1].source == Source::Amll("new".into()));
        enqueue(&mut queue, request("B", Source::Lrclib));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].query.title, "B");
    }
    #[test]
    fn instrumental_notes_hide_until_next_lyric() {
        let lines = parse_lrc("[00:01.00]first\n[00:02.00]♪ ♫ 🎶️\n[00:03.00]next ♪");
        assert_eq!(current_line(&lines, 1500), Some("first"));
        assert_eq!(current_cue(&lines, 1500, 4000), Some(("first", 0.5)));
        assert_eq!(current_cue(&lines, 3500, 4000), Some(("next ♪", 0.5)));
        assert_eq!(current_line(&lines, 2500), None);
        assert_eq!(current_line(&lines, 3500), Some("next ♪"));
    }
    #[test]
    fn next_timestamp_includes_instrumental_cues_and_follows_a_seek() {
        let lines = parse_lrc("[00:01.00]one\n[00:02.00]♪\n[00:04.00]next");
        assert_eq!(next_timestamp(&lines, 1700), Some(2000));
        assert_eq!(next_timestamp(&lines, 2000), Some(4000));
        assert_eq!(next_timestamp(&lines, 6500), None);
        assert_eq!(next_timestamp(&lines, 600), Some(1000));
    }

    #[test]
    fn missing_synced_text_allows_amll_but_instrumental_or_usable_lyrics_do_not() {
        let mut result = ResultSet {
            request: Request {
                query: Query { title: "Song".into(), artist: "Artist".into(), album: String::new(), duration: 180 },
                source: Source::Lrclib,
            },
            lines: synced_lines("[00:00.00]♪\n[00:02.00]").into(),
            instrumental: false,
            retry_after: None,
        };
        assert!(result.needs_fallback());
        result.instrumental = true;
        assert!(!result.needs_fallback());
        result.instrumental = false;
        result.lines = synced_lines("\u{feff}[00:00.00]one\n[00:02.00]").into();
        assert!(!result.needs_fallback());
        assert_eq!(current_line(&result.lines, 2000), None);
    }

    #[test]
    fn lyrics_search_matches_transliterated_credits_and_prefers_the_album() {
        let query = Query {
            title: "Грустно с тобой".into(),
            artist: "Buerak".into(),
            album: "Компактные откровения".into(),
            duration: 102,
        };
        let hits = serde_json::json!([
            {"trackName": "Грустно с тобой", "artistName": "Другой", "albumName": "Компактные откровения", "duration": 102, "syncedLyrics": "[00:01.00]wrong artist"},
            {"trackName": "Грустно с тобой", "artistName": "Буерак", "albumName": "Компактные откровения", "duration": 108, "syncedLyrics": "[00:01.00]wrong duration"},
            {"trackName": "Грустно с тобой", "artistName": "Буерак", "albumName": "Голд 2", "duration": 102, "syncedLyrics": "[00:01.00]other release"},
            {"trackName": "ГРУСТНО С ТОБОЙ", "artistName": "Буерак", "albumName": "Компактные откровения", "duration": 101, "syncedLyrics": "[00:01.00]matching release"}
        ]);
        let hits = hits.as_array().unwrap();
        assert!(matching_search_lines(&query, &hits[..2]).is_empty());
        assert_eq!(current_line(&matching_search_lines(&query, hits), 1000), Some("matching release"));
        assert_eq!(artist_keys("Maksim Svoboda, Kristina Kosheleva"), artist_keys("Кристина Кошелева， Максим Свобода"));
        let unknown_length = Query { duration: 0, ..query };
        assert_eq!(current_line(&matching_search_lines(&unknown_length, &hits[2..]), 1000), Some("matching release"));
        assert_eq!(artist_keys("Artist feat. Guest"), artist_keys("Guest, Artist"));
    }

    #[test]
    fn artist_transliteration_preserves_words_for_catalog_search() {
        assert_eq!(transliterate("Максим Свобода"), "maksim svoboda");
        assert_eq!(transliterate("Максим Свобода, Кристина Кошелева"), "maksim svoboda, kristina kosheleva");
        assert_eq!(transliterate("Maksim Svoboda"), "maksim svoboda");
    }

    #[test]
    fn lrc_sync_and_blank_lines() {
        let lines = parse_lrc("[ar:example]\n[00:02.50][00:04.5]one\n[00:06.00]\n[00:07.125]two");
        assert_eq!(lines.len(), 4);
        assert_eq!(current_line(&lines, 2499), None);
        assert_eq!(current_line(&lines, 2500), Some("one"));
        assert_eq!(current_line(&lines, 6500), None);
        assert_eq!(current_line(&lines, 7125), Some("two"));
    }
}
