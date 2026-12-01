use std::{
    sync::mpsc::{self, Receiver, Sender},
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
pub struct Request {
    pub query: Query,
    pub source: Source,
}
pub enum Source {
    Lrclib,
    Amll(String),
}
pub struct ResultSet {
    pub request: Request,
    pub lines: Vec<Line>,
    pub instrumental: bool,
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
pub fn current_line(lines: &[Line], position_ms: u64) -> Option<&str> {
    let index = lines
        .partition_point(|line| line.millis <= position_ms)
        .checked_sub(1)?;
    lyric_text(&lines[index].text)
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

fn lrclib(query: &Query) -> (Vec<Line>, bool) {
    let mut url = url::Url::parse("https://lrclib.net/api/get").unwrap();
    url.query_pairs_mut()
        .append_pair("track_name", &query.title)
        .append_pair("artist_name", &query.artist)
        .append_pair("duration", &query.duration.to_string());
    match get(url.as_str(), Duration::from_secs(8)) {
        Ok(response) => {
            let Ok(json) = response.into_json::<serde_json::Value>() else {
                return (Vec::new(), false);
            };
            let instrumental = json["instrumental"].as_bool().unwrap_or(false);
            let lines = json["syncedLyrics"].as_str().map(synced_lines).unwrap_or_default();
            if instrumental || !lines.is_empty() {
                return (lines, instrumental);
            }
        }
        Err(ureq::Error::Status(404, _)) => {}
        Err(_) => return (Vec::new(), false),
    }

    // A title-only search can hit the result limit before returning our artist.
    let artist = transliterate(&query.artist);
    if artist != query.artist.to_lowercase() {
        match lrclib_search(query, Some(&artist)) {
            Ok(lines) if !lines.is_empty() => return (lines, false),
            Ok(_) | Err(ureq::Error::Status(404, _)) => {}
            Err(_) => return (Vec::new(), false),
        }
    }
    (lrclib_search(query, None).unwrap_or_default(), false)
}

fn lrclib_search(query: &Query, artist: Option<&str>) -> Result<Vec<Line>, ureq::Error> {
    let mut search = url::Url::parse("https://lrclib.net/api/search").unwrap();
    search.query_pairs_mut().append_pair("track_name", &query.title);
    if let Some(artist) = artist {
        search.query_pairs_mut().append_pair("artist_name", artist);
    }
    let hits = get(search.as_str(), Duration::from_secs(5))?
        .into_json::<Vec<serde_json::Value>>()
        .unwrap_or_default();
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
    let mut names: Vec<_> = value.split([',', '，']).map(match_key).filter(|name| !name.is_empty()).collect();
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
        let difference = (hit["duration"].as_f64()? - query.duration as f64).abs();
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

fn amll(id: &str) -> Vec<Line> {
    let url = format!("https://raw.githubusercontent.com/amll-dev/amll-ttml-db/refs/heads/main/spotify-lyrics/{id}.lrc");
    get(&url, Duration::from_secs(5))
        .ok()
        .and_then(|response| response.into_string().ok())
        .map(|source| synced_lines(&source))
        .unwrap_or_default()
}

fn get(url: &str, timeout: Duration) -> Result<ureq::Response, ureq::Error> {
    ureq::get(url)
        .set("User-Agent", "WindowIsland/0.1 (Windows music widget)")
        .timeout(timeout)
        .call()
}

pub fn start(proxy: EventLoopProxy<()>) -> (Sender<Request>, Receiver<ResultSet>) {
    let (send, requests) = mpsc::channel::<Request>();
    let (results, receive) = mpsc::channel();
    thread::spawn(move || {
        while let Ok(mut request) = requests.recv() {
            while let Ok(newer) = requests.try_recv() {
                request = newer;
            }
            let (lines, instrumental) = match &request.source {
                Source::Lrclib => lrclib(&request.query),
                Source::Amll(id) => (amll(id), false),
            };
            if results.send(ResultSet { request, lines, instrumental }).is_err() {
                break;
            }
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
    fn instrumental_notes_hide_until_next_lyric() {
        let lines = parse_lrc("[00:01.00]first\n[00:02.00]♪ ♫ 🎶️\n[00:03.00]next ♪");
        assert_eq!(current_line(&lines, 1500), Some("first"));
        assert_eq!(current_line(&lines, 2500), None);
        assert_eq!(current_line(&lines, 3500), Some("next ♪"));
    }
    #[test]
    fn missing_synced_text_allows_amll_but_instrumental_or_usable_lyrics_do_not() {
        let mut result = ResultSet {
            request: Request {
                query: Query { title: "Song".into(), artist: "Artist".into(), album: String::new(), duration: 180 },
                source: Source::Lrclib,
            },
            lines: synced_lines("[00:00.00]♪\n[00:02.00]"),
            instrumental: false,
        };
        assert!(result.needs_fallback());
        result.instrumental = true;
        assert!(!result.needs_fallback());
        result.instrumental = false;
        result.lines = synced_lines("\u{feff}[00:00.00]one\n[00:02.00]");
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
