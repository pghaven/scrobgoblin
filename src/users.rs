//! Maps each source's identity (Navidrome token, Plex account, Jellyfin user)
//! to a `User` with their own scrobble targets, and validates the config.

// Not read until the router is wired to the directory (next task).
#![allow(dead_code)]

use crate::{
    config::{Config, UserConfig},
    targets::{build_targets, ScrobbleTarget},
};
use anyhow::{bail, Result};
use std::{collections::HashMap, sync::Arc};

pub const LEGACY_USER_NAME: &str = "scrobgoblin";

pub struct User {
    pub name: String,
    pub targets: Vec<Arc<dyn ScrobbleTarget>>,
}

pub struct UserDirectory {
    users: Vec<Arc<User>>,
    /// Legacy mode only: the optional `server.webhook_token`.
    legacy_token: Option<String>,
    legacy: bool,
    by_token: HashMap<String, Arc<User>>,
    by_plex: HashMap<String, Arc<User>>,
    by_jellyfin: HashMap<String, Arc<User>>,
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Trimmed, non-empty input, or `None`.
fn clean(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

impl UserDirectory {
    pub fn from_config(cfg: &Config, client: reqwest::Client) -> Result<UserDirectory> {
        if cfg.users.is_empty() {
            Self::legacy(cfg, client)
        } else {
            Self::multi(cfg, client)
        }
    }

    fn legacy(cfg: &Config, client: reqwest::Client) -> Result<UserDirectory> {
        let lastfm = match &cfg.lastfm {
            Some(app) => match app.session_key.as_deref() {
                Some(sk) => Some(app.with_session(sk, app.forward_now_playing)),
                None => bail!(
                    "[lastfm] is missing session_key: add one, or move Last.fm to a [[users]] entry"
                ),
            },
            None => None,
        };
        let targets = build_targets(
            cfg.koito.as_ref(),
            cfg.listenbrainz.as_ref(),
            lastfm.as_ref(),
            client,
        );
        let user = Arc::new(User {
            name: LEGACY_USER_NAME.to_string(),
            targets,
        });
        Ok(UserDirectory {
            users: vec![user],
            legacy_token: cfg.server.webhook_token.clone(),
            legacy: true,
            by_token: HashMap::new(),
            by_plex: HashMap::new(),
            by_jellyfin: HashMap::new(),
        })
    }

    /// Check everything that can be wrong before any target is built.
    fn validate(cfg: &Config) -> Result<()> {
        if cfg.koito.is_some() {
            bail!("[[users]] is set, so the top-level [koito] section is not allowed: move it to a user's [users.koito]");
        }
        if cfg.listenbrainz.is_some() {
            bail!("[[users]] is set, so the top-level [listenbrainz] section is not allowed: move it to a user's [users.listenbrainz]");
        }
        if let Some(app) = &cfg.lastfm {
            if app.session_key.is_some() {
                bail!("[[users]] is set, so [lastfm] must not contain session_key: put it in a user's [users.lastfm]");
            }
        }
        if cfg.server.webhook_token.is_some() {
            bail!("[[users]] is set, so server.webhook_token is not used: move its value to your own user's navidrome_token");
        }

        let mut names: HashMap<String, ()> = HashMap::new();
        let mut tokens: HashMap<String, String> = HashMap::new();
        let mut plex: HashMap<String, String> = HashMap::new();
        let mut jellyfin: HashMap<String, String> = HashMap::new();
        for u in &cfg.users {
            let name = u.name.trim();
            if name.is_empty() {
                bail!("a user has an empty name");
            }
            if names.insert(name.to_string(), ()).is_some() {
                bail!("duplicate user name \"{name}\"");
            }
            if u.lastfm.is_some() && cfg.lastfm.is_none() {
                bail!("user \"{name}\" has [users.lastfm] but the top-level [lastfm] section (api_key and shared_secret) is missing");
            }
            if let Some(t) = &u.navidrome_token {
                let t = t.trim();
                if t.is_empty() {
                    bail!("user \"{name}\" has an empty navidrome_token");
                }
                claim(&mut tokens, t.to_string(), name, "navidrome_token")?;
            }
            if let Some(p) = clean(u.plex_user.as_deref()) {
                claim(&mut plex, p.to_lowercase(), name, "plex_user")?;
            }
            if let Some(j) = clean(u.jellyfin_user.as_deref()) {
                claim(&mut jellyfin, j.to_lowercase(), name, "jellyfin_user")?;
            }
        }
        Ok(())
    }

    fn multi(cfg: &Config, client: reqwest::Client) -> Result<UserDirectory> {
        Self::validate(cfg)?;
        let mut dir = UserDirectory {
            users: Vec::new(),
            legacy_token: None,
            legacy: false,
            by_token: HashMap::new(),
            by_plex: HashMap::new(),
            by_jellyfin: HashMap::new(),
        };
        for uc in &cfg.users {
            let user = Arc::new(build_user(cfg, uc, client.clone()));
            if user.targets.is_empty() {
                eprintln!("[WARN] user \"{}\" has no scrobble targets", user.name);
            }
            if let Some(t) = &uc.navidrome_token {
                dir.by_token.insert(t.trim().to_string(), user.clone());
            }
            if let Some(p) = clean(uc.plex_user.as_deref()) {
                dir.by_plex.insert(p.to_lowercase(), user.clone());
            }
            if let Some(j) = clean(uc.jellyfin_user.as_deref()) {
                dir.by_jellyfin.insert(j.to_lowercase(), user.clone());
            }
            dir.users.push(user);
        }
        Ok(dir)
    }

    pub fn by_navidrome_token(&self, provided: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            return match &self.legacy_token {
                None => Some(self.users[0].clone()),
                Some(t) if provided.unwrap_or("") == t => Some(self.users[0].clone()),
                Some(_) => None,
            };
        }
        self.by_token.get(clean(provided)?).cloned()
    }

    pub fn by_plex_user(&self, account_title: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            return Some(self.users[0].clone());
        }
        self.by_plex.get(&norm(clean(account_title)?)).cloned()
    }

    pub fn by_jellyfin_user(&self, user: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            return Some(self.users[0].clone());
        }
        self.by_jellyfin.get(&norm(clean(user)?)).cloned()
    }

    pub fn users(&self) -> &[Arc<User>] {
        &self.users
    }

    pub fn is_legacy(&self) -> bool {
        self.legacy
    }
}

/// Record that `user` owns `key`; error if another user already does.
fn claim(map: &mut HashMap<String, String>, key: String, user: &str, field: &str) -> Result<()> {
    if let Some(other) = map.insert(key, user.to_string()) {
        bail!("users \"{other}\" and \"{user}\" share the same {field}");
    }
    Ok(())
}

fn build_user(cfg: &Config, uc: &UserConfig, client: reqwest::Client) -> User {
    let lastfm = match (&cfg.lastfm, &uc.lastfm) {
        (Some(app), Some(u)) => Some(app.with_session(&u.session_key, u.forward_now_playing)),
        _ => None,
    };
    User {
        name: uc.name.trim().to_string(),
        targets: build_targets(
            uc.koito.as_ref(),
            uc.listenbrainz.as_ref(),
            lastfm.as_ref(),
            client,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn dir(toml: &str) -> anyhow::Result<UserDirectory> {
        let cfg: Config = toml::from_str(toml).expect("config should parse");
        UserDirectory::from_config(&cfg, reqwest::Client::new())
    }

    fn err(toml: &str) -> String {
        match dir(toml) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.to_string(),
        }
    }

    const APP: &str = "[lastfm]\napi_key = \"k\"\nshared_secret = \"s\"\n";

    fn names(u: &User) -> Vec<&'static str> {
        u.targets.iter().map(|t| t.name()).collect()
    }

    const TWO_USERS: &str = r#"
[server]
port = 1
[lastfm]
api_key = "k"
shared_secret = "s"
[[users]]
name = "paul"
navidrome_token = "tok-paul"
plex_user = "paulg"
jellyfin_user = "paul"
  [users.listenbrainz]
  user_token = "lb"
  [users.lastfm]
  session_key = "sk"
[[users]]
name = "sam"
navidrome_token = "tok-sam"
plex_user = "sam"
jellyfin_user = "sam"
  [users.koito]
  base_url = "http://k"
  api_key = "a"
"#;

    #[test]
    fn legacy_single_user_matches_every_source() {
        let d = dir("[server]\nport = 1\n").unwrap();
        assert!(d.is_legacy());
        assert_eq!(d.by_plex_user(None).unwrap().name, "scrobgoblin");
        assert_eq!(
            d.by_jellyfin_user(Some("anyone")).unwrap().name,
            "scrobgoblin"
        );
        assert_eq!(d.users().len(), 1);
    }

    #[test]
    fn legacy_navidrome_respects_webhook_token() {
        let d = dir("[server]\nport = 1\nwebhook_token = \"x\"\n").unwrap();
        assert!(d.by_navidrome_token(Some("x")).is_some());
        assert!(d.by_navidrome_token(Some("y")).is_none());
        assert!(d.by_navidrome_token(None).is_none());
    }

    #[test]
    fn legacy_navidrome_open_without_webhook_token() {
        let d = dir("[server]\nport = 1\n").unwrap();
        assert!(d.by_navidrome_token(None).is_some());
        assert!(d.by_navidrome_token(Some("whatever")).is_some());
    }

    #[test]
    fn legacy_lastfm_without_session_key_errors() {
        let e = err(&format!("[server]\nport = 1\n{APP}"));
        assert!(e.contains("[lastfm] is missing session_key"), "{e}");
    }

    #[test]
    fn legacy_targets_come_from_top_level_sections() {
        let d = dir(&format!(
            "[server]\nport = 1\n[koito]\nbase_url = \"http://k\"\napi_key = \"a\"\n{APP}session_key = \"sk\"\n"
        ))
        .unwrap();
        assert_eq!(names(&d.users()[0]), ["Koito", "Last.fm"]);
    }

    #[test]
    fn resolves_each_source_to_its_user() {
        let d = dir(TWO_USERS).unwrap();
        assert!(!d.is_legacy());
        assert_eq!(d.by_navidrome_token(Some(" tok-sam ")).unwrap().name, "sam");
        assert_eq!(d.by_plex_user(Some("PAULG")).unwrap().name, "paul");
        assert_eq!(d.by_jellyfin_user(Some("Paul ")).unwrap().name, "paul");
    }

    #[test]
    fn navidrome_token_is_case_sensitive() {
        let d = dir(TWO_USERS).unwrap();
        assert!(d.by_navidrome_token(Some("TOK-SAM")).is_none());
    }

    #[test]
    fn unknown_or_missing_identity_is_none() {
        let d = dir(TWO_USERS).unwrap();
        for v in [Some("nope"), None, Some(""), Some("  ")] {
            assert!(d.by_navidrome_token(v).is_none());
            assert!(d.by_plex_user(v).is_none());
            assert!(d.by_jellyfin_user(v).is_none());
        }
    }

    #[test]
    fn user_targets_are_built_per_user() {
        let d = dir(TWO_USERS).unwrap();
        assert_eq!(names(&d.users()[0]), ["ListenBrainz", "Last.fm"]);
        assert_eq!(names(&d.users()[1]), ["Koito"]);
    }

    #[test]
    fn user_with_no_targets_is_allowed() {
        let d =
            dir("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n").unwrap();
        assert!(names(&d.users()[0]).is_empty());
    }

    #[test]
    fn rejects_top_level_koito_with_users() {
        let e = err("[server]\nport = 1\n[koito]\nbase_url = \"u\"\napi_key = \"a\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n");
        assert!(
            e.contains("top-level [koito] section is not allowed"),
            "{e}"
        );
    }

    #[test]
    fn rejects_top_level_listenbrainz_with_users() {
        let e = err("[server]\nport = 1\n[listenbrainz]\nuser_token = \"a\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n");
        assert!(
            e.contains("top-level [listenbrainz] section is not allowed"),
            "{e}"
        );
    }

    #[test]
    fn rejects_session_key_in_app_lastfm_with_users() {
        let e = err(&format!("[server]\nport = 1\n{APP}session_key = \"sk\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n"));
        assert!(e.contains("[lastfm] must not contain session_key"), "{e}");
    }

    #[test]
    fn rejects_server_webhook_token_with_users() {
        let e = err("[server]\nport = 1\nwebhook_token = \"x\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n");
        assert!(
            e.contains("move its value to your own user's navidrome_token"),
            "{e}"
        );
    }

    #[test]
    fn rejects_user_lastfm_without_app_lastfm() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n[users.lastfm]\nsession_key = \"s\"\n");
        assert!(
            e.contains("has [users.lastfm] but the top-level [lastfm] section"),
            "{e}"
        );
    }

    #[test]
    fn rejects_blank_name() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"  \"\nnavidrome_token = \"t\"\n");
        assert!(e.contains("a user has an empty name"), "{e}");
    }

    #[test]
    fn rejects_duplicate_name() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"paul\"\nnavidrome_token = \"a\"\n[[users]]\nname = \"paul\"\nnavidrome_token = \"b\"\n");
        assert!(e.contains("duplicate user name \"paul\""), "{e}");
    }

    #[test]
    fn rejects_duplicate_navidrome_token() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n[[users]]\nname = \"b\"\nnavidrome_token = \"t\"\n");
        assert!(e.contains("share the same navidrome_token"), "{e}");
    }

    #[test]
    fn rejects_duplicate_plex_user_case_insensitively() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"1\"\nplex_user = \"Pg\"\n[[users]]\nname = \"b\"\nnavidrome_token = \"2\"\nplex_user = \"pg \"\n");
        assert!(e.contains("share the same plex_user"), "{e}");
    }

    #[test]
    fn rejects_duplicate_jellyfin_user_case_insensitively() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"1\"\njellyfin_user = \"Pg\"\n[[users]]\nname = \"b\"\nnavidrome_token = \"2\"\njellyfin_user = \"pG\"\n");
        assert!(e.contains("share the same jellyfin_user"), "{e}");
    }

    #[test]
    fn rejects_empty_navidrome_token() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"a\"\nnavidrome_token = \"\"\n");
        assert!(e.contains("has an empty navidrome_token"), "{e}");
    }

    #[test]
    fn rejects_unknown_key_in_user_lastfm() {
        let e = toml::from_str::<Config>(
            "[server]\nport = 1\n[[users]]\nname = \"a\"\n[users.lastfm]\nsession_key = \"s\"\napi_key = \"oops\"\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("api_key"), "{e}");
    }
}
