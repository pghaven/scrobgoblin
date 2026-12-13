//! Maps each source's identity (Navidrome token, Plex account, Jellyfin user)
//! to a `User` with their own scrobble targets, and validates the config.

use crate::{
    config::{Config, UserConfig},
    targets::{build_targets, ScrobbleTarget},
};
use anyhow::{bail, Result};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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

/// The lookup key for a Plex/Jellyfin user name (and for comparing user
/// names): trimmed and lowercased, or `None` when blank. Used by validation,
/// insertion and lookup alike, so the three can't drift apart.
fn name_key(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_lowercase())
}

/// The lookup key for a Navidrome token: trimmed (case-sensitive), or `None`
/// when blank.
fn token_key(s: &str) -> Option<&str> {
    let t = s.trim();
    (!t.is_empty()).then_some(t)
}

/// Insert `key -> user`, refusing to overwrite another user's entry.
fn insert_unique(
    map: &mut HashMap<String, Arc<User>>,
    key: String,
    user: &Arc<User>,
    field: &str,
) -> Result<()> {
    if let Some(other) = map.get(&key) {
        bail!(
            "users \"{}\" and \"{}\" share the same {field}",
            other.name,
            user.name
        );
    }
    map.insert(key, user.clone());
    Ok(())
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
        // Trimmed like the provided token. A blank value would otherwise
        // match a request with no token at all, so it is refused.
        let legacy_token = match cfg.server.webhook_token.as_deref() {
            Some(t) if t.trim().is_empty() => bail!(
                "server.webhook_token is blank: remove the line to allow all requests, or set a token"
            ),
            Some(t) => Some(t.trim().to_string()),
            None => None,
        };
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
            legacy_token,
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
            if app.forward_now_playing.is_some() {
                bail!("[[users]] is set, so [lastfm] must not contain forward_now_playing: set it in each user's [users.lastfm]");
            }
        }
        if cfg.server.webhook_token.is_some() {
            bail!("[[users]] is set, so server.webhook_token is not used: move its value to your own user's navidrome_token");
        }

        let plex_token_set = has_value(cfg.plex.webhook_token.as_deref());
        let jellyfin_token_set = has_value(cfg.jellyfin.webhook_token.as_deref());

        let mut names: HashSet<String> = HashSet::new();
        let mut tokens: HashMap<String, String> = HashMap::new();
        let mut plex: HashMap<String, String> = HashMap::new();
        let mut jellyfin: HashMap<String, String> = HashMap::new();
        for u in &cfg.users {
            let Some(name_k) = name_key(&u.name) else {
                bail!("a user has an empty name");
            };
            let name = u.name.trim();
            if !names.insert(name_k) {
                bail!("duplicate user name \"{name}\"");
            }
            if u.lastfm.is_some() && cfg.lastfm.is_none() {
                bail!("user \"{name}\" has [users.lastfm] but the top-level [lastfm] section (api_key and shared_secret) is missing");
            }
            if let Some(t) = &u.navidrome_token {
                let Some(k) = token_key(t) else {
                    bail!("user \"{name}\" has an empty navidrome_token");
                };
                claim(&mut tokens, k.to_string(), name, "navidrome_token")?;
            }
            if let Some(p) = &u.plex_user {
                let Some(k) = name_key(p) else {
                    bail!("user \"{name}\" has an empty plex_user");
                };
                if !plex_token_set {
                    bail!("user \"{name}\" sets plex_user, so [plex] webhook_token must be set: Plex plays are attributed by the account name in the webhook, and without a token anyone who can reach this server could send plays as any user");
                }
                claim(&mut plex, k, name, "plex_user")?;
            }
            if let Some(j) = &u.jellyfin_user {
                let Some(k) = name_key(j) else {
                    bail!("user \"{name}\" has an empty jellyfin_user");
                };
                if !jellyfin_token_set {
                    bail!("user \"{name}\" sets jellyfin_user, so [jellyfin] webhook_token must be set: Jellyfin plays are attributed by the User field in the webhook, and without a token anyone who can reach this server could send plays as any user");
                }
                claim(&mut jellyfin, k, name, "jellyfin_user")?;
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
            if uc.navidrome_token.is_none() && uc.plex_user.is_none() && uc.jellyfin_user.is_none()
            {
                eprintln!("[WARN] user \"{}\" has no navidrome_token, plex_user or jellyfin_user, so none of their plays can be matched", user.name);
            }
            if let Some(k) = uc.navidrome_token.as_deref().and_then(token_key) {
                if k.chars().count() < 16 {
                    eprintln!("[WARN] user \"{}\" has a short navidrome_token; use at least 16 random characters (e.g. openssl rand -hex 16)", user.name);
                }
                insert_unique(&mut dir.by_token, k.to_string(), &user, "navidrome_token")?;
            }
            if let Some(k) = uc.plex_user.as_deref().and_then(name_key) {
                insert_unique(&mut dir.by_plex, k, &user, "plex_user")?;
            }
            if let Some(k) = uc.jellyfin_user.as_deref().and_then(name_key) {
                insert_unique(&mut dir.by_jellyfin, k, &user, "jellyfin_user")?;
            }
            dir.users.push(user);
        }
        Ok(dir)
    }

    pub fn by_navidrome_token(&self, provided: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            // With a token set, a match needs a non-blank provided token
            // equal to it; a missing or blank one never matches.
            return match &self.legacy_token {
                None => Some(self.users[0].clone()),
                Some(t) => match provided.and_then(token_key) {
                    Some(p) if !t.is_empty() && p == t => Some(self.users[0].clone()),
                    _ => None,
                },
            };
        }
        self.by_token.get(token_key(provided?)?).cloned()
    }

    pub fn by_plex_user(&self, account_title: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            return Some(self.users[0].clone());
        }
        self.by_plex.get(&name_key(account_title?)?).cloned()
    }

    pub fn by_jellyfin_user(&self, user: Option<&str>) -> Option<Arc<User>> {
        if self.legacy {
            return Some(self.users[0].clone());
        }
        self.by_jellyfin.get(&name_key(user?)?).cloned()
    }

    pub fn users(&self) -> &[Arc<User>] {
        &self.users
    }

    // Only the tests ask; the router never needs to know the mode.
    #[cfg(test)]
    pub fn is_legacy(&self) -> bool {
        self.legacy
    }
}

/// True when `v` is set and not blank after trimming.
fn has_value(v: Option<&str>) -> bool {
    v.is_some_and(|v| !v.trim().is_empty())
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
[plex]
webhook_token = "plex-secret"
[jellyfin]
webhook_token = "jf-secret"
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
        let e = err("[server]\nport = 1\n[plex]\nwebhook_token = \"p\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"1\"\nplex_user = \"Pg\"\n[[users]]\nname = \"b\"\nnavidrome_token = \"2\"\nplex_user = \"pg \"\n");
        assert!(e.contains("share the same plex_user"), "{e}");
    }

    #[test]
    fn rejects_duplicate_jellyfin_user_case_insensitively() {
        let e = err("[server]\nport = 1\n[jellyfin]\nwebhook_token = \"j\"\n[[users]]\nname = \"a\"\nnavidrome_token = \"1\"\njellyfin_user = \"Pg\"\n[[users]]\nname = \"b\"\nnavidrome_token = \"2\"\njellyfin_user = \"pG\"\n");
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

    // ---- F1: Plex/Jellyfin webhook tokens are required in multi-user mode ----

    /// One user with `field = "x"`, plus an optional `[section] webhook_token`.
    fn with_source_token(section: &str, field: &str, token: Option<&str>) -> String {
        let tok = token
            .map(|t| format!("[{section}]\nwebhook_token = \"{t}\"\n"))
            .unwrap_or_default();
        format!("[server]\nport = 1\n{tok}[[users]]\nname = \"a\"\n{field} = \"x\"\n")
    }

    #[test]
    fn plex_user_requires_plex_webhook_token() {
        for token in [None, Some(""), Some("  ")] {
            let e = err(&with_source_token("plex", "plex_user", token));
            assert!(
                e.contains("sets plex_user, so [plex] webhook_token must be set"),
                "{token:?}: {e}"
            );
        }
        assert!(dir(&with_source_token("plex", "plex_user", Some("s"))).is_ok());
    }

    #[test]
    fn jellyfin_user_requires_jellyfin_webhook_token() {
        for token in [None, Some(""), Some("  ")] {
            let e = err(&with_source_token("jellyfin", "jellyfin_user", token));
            assert!(
                e.contains("sets jellyfin_user, so [jellyfin] webhook_token must be set"),
                "{token:?}: {e}"
            );
        }
        assert!(dir(&with_source_token("jellyfin", "jellyfin_user", Some("s"))).is_ok());
    }

    #[test]
    fn source_tokens_stay_optional_in_legacy_mode() {
        let d = dir("[server]\nport = 1\n[plex]\nwebhook_token = \"\"\n").unwrap();
        assert!(d.is_legacy());
    }

    // ---- F2: one key function per identifier ----

    #[test]
    fn key_functions_normalize_consistently() {
        assert_eq!(name_key(" PaulG ").as_deref(), Some("paulg"));
        assert_eq!(name_key("   "), None);
        assert_eq!(token_key(" Tok-A "), Some("Tok-A"));
        assert_eq!(token_key(""), None);
    }

    #[test]
    fn insert_unique_rejects_a_second_owner() {
        let a = Arc::new(User {
            name: "a".into(),
            targets: Vec::new(),
        });
        let b = Arc::new(User {
            name: "b".into(),
            targets: Vec::new(),
        });
        let mut map = HashMap::new();
        insert_unique(&mut map, "k".into(), &a, "plex_user").unwrap();
        let e = insert_unique(&mut map, "k".into(), &b, "plex_user")
            .unwrap_err()
            .to_string();
        assert!(e.contains("plex_user"), "{e}");
        assert_eq!(map["k"].name, "a");
    }

    // ---- F4: validation gaps ----

    #[test]
    fn rejects_blank_plex_user() {
        let e = err("[server]\nport = 1\n[plex]\nwebhook_token = \"p\"\n[[users]]\nname = \"a\"\nplex_user = \"  \"\n");
        assert!(e.contains("user \"a\" has an empty plex_user"), "{e}");
    }

    #[test]
    fn rejects_blank_jellyfin_user() {
        let e = err("[server]\nport = 1\n[jellyfin]\nwebhook_token = \"j\"\n[[users]]\nname = \"a\"\njellyfin_user = \"\"\n");
        assert!(e.contains("user \"a\" has an empty jellyfin_user"), "{e}");
    }

    #[test]
    fn rejects_duplicate_name_case_insensitively() {
        let e = err("[server]\nport = 1\n[[users]]\nname = \"Paul\"\nnavidrome_token = \"a\"\n[[users]]\nname = \" paul \"\nnavidrome_token = \"b\"\n");
        assert!(e.contains("duplicate user name"), "{e}");
    }

    #[test]
    fn rejects_top_level_lastfm_forward_now_playing_with_users() {
        let e = err(&format!("[server]\nport = 1\n{APP}forward_now_playing = false\n[[users]]\nname = \"a\"\nnavidrome_token = \"t\"\n"));
        assert!(
            e.contains("[[users]] is set, so [lastfm] must not contain forward_now_playing: set it in each user's [users.lastfm]"),
            "{e}"
        );
    }

    // ---- F7: legacy token is trimmed like the provided one ----

    #[test]
    fn legacy_webhook_token_is_trimmed() {
        let d = dir("[server]\nport = 1\nwebhook_token = \" x \"\n").unwrap();
        assert!(d.by_navidrome_token(Some("x")).is_some());
    }

    #[test]
    fn legacy_blank_webhook_token_is_a_startup_error() {
        for v in ["", "  "] {
            let e = err(&format!("[server]\nport = 1\nwebhook_token = \"{v}\"\n"));
            assert!(
                e.contains("server.webhook_token is blank: remove the line to allow all requests, or set a token"),
                "{v:?}: {e}"
            );
        }
    }

    // ---- F11: the legacy token check never fails open ----

    /// A legacy directory built directly, bypassing validation, so the
    /// lookup's own guard is tested even for a token validation would refuse.
    fn legacy_with_token(token: &str) -> UserDirectory {
        UserDirectory {
            users: vec![Arc::new(User {
                name: LEGACY_USER_NAME.into(),
                targets: Vec::new(),
            })],
            legacy_token: Some(token.into()),
            legacy: true,
            by_token: HashMap::new(),
            by_plex: HashMap::new(),
            by_jellyfin: HashMap::new(),
        }
    }

    #[test]
    fn legacy_token_set_rejects_missing_or_blank_provided() {
        for token in ["x", ""] {
            let d = legacy_with_token(token);
            for provided in [None, Some(""), Some("  ")] {
                assert!(
                    d.by_navidrome_token(provided).is_none(),
                    "token {token:?}, provided {provided:?}"
                );
            }
        }
        assert!(legacy_with_token("x")
            .by_navidrome_token(Some("x"))
            .is_some());
    }
}
