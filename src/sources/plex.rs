use crate::event::{NowPlayingEvent, PlayEvent, Source};
use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct PlexPayload {
    pub event: String,
    #[serde(rename = "Metadata")]
    pub metadata: Option<PlexMetadata>,
    // Read by the router task to pick the user.
    #[allow(dead_code)]
    #[serde(rename = "Account")]
    pub account: Option<PlexAccount>,
}

#[derive(Debug, Deserialize)]
pub struct PlexAccount {
    pub title: Option<String>,
}

impl PlexPayload {
    /// The Plex account title, or `None` when absent or blank.
    // Used by the router task.
    #[allow(dead_code)]
    pub fn account_title(&self) -> Option<&str> {
        self.account
            .as_ref()
            .and_then(|a| a.title.as_deref())
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }
}

#[derive(Debug, Deserialize)]
pub struct PlexMetadata {
    #[serde(rename = "grandparentTitle")]
    pub grandparent_title: Option<String>,
    #[serde(rename = "parentTitle")]
    pub parent_title: Option<String>,
    pub title: String,
    #[serde(rename = "titleSort")]
    pub title_sort: Option<String>,
    pub duration: Option<u64>,
}

impl PlexMetadata {
    // Plex occasionally stores the display title blank with the real name in titleSort.
    pub fn effective_title(&self) -> &str {
        if self.title.is_empty() {
            self.title_sort.as_deref().unwrap_or("")
        } else {
            &self.title
        }
    }
}

pub fn parse(payload: &PlexPayload) -> Result<PlayEvent> {
    if payload.event != "media.scrobble" {
        return Err(anyhow!("not a scrobble event: {}", payload.event));
    }
    let meta = payload
        .metadata
        .as_ref()
        .ok_or_else(|| anyhow!("missing Metadata"))?;

    Ok(PlayEvent {
        artist: meta.grandparent_title.clone().unwrap_or_default(),
        album: meta.parent_title.clone(),
        track: meta.effective_title().to_string(),
        duration_secs: meta.duration.map(|ms| ms / 1000),
        played_at: Utc::now(),
        source: Source::Plex,
    })
}

pub fn parse_now_playing(payload: &PlexPayload) -> Result<NowPlayingEvent> {
    if payload.event != "media.play" && payload.event != "media.resume" {
        return Err(anyhow!("not a now-playing event: {}", payload.event));
    }
    let meta = payload
        .metadata
        .as_ref()
        .ok_or_else(|| anyhow!("missing Metadata"))?;

    Ok(NowPlayingEvent {
        artist: meta.grandparent_title.clone().unwrap_or_default(),
        album: meta.parent_title.clone(),
        track: meta.effective_title().to_string(),
        duration_secs: meta.duration.map(|ms| ms / 1000),
        source: Source::Plex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrobble_payload() -> PlexPayload {
        serde_json::from_str(
            r#"{
            "event": "media.scrobble",
            "Metadata": {
                "grandparentTitle": "Radiohead",
                "parentTitle": "OK Computer",
                "title": "Karma Police",
                "duration": 264000
            }
        }"#,
        )
        .unwrap()
    }

    fn account_payload(account: &str) -> PlexPayload {
        serde_json::from_str(&format!(
            r#"{{"event": "media.scrobble", {account} "Metadata": {{"title": "T"}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn account_title_extracted() {
        let p = account_payload(r#""Account": {"id": 1, "title": "PaulG"},"#);
        assert_eq!(p.account_title(), Some("PaulG"));
    }

    #[test]
    fn account_title_none_when_account_missing() {
        assert_eq!(account_payload("").account_title(), None);
    }

    #[test]
    fn account_title_none_when_title_blank() {
        let p = account_payload(r#""Account": {"id": 1, "title": "  "},"#);
        assert_eq!(p.account_title(), None);
    }

    #[test]
    fn parses_scrobble_event() {
        let event = parse(&scrobble_payload()).unwrap();
        assert_eq!(event.artist, "Radiohead");
        assert_eq!(event.album.as_deref(), Some("OK Computer"));
        assert_eq!(event.track, "Karma Police");
        assert_eq!(event.duration_secs, Some(264));
        assert_eq!(event.source, Source::Plex);
    }

    #[test]
    fn rejects_non_scrobble_events() {
        let payload: PlexPayload = serde_json::from_str(
            r#"{
            "event": "media.play",
            "Metadata": { "title": "Track", "grandparentTitle": "Artist" }
        }"#,
        )
        .unwrap();
        assert!(parse(&payload).is_err());
    }

    #[test]
    fn parse_now_playing_accepts_media_play() {
        let payload: PlexPayload = serde_json::from_str(
            r#"{
            "event": "media.play",
            "Metadata": {
                "grandparentTitle": "Radiohead",
                "parentTitle": "OK Computer",
                "title": "Karma Police",
                "duration": 264000
            }
        }"#,
        )
        .unwrap();
        let event = parse_now_playing(&payload).unwrap();
        assert_eq!(event.artist, "Radiohead");
        assert_eq!(event.album.as_deref(), Some("OK Computer"));
        assert_eq!(event.track, "Karma Police");
        assert_eq!(event.duration_secs, Some(264));
        assert_eq!(event.source, Source::Plex);
    }

    #[test]
    fn parse_now_playing_accepts_media_resume() {
        let payload: PlexPayload = serde_json::from_str(
            r#"{
            "event": "media.resume",
            "Metadata": {
                "grandparentTitle": "Portishead",
                "title": "Glory Box"
            }
        }"#,
        )
        .unwrap();
        let event = parse_now_playing(&payload).unwrap();
        assert_eq!(event.artist, "Portishead");
        assert_eq!(event.track, "Glory Box");
        assert_eq!(event.album, None);
        assert_eq!(event.duration_secs, None);
    }

    #[test]
    fn uses_title_sort_when_title_is_blank() {
        // Plex sometimes stores the real track name only in titleSort.
        let payload: PlexPayload = serde_json::from_str(
            r#"{
            "event": "media.play",
            "Metadata": {
                "grandparentTitle": "a‐ha",
                "title": "",
                "titleSort": "Take On Me"
            }
        }"#,
        )
        .unwrap();
        let event = parse_now_playing(&payload).unwrap();
        assert_eq!(event.track, "Take On Me");
    }

    #[test]
    fn parse_now_playing_rejects_non_play_events() {
        let payload: PlexPayload = serde_json::from_str(
            r#"{
            "event": "media.stop",
            "Metadata": { "title": "Track", "grandparentTitle": "Artist" }
        }"#,
        )
        .unwrap();
        assert!(parse_now_playing(&payload).is_err());
    }
}
