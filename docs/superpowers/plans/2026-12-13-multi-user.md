# Multi-User Support Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Attribute every play to a configured user and fan it out only to that user's own targets, with a `lastfm-auth` subcommand for obtaining per-user Last.fm session keys.

**Architecture:** A `[[users]]` array in `config.toml` describes each user's source identifiers and target credentials. At startup a `UserDirectory` (new `src/users.rs`) validates the config, builds each user's targets, and exposes one lookup per source. Router handlers resolve the user, then call the existing `fan_out` / `fan_out_now_playing` with that user. With no `[[users]]`, one implicit user preserves today's behavior exactly.

**Tech Stack:** Rust 2021, axum 0.8, tokio, reqwest, serde/toml, mockito (tests). No new crates.

**Spec:** `docs/superpowers/specs/2026-12-13-multi-user-design.md`

## Global Constraints

- No new crates in `[dependencies]` (dev-dependencies unchanged too).
- Existing single-user `config.toml` files must parse and behave exactly as today.
- In multi-user mode an unidentified play is never sent to any user.
- The implicit legacy user is named `scrobgoblin` (this is what `validate-token` returns in legacy mode).
- Plex and Jellyfin user matching is case-insensitive with surrounding whitespace trimmed. `navidrome_token` matching is exact after trimming.
- Every task ends green on all four CI gates: `cargo build`, `cargo test`, `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`.
- Push to Forgejo with plain `git push`; never `gh`.

## Review Focus

1. **Plex event with no `Account`, or an empty `title`, in multi-user mode:** dropped with `[SKIP]`, 200, no panic. Test in Task 4.
2. **Jellyfin template not yet updated (no `User` field) in multi-user mode:** every play is skipped, and the log line says exactly how to fix the template. Test in Task 4.
3. **Navidrome request with no `Authorization` header, or `Token` with stray whitespace:** a missing header gives 401; padded tokens still match. Tests in Tasks 3 and 4.
4. **Misspelled key inside a `[[users]]` entry (e.g. `plex_users`):** startup fails instead of silently ignoring it, since a silently ignored identifier drops that user's plays. `deny_unknown_fields` plus a test in Task 1.
5. **Legacy `[lastfm]` without `session_key`:** a clear startup error instead of a target that fails on every scrobble. Test in Task 3.

---

### Task 1: Config schema for users

**Files:**
- Modify: `src/config.rs`
- Modify: `src/targets/mod.rs` (`build_targets` signature and its tests)
- Modify: `src/main.rs`, `src/router.rs` (test helpers only: adapt to new types)

**Interfaces:**
- Produces (in `src/config.rs`, all `#[derive(Debug, Clone, Deserialize)]`):
  - `Config` gains `#[serde(default)] pub users: Vec<UserConfig>`. `Config.lastfm` changes to `Option<LastFmAppConfig>`.
  - `pub struct LastFmAppConfig { pub api_key: String, pub shared_secret: String, pub session_key: Option<String>, pub forward_now_playing: Option<bool> }`
  - `impl LastFmAppConfig { pub fn with_session(&self, session_key: &str, forward_now_playing: Option<bool>) -> LastFmConfig }`
  - `#[serde(deny_unknown_fields)] pub struct UserConfig { pub name: String, pub navidrome_token: Option<String>, pub plex_user: Option<String>, pub jellyfin_user: Option<String>, pub koito: Option<KoitoConfig>, pub listenbrainz: Option<ListenBrainzConfig>, pub lastfm: Option<UserLastFmConfig> }`
  - `#[serde(deny_unknown_fields)] pub struct UserLastFmConfig { pub session_key: String, pub forward_now_playing: Option<bool> }`
  - `LastFmConfig` is unchanged; it is now the target's resolved runtime config, built via `with_session`.
- Produces (in `src/targets/mod.rs`): `pub fn build_targets(koito: Option<&KoitoConfig>, listenbrainz: Option<&ListenBrainzConfig>, lastfm: Option<&LastFmConfig>, client: reqwest::Client) -> Vec<Arc<dyn ScrobbleTarget>>`, with the same order as today: Koito, ListenBrainz, Last.fm.

- [ ] **Step 1: Write the failing tests in `src/config.rs`**

```rust
#[test]
fn parses_multi_user_config() {
    let cfg: Config = toml::from_str(r#"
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
"#).expect("should parse");
    assert_eq!(cfg.users.len(), 2);
    assert_eq!(cfg.users[0].plex_user.as_deref(), Some("paulg"));
    assert_eq!(cfg.users[0].lastfm.as_ref().unwrap().session_key, "sk-paul");
    assert!(cfg.users[1].koito.is_none());
    assert!(cfg.lastfm.unwrap().session_key.is_none());
}

#[test]
fn legacy_config_has_no_users() {
    // reuse the body of parses_valid_config
    assert!(cfg.users.is_empty());
    assert_eq!(cfg.lastfm.unwrap().session_key.as_deref(), Some("lfm-session"));
}

#[test]
fn rejects_unknown_key_in_user() {
    let err = toml::from_str::<Config>(r#"
[server]
port = 4567
[[users]]
name = "paul"
plex_users = "paulg"
"#).unwrap_err();
    assert!(err.to_string().contains("plex_users"));
}

#[test]
fn with_session_combines_app_and_user_credentials() {
    let app = LastFmAppConfig { api_key: "a".into(), shared_secret: "s".into(), session_key: None, forward_now_playing: None };
    let c = app.with_session("sk", Some(false));
    assert_eq!((c.api_key.as_str(), c.shared_secret.as_str(), c.session_key.as_str(), c.forward_now_playing), ("a", "s", "sk", Some(false)));
}
```

Update the existing `parses_valid_config` assertions to the new `lastfm` type (`api_key` is still `"lfm-key"`).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test config::`
Expected: compile errors (`users`, `LastFmAppConfig`, `with_session` not found).

- [ ] **Step 3: Implement the config types above, and change `build_targets` to the new signature**

In `main.rs`, the temporary call is `build_targets(cfg.koito.as_ref(), cfg.listenbrainz.as_ref(), legacy_lastfm.as_ref(), client)`, where `legacy_lastfm` comes from `with_session` when `session_key` is `Some`. Task 4 replaces this. Update the `build_targets` tests in `src/targets/mod.rs` and the router test helpers to construct the new types.

- [ ] **Step 4: Run all tests and gates**

Run: `cargo test && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs src/targets/mod.rs src/main.rs src/router.rs
git commit -m "feat(config): add [[users]] schema and split Last.fm app/user credentials"
```

---

### Task 2: User fields in Plex and Jellyfin payloads

**Files:**
- Modify: `src/sources/plex.rs`, `src/sources/jellyfin.rs`

**Interfaces:**
- Produces:
  - `PlexPayload` gains `#[serde(rename = "Account")] pub account: Option<PlexAccount>`, plus `#[derive(Debug, Deserialize)] pub struct PlexAccount { pub title: Option<String> }`.
  - `impl PlexPayload { pub fn account_title(&self) -> Option<&str> }` returns `None` for a missing account, a missing title, or a blank title.
  - `JellyfinPayload` gains `#[serde(rename = "User")] pub user: Option<String>`.

- [ ] **Step 1: Write the failing tests**

Plex: `account_title_extracted` (payload with `"Account": {"id": 1, "title": "PaulG"}` gives `Some("PaulG")`), `account_title_none_when_account_missing`, and `account_title_none_when_title_blank` (`"title": "  "`).
Jellyfin: `parses_user_field` (`"User": "sam"` gives `Some("sam")`) and `user_field_optional` (an existing fixture parses with `user == None`).

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test sources::`
Expected: compile errors (`account_title`, `user` not found).

- [ ] **Step 3: Add the fields and `account_title`**

- [ ] **Step 4: Run tests and gates**

Run: `cargo test && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/sources/plex.rs src/sources/jellyfin.rs
git commit -m "feat(sources): parse Plex Account.title and Jellyfin User"
```

---

### Task 3: `UserDirectory` with startup validation

**Files:**
- Create: `src/users.rs` (add `mod users;` to `src/main.rs`)

**Interfaces:**
- Consumes: `Config`, `UserConfig`, `LastFmAppConfig::with_session` (Task 1), and `build_targets(koito, listenbrainz, lastfm, client)` (Task 1).
- Produces:
  - `pub const LEGACY_USER_NAME: &str = "scrobgoblin";`
  - `pub struct User { pub name: String, pub targets: Vec<Arc<dyn ScrobbleTarget>> }`
  - `pub struct UserDirectory`. Its internals are the builder's choice (e.g. three `HashMap<String, Arc<User>>` plus the legacy `server.webhook_token`).
  - `impl UserDirectory`:
    - `pub fn from_config(cfg: &Config, client: reqwest::Client) -> anyhow::Result<UserDirectory>`
    - `pub fn by_navidrome_token(&self, provided: Option<&str>) -> Option<Arc<User>>`
    - `pub fn by_plex_user(&self, account_title: Option<&str>) -> Option<Arc<User>>`
    - `pub fn by_jellyfin_user(&self, user: Option<&str>) -> Option<Arc<User>>`
    - `pub fn users(&self) -> &[Arc<User>]`
    - `pub fn is_legacy(&self) -> bool`

**Behavior:**
- **Legacy mode (no `[[users]]`):** there is one user named `LEGACY_USER_NAME`, whose targets come from the top-level sections.
  - `by_navidrome_token` keeps today's `authorized` semantics. If `server.webhook_token` is `None`, any request matches. If it is `Some(t)`, the request matches only when the provided token, or `""` when missing, equals `t`.
  - `by_plex_user` and `by_jellyfin_user` always return the implicit user.
- **Multi-user mode:**
  - Lookups normalize their input: trim it, and also lowercase it for Plex and Jellyfin.
  - `None` or blank input returns `None`.

**Validation errors.** Tests assert these exact substrings:

| Condition | Error contains |
|---|---|
| legacy `[lastfm]` without `session_key` | `[lastfm] is missing session_key` |
| users + top-level `[koito]` | `top-level [koito] section is not allowed` |
| users + top-level `[listenbrainz]` | `top-level [listenbrainz] section is not allowed` |
| users + `[lastfm].session_key` | `[lastfm] must not contain session_key` |
| users + `server.webhook_token` | `move its value to your own user's navidrome_token` |
| user has `[users.lastfm]`, no top-level `[lastfm]` | `has [users.lastfm] but the top-level [lastfm] section` |
| blank `name` | `a user has an empty name` |
| duplicate name | `duplicate user name "paul"` |
| duplicate token / plex / jellyfin (case-insensitive for the last two) | `share the same navidrome_token` / `plex_user` / `jellyfin_user` |
| `navidrome_token = ""` | `has an empty navidrome_token` |

Full messages follow the spec's wording, e.g. `[[users]] is set, so server.webhook_token is not used: move its value to your own user's navidrome_token`. A user with zero targets is allowed: log `[WARN] user "<name>" has no scrobble targets` and continue.

- [ ] **Step 1: Write the failing tests in `src/users.rs`**

Use a `fn dir(toml: &str) -> anyhow::Result<UserDirectory>` helper that parses and calls `from_config` with `reqwest::Client::new()`. Write these tests:
- `legacy_single_user_matches_every_source`: `by_plex_user(None)` and `by_jellyfin_user(Some("anyone"))` both return the user named `scrobgoblin`.
- `legacy_navidrome_respects_webhook_token`: with `webhook_token = "x"`, `Some("x")` gives `Some`, `Some("y")` gives `None`, and `None` gives `None`.
- `legacy_navidrome_open_without_webhook_token`: `None` gives `Some`.
- `legacy_lastfm_without_session_key_errors`.
- `resolves_each_source_to_its_user`: two users. `by_navidrome_token(Some(" tok-sam "))` returns `sam`. `by_plex_user(Some("PAULG"))` returns `paul`. `by_jellyfin_user(Some("Paul "))` returns `paul`.
- `unknown_or_missing_identity_is_none`: `Some("nope")`, `None`, and `Some("")` give `None` for all three lookups.
- `user_targets_are_built_per_user`: paul with ListenBrainz and Last.fm has target names `["ListenBrainz", "Last.fm"]`; sam with Koito only has `["Koito"]`.
- `user_with_no_targets_is_allowed`.
- One test per row of the validation table, each asserting `err.to_string().contains(<substring>)`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test users::`
Expected: compile error (`UserDirectory` not found).

- [ ] **Step 3: Implement `src/users.rs`**

Validate everything before building any target, so error tests don't depend on the order targets are built in.

- [ ] **Step 4: Run tests and gates**

Run: `cargo test && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`
Expected: all pass. A `dead_code` warning on `UserDirectory` is expected until Task 4; allow it with `#[allow(dead_code)]` on the module, and remove that in Task 4.

- [ ] **Step 5: Commit**

```bash
git add src/users.rs src/main.rs
git commit -m "feat(users): UserDirectory with per-user targets and startup validation"
```

---

### Task 4: Route plays to the resolved user

**Files:**
- Modify: `src/targets/mod.rs` (`ScrobbleTarget::submit_with_retry`, `retry_log`, `dispatch`, `fan_out`, `fan_out_now_playing`, tests)
- Modify: `src/router.rs` (`AppState`, all handlers, tests)
- Modify: `src/main.rs` (startup)

**Interfaces:**
- Consumes: `UserDirectory`, `User`, `LEGACY_USER_NAME` (Task 3); `PlexPayload::account_title`, `JellyfinPayload.user` (Task 2).
- Produces:
  - `async fn submit_with_retry(&self, user: &str, event: &PlayEvent)` (trait default; the signature gains `user`).
  - `pub async fn fan_out(user: Arc<User>, event: PlayEvent)`
  - `pub async fn fan_out_now_playing(user: Arc<User>, event: NowPlayingEvent)`
  - `pub struct AppState { pub cfg: Arc<Config>, pub users: Arc<UserDirectory> }`
  - `build_targets` is now called only from `users.rs`.

**Log formats** (the user name goes right after the arrow segment):
- `[OK] {source} → {target} | {user} | {artist} - {track}`
- `[FAIL] {source} → {target} | {user} | {artist} - {track} | attempt n/3 | {err}[ | retrying in Ns]`
- `[NOW-FAIL] {source} → {target} | {user} | {err}`
- Router `[REQ]` lines gain ` | {user}` at the end.
- `[SKIP] plex: unknown user "<title>"` and `[SKIP] jellyfin: unknown user "<name>"`
- `[SKIP] plex: event has no Account title`
- `[SKIP] jellyfin: webhook has no User field — add "User": "{{NotificationUsername}}" to the webhook template`

**Handler behavior:**
- **`validate_token_handler` and `navidrome_handler`:**
  - Extract the token with `fn navidrome_token(headers: &HeaderMap) -> Option<&str>`, which strips the `Token ` prefix and trims.
  - Resolve with `by_navidrome_token`.
  - If no user matches, return 401 with today's bodies.
  - `validate-token` returns `"user_name": user.name`.
  - Remove `authorized`.
- **`plex_handler` and `jellyfin_handler`:**
  - The source token check is unchanged.
  - Resolve the user only for events that would fan out (`media.play`/`media.resume`/`media.scrobble`; `PlaybackStart`/`PlaybackStop` after parse succeeds and the threshold passes).
  - If no user matches, log `[SKIP]` and return 200 without fan-out.
  - Other events return 200 as today, without resolving.
- **`main.rs`:**
  - Replace target building with `UserDirectory::from_config`. On `Err`, print `[ERROR] invalid config.toml: {e}` and exit with status 1.
  - Then log one line per user: `User {name}: {targets joined by ", "}`, or `[WARN] No scrobble targets configured` if no user has any targets.

- [ ] **Step 1: Write the failing router tests**

Build a multi-user app from TOML, where each user has a `[users.koito]` with `base_url = server.url()`, a distinct `api_key`, and `forward_now_playing = true`. Assert on mockito mocks matched on `Authorization: Token koito-paul` / `koito-sam`. Because fan-out is spawned, add `async fn wait_until_matched(m: &mockito::Mock)`, which polls `m.matched()` for up to 2 s. For "no fan-out" tests, use `.expect(0)`, sleep 300 ms, then `assert()`.

Tests:
- `navidrome_scrobble_goes_only_to_token_owner`: `Token tok-sam`. Sam's mock is hit once; paul's 0.
- `navidrome_unknown_token_401` and `navidrome_missing_header_401`: multi-user mode.
- `navidrome_token_with_padding_matches`: `Authorization: Token  tok-sam ` gives 200.
- `validate_token_returns_user_name`: body `user_name == "sam"`.
- `validate_token_legacy_returns_scrobgoblin`.
- `plex_scrobble_routes_by_account_title_case_insensitive`: `"Account": {"title": "PAULG"}` reaches paul.
- `plex_unknown_account_200_no_fanout` and `plex_missing_account_200_no_fanout`.
- `jellyfin_scrobble_routes_by_user`: `"User": "Sam"` reaches sam.
- `jellyfin_missing_user_200_no_fanout`.
- `legacy_plex_scrobble_reaches_single_user`: legacy config with top-level `[koito]` pointing at mockito; no `Account` in the payload; mock hit once.

Update the existing router tests' helpers to build `AppState { cfg, users }` via `UserDirectory::from_config`. Update the `src/targets/mod.rs` tests to call `fan_out(Arc::new(User { name: "t".into(), targets }), event)`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test router::`
Expected: compile errors (`AppState.users`, new `fan_out` signature).

- [ ] **Step 3: Implement the changes above in `targets/mod.rs`, `router.rs`, `main.rs`, and remove Task 3's `#[allow(dead_code)]`**

- [ ] **Step 4: Run tests and gates**

Run: `cargo test && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`
Expected: all pass, including every pre-existing test.

- [ ] **Step 5: Commit**

```bash
git add src/targets/mod.rs src/router.rs src/main.rs src/users.rs
git commit -m "feat: route each play to the resolved user's targets"
```

---

### Task 5: `scrobgoblin lastfm-auth` subcommand

**Files:**
- Create: `src/lastfm_auth.rs` (add `mod lastfm_auth;` to `src/main.rs`)
- Modify: `src/main.rs` (argument dispatch)

**Interfaces:**
- Consumes: `targets::lastfm::build_signature(&BTreeMap<String, String>, &str) -> String`; `Config.lastfm: Option<LastFmAppConfig>` (Task 1).
- Produces:
  - `pub async fn get_token(base_url: &str, api_key: &str, shared_secret: &str, client: &reqwest::Client) -> anyhow::Result<String>`
  - `pub async fn get_session(base_url: &str, api_key: &str, shared_secret: &str, token: &str, client: &reqwest::Client) -> anyhow::Result<(String, String)>`, returning `(username, session_key)`
  - `pub fn auth_url(api_key: &str, token: &str) -> String`, returning `https://www.last.fm/api/auth/?api_key={api_key}&token={token}`
  - `pub fn session_snippet(username: &str, session_key: &str) -> String`
  - `pub async fn run(cfg: &Config) -> anyhow::Result<()>`

**Protocol:**
- Both calls are form POSTs to `{base_url}/2.0/`, following `submit_to`'s structure in `src/targets/lastfm.rs`.
- The signed params are `{method, api_key}`, plus `token` for `auth.getSession`. Then `format=json` is added after signing.
- Responses:
  - `auth.getToken` returns `{"token": "..."}`.
  - `auth.getSession` returns `{"session": {"name": "...", "key": "..."}}`.
  - Any body with an `"error"` field, or a non-2xx status, is an `Err` containing Last.fm's `message`.

**`run` flow:**
1. If `cfg.lastfm` is missing, return an error containing `lastfm-auth needs a top-level [lastfm] section with api_key and shared_secret`.
2. Get a token and print the auth URL, with `Open this URL, approve access, then press Enter:`.
3. Read a line from stdin.
4. Get the session and print `session_snippet`.

**`session_snippet` output** (exact):
```
# Last.fm user: {username}
[users.lastfm]
session_key = "{session_key}"
```

**`main.rs` arguments:**
- No arguments: serve as today.
- `lastfm-auth`: read `config.toml`, call `lastfm_auth::run`, and exit.
- Anything else: print `Usage: scrobgoblin [lastfm-auth]` to stderr and exit with status 2.
- `lastfm-auth` does **not** build a `UserDirectory`, so it works before any user has a session key.

- [ ] **Step 1: Write the failing tests (mockito)**

- `get_token_signs_request_and_returns_token`: the mock matches the form body containing `method=auth.getToken` and `api_sig=<build_signature({api_key, method}, secret)>`, and responds `{"token":"tok123"}`. Assert `Ok("tok123")`.
- `get_session_returns_name_and_key`: responds `{"session":{"name":"paulg","key":"sk1","subscriber":0}}`. Assert `("paulg", "sk1")`.
- `get_session_unauthorized_token_errors`: HTTP 403 with body `{"error":14,"message":"This token has not been authorized"}`. The error string contains `not been authorized`.
- `auth_url_format` and `session_snippet_format`: exact strings as above.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test lastfm_auth::`
Expected: compile error (module not found).

- [ ] **Step 3: Implement `src/lastfm_auth.rs` and the argument dispatch**

- [ ] **Step 4: Run tests and gates**

Run: `cargo test && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`
Expected: all pass.

- [ ] **Step 5: Manual check against real Last.fm**

Run: `cargo run -- lastfm-auth` with the repo-root `config.toml` (top-level `[lastfm]` present).
Expected: a last.fm auth URL is printed. After you approve it in a browser and press Enter, a snippet appears with your Last.fm username. Don't paste the key anywhere yet.

- [ ] **Step 6: Commit**

```bash
git add src/lastfm_auth.rs src/main.rs
git commit -m "feat: lastfm-auth subcommand to obtain per-user session keys"
```

---

### Task 6: Documentation

**Files:**
- Modify: `config.toml.example`, `README.md`, `CLAUDE.md`, `HANDOFF.md`, `ROADMAP.md`

- [ ] **Step 1: `config.toml.example`**

Lead with the multi-user example from the spec's Configuration section. Keep a commented legacy single-user block below it. Replace the stale "same value as ND_LISTENBRAINZ_APIKEY" comment: in legacy mode, `server.webhook_token` is the token entered in Navidrome → Personal → ListenBrainz.

- [ ] **Step 2: `README.md`**

Add a "Multiple users" section covering:
- generating a `navidrome_token` (`openssl rand -hex 16`) that each person enters in their Navidrome profile;
- Plex matching on `Account.title`;
- the Jellyfin template line `"User": "{{NotificationUsername}}",`;
- `lastfm-auth`, including the Docker form `docker exec -it scrobgoblin sh -c 'cd /conf && /app/scrobgoblin lastfm-auth'`;
- unknown users being dropped (with the `[SKIP]` log lines);
- migrating from single-user: reuse the existing `webhook_token` as your own `navidrome_token`, then delete `server.webhook_token`.

Also add `User` to the README's Jellyfin template.

- [ ] **Step 3: `CLAUDE.md`**

Update the Architecture section to show user resolution between parser and fan-out, with `UserDirectory` in `src/users.rs` and `lastfm_auth.rs`. Add the `User` line to the Jellyfin template, and add a Key Patterns bullet on per-user resolution and legacy mode.

- [ ] **Step 4: `HANDOFF.md` and `ROADMAP.md`**

Add a session entry for multi-user support and a roadmap "Done" entry. Mark both "pending production verification" until Task 7.

- [ ] **Step 5: Commit**

```bash
git add config.toml.example README.md CLAUDE.md HANDOFF.md ROADMAP.md
git commit -m "docs: multi-user setup, lastfm-auth, and migration guide"
```

---

### Task 7: Rollout on Paul's server (manual, with Paul)

This task gates go-live, per the spec's Rollout section. Its log lines also produce the real Plex and Jellyfin payload check.

- [ ] **Step 1:** Push to Forgejo (`git push`), then rebuild and restart the `scrobgoblin` container the usual way.
- [ ] **Step 2:** Edit `conf/config.toml` to multi-user with **only Paul**:
  - `navidrome_token` is the current `server.webhook_token` value; delete `server.webhook_token`.
  - Move `[koito]`/`[listenbrainz]` into `[users.*]`, and move `session_key` into `[users.lastfm]`.
  - Set `plex_user`/`jellyfin_user`.
  - Add `"User": "{{NotificationUsername}}",` to the Jellyfin template XML.
  - Restart.
  - Expected: startup prints `User paul: Koito, ListenBrainz, Last.fm`.
- [ ] **Step 3:** Play one track as Paul on each of Navidrome, Plex and Jellyfin. Expected: `[OK] … | paul | …` for every target, and nothing changes in Navidrome's ListenBrainz link.
- [ ] **Step 4:** Have a family member play a track on Plex and on Jellyfin. Expected: `[SKIP] plex: unknown user "<their title>"` and the matching Jellyfin line. These logs confirm the real Plex `Account.title` and Jellyfin `User` values for a non-owner, and nothing reached Paul's accounts. Also confirm that no Plex shared friend's username equals a configured `plex_user` that is really a managed/Home user's display name: matching uses `Account.title`, so such a collision would attribute the friend's plays to the family member.
- [ ] **Step 5:** Add each family member's `[[users]]` entry using those exact names, plus a generated `navidrome_token` and their target credentials (Last.fm via `lastfm-auth`). Restart, then repeat Step 4. Expected: `[OK] … | <their name> | …`.
- [ ] **Step 6:** Update `HANDOFF.md` and `ROADMAP.md` from "pending production verification" to verified, then commit and push.
