use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    #[serde(default)]
    pub plex: PlexConfig,
    #[serde(default)]
    pub jellyfin: JellyfinConfig,
    #[serde(default)]
    pub koito: Option<KoitoConfig>,
    #[serde(default)]
    pub listenbrainz: Option<ListenBrainzConfig>,
    #[serde(default)]
    pub lastfm: Option<LastFmAppConfig>,
    #[serde(default)]
    #[allow(dead_code)] // read by the UserDirectory in a later task
    pub users: Vec<UserConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    pub port: u16,
    /// If set, all Navidrome/ListenBrainz requests must present
    /// `Authorization: Token <webhook_token>`. Leave unset for
    /// internal-only deployments where the port is never exposed externally.
    pub webhook_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct PlexConfig {
    pub webhook_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct JellyfinConfig {
    pub webhook_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KoitoConfig {
    pub base_url: String,
    pub api_key: String,
    pub forward_now_playing: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ListenBrainzConfig {
    pub user_token: String,
    pub forward_now_playing: Option<bool>,
}

/// The `[lastfm]` section: app credentials, plus an optional legacy
/// single-user session key.
#[derive(Debug, Clone, Deserialize)]
pub struct LastFmAppConfig {
    pub api_key: String,
    pub shared_secret: String,
    pub session_key: Option<String>,
    pub forward_now_playing: Option<bool>,
}

impl LastFmAppConfig {
    /// Combine the app credentials with one user's session key.
    pub fn with_session(
        &self,
        session_key: &str,
        forward_now_playing: Option<bool>,
    ) -> LastFmConfig {
        LastFmConfig {
            api_key: self.api_key.clone(),
            shared_secret: self.shared_secret.clone(),
            session_key: session_key.to_string(),
            forward_now_playing,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
// Not read until the UserDirectory lands (later task).
#[allow(dead_code)]
#[serde(deny_unknown_fields)]
pub struct UserConfig {
    pub name: String,
    pub navidrome_token: Option<String>,
    pub plex_user: Option<String>,
    pub jellyfin_user: Option<String>,
    pub koito: Option<KoitoConfig>,
    pub listenbrainz: Option<ListenBrainzConfig>,
    pub lastfm: Option<UserLastFmConfig>,
}

#[derive(Debug, Clone, Deserialize)]
// Not read until the UserDirectory lands (later task).
#[allow(dead_code)]
#[serde(deny_unknown_fields)]
pub struct UserLastFmConfig {
    pub session_key: String,
    pub forward_now_playing: Option<bool>,
}

/// A target's resolved runtime config (app credentials + a session key).
#[derive(Debug, Clone, Deserialize)]
pub struct LastFmConfig {
    pub api_key: String,
    pub shared_secret: String,
    pub session_key: String,
    pub forward_now_playing: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_config() {
        let toml = r#"
[server]
port = 4567

[koito]
base_url = "http://koito.example.com"
api_key = "koito-key"

[listenbrainz]
user_token = "lb-token"

[lastfm]
api_key = "lfm-key"
shared_secret = "lfm-secret"
session_key = "lfm-session"
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert_eq!(cfg.server.port, 4567);
        assert_eq!(cfg.koito.unwrap().base_url, "http://koito.example.com");
        assert_eq!(cfg.listenbrainz.unwrap().user_token, "lb-token");
        assert_eq!(cfg.lastfm.unwrap().api_key, "lfm-key");
    }

    #[test]
    fn parses_multi_user_config() {
        let cfg: Config = toml::from_str(
            r#"
[server]
port = 4567
[lastfm]
api_key = "app-key"
shared_secret = "app-secret"
[[users]]
name = "paul"
navidrome_token = "tok-paul"
plex_user = "paulg"
jellyfin_user = "paul"
  [users.listenbrainz]
  user_token = "lb-paul"
  [users.lastfm]
  session_key = "sk-paul"
[[users]]
name = "sam"
navidrome_token = "tok-sam"
"#,
        )
        .expect("should parse");
        assert_eq!(cfg.users.len(), 2);
        assert_eq!(cfg.users[0].plex_user.as_deref(), Some("paulg"));
        assert_eq!(cfg.users[0].lastfm.as_ref().unwrap().session_key, "sk-paul");
        assert!(cfg.users[1].koito.is_none());
        assert!(cfg.lastfm.unwrap().session_key.is_none());
    }

    #[test]
    fn legacy_config_has_no_users() {
        let cfg: Config = toml::from_str(
            r#"
[server]
port = 4567

[lastfm]
api_key = "lfm-key"
shared_secret = "lfm-secret"
session_key = "lfm-session"
"#,
        )
        .expect("should parse");
        assert!(cfg.users.is_empty());
        assert_eq!(
            cfg.lastfm.unwrap().session_key.as_deref(),
            Some("lfm-session")
        );
    }

    #[test]
    fn rejects_unknown_key_in_user() {
        let err = toml::from_str::<Config>(
            r#"
[server]
port = 4567
[[users]]
name = "paul"
plex_users = "paulg"
"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("plex_users"));
    }

    #[test]
    fn with_session_combines_app_and_user_credentials() {
        let app = LastFmAppConfig {
            api_key: "a".into(),
            shared_secret: "s".into(),
            session_key: None,
            forward_now_playing: None,
        };
        let c = app.with_session("sk", Some(false));
        assert_eq!(
            (
                c.api_key.as_str(),
                c.shared_secret.as_str(),
                c.session_key.as_str(),
                c.forward_now_playing
            ),
            ("a", "s", "sk", Some(false))
        );
    }

    #[test]
    fn parses_forward_now_playing_flags() {
        let toml = r#"
[server]
port = 4567

[koito]
base_url = "http://koito.example.com"
api_key = "koito-key"
forward_now_playing = true

[listenbrainz]
user_token = "lb-token"
forward_now_playing = false

[lastfm]
api_key = "lfm-key"
shared_secret = "lfm-secret"
session_key = "lfm-session"
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert_eq!(cfg.koito.unwrap().forward_now_playing, Some(true));
        assert_eq!(cfg.listenbrainz.unwrap().forward_now_playing, Some(false));
        assert_eq!(cfg.lastfm.unwrap().forward_now_playing, None); // omitted → None
    }

    #[test]
    fn parses_plex_and_jellyfin_auth_config() {
        let toml = r#"
[server]
port = 4567

[plex]
webhook_token = "plex-secret"

[jellyfin]
webhook_token = "jf-secret"

[koito]
base_url = "http://koito.example.com"
api_key = "koito-key"

[listenbrainz]
user_token = "lb-token"

[lastfm]
api_key = "lfm-key"
shared_secret = "lfm-secret"
session_key = "lfm-session"
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert_eq!(cfg.plex.webhook_token.as_deref(), Some("plex-secret"));
        assert_eq!(cfg.jellyfin.webhook_token.as_deref(), Some("jf-secret"));
    }

    #[test]
    fn plex_and_jellyfin_default_to_no_token_when_section_absent() {
        let toml = r#"
[server]
port = 4567

[koito]
base_url = "http://koito.example.com"
api_key = "koito-key"

[listenbrainz]
user_token = "lb-token"

[lastfm]
api_key = "lfm-key"
shared_secret = "lfm-secret"
session_key = "lfm-session"
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert!(cfg.plex.webhook_token.is_none());
        assert!(cfg.jellyfin.webhook_token.is_none());
    }

    #[test]
    fn target_sections_are_all_optional() {
        let toml = r#"
[server]
port = 4567
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert!(cfg.koito.is_none());
        assert!(cfg.listenbrainz.is_none());
        assert!(cfg.lastfm.is_none());
    }

    #[test]
    fn partial_target_configuration_parses() {
        let toml = r#"
[server]
port = 4567

[koito]
base_url = "http://koito.example.com"
api_key = "koito-key"

[listenbrainz]
user_token = "lb-token"
"#;
        let cfg: Config = toml::from_str(toml).expect("should parse");
        assert!(cfg.koito.is_some());
        assert!(cfg.listenbrainz.is_some());
        assert!(cfg.lastfm.is_none());
    }
}
