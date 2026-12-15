# Scrobgoblin Handoff

## Current Status (2026-12-14)

Multi-user support (Session 8) is deployed and verified in production for Navidrome and Jellyfin. The live config is multi-user, with only the owner configured so far. Plex is untested.

Scrobgoblin is deployed and working at `http://scrobgoblin:4567` (internal) / `https://scrobgoblin.geary.quest` (external via Traefik). Navidrome is configured to use it as its ListenBrainz endpoint. All three targets (Koito, ListenBrainz, Last.fm) are receiving scrobbles and now-playing notifications successfully. Memory footprint is ~8 MB, CPU is ~0% at idle.

---

## Session 1 — Initial Build (2026-05-31)

Built and deployed the full project per the plan at `docs/superpowers/plans/2026-05-31-scroblin.md`.

---

## Session 2 — Bug Fixes (2026-05-31)

Three bugs were discovered and fixed during initial production testing.

### Bug 1: Wrong Koito API path

**Symptom:** Scrobbles to Koito were silently failing.

**Root cause:** The Koito submit endpoint is `/apis/listenbrainz/1/submit-listens`, not `/1/submit-listens`. Koito's ListenBrainz-compatible API lives under `/apis/listenbrainz/1/`, not at the root.

**Fix:** `src/targets/koito.rs` — changed the POST URL from `{base_url}/1/submit-listens` to `{base_url}/apis/listenbrainz/1/submit-listens`. Tests updated to match.

---

### Bug 2: Navidrome `playing_now` events submitted as scrobbles

**Symptom:** Koito showed the same song scrobbled repeatedly while other targets showed the correct current song. Appeared as though one song was "stuck" looping.

**Root cause:** Navidrome sends two event types to `/1/submit-listens`:
- `listen_type: "playing_now"` when a track starts playing
- `listen_type: "single"` when the track qualifies as a scrobble

The original `LbPayload` struct did not capture `listen_type`, so both event types were treated as scrobbles and fanned out to all targets. Last.fm and ListenBrainz deduplicate these silently; Koito does not, resulting in multiple identical entries per song play.

**Fix:** Added `listen_type: Option<String>` to `LbPayload` in `src/sources/navidrome.rs`. In `navidrome_handler` (`src/router.rs`), added an early return for `playing_now` events before the fan-out.

---

### Bug 3: Empty response body caused Navidrome infinite retry loop

**Symptom:** The same song ("Dido - Sand in My Shoes") was scrobbled to all three targets continuously and indefinitely, even when nothing was playing. Navidrome logs showed `ListenBrainz Scrobble returned HTTP error error=EOF` and `Could not send scrobble. Will be retried` in a tight loop. The `listened_at` timestamp was identical on every submission — the same queued event being replayed.

**Root cause:** The ListenBrainz API spec requires a `{"status": "ok"}` JSON response body on successful submission. Scrobgoblin was returning `StatusCode::OK` (HTTP 200) with an empty body. Navidrome's ListenBrainz client reads the response body and, finding no content (EOF), treats the request as failed and re-queues the scrobble for retry.

**Fix:** Changed `navidrome_handler` return type from `StatusCode` to `impl IntoResponse`. Added a `lb_ok()` helper that returns `(StatusCode::OK, Json({"status": "ok"}))`. All success paths now return this.

**Aftermath:** Fixing this caused Navidrome to immediately flush its retry queue — approximately 2 hours of backed-up scrobbles were submitted in a burst. All three targets received the full backlog correctly.

---

## Session 3 — Now-Playing Forwarding (2026-05-31)

Implemented per-target "now playing" forwarding per the plan at `docs/superpowers/plans/2026-05-31-now-playing.md`.

### What was built

Previously `playing_now` events from Navidrome were silently dropped. Now they are forwarded to all configured targets:

- **ListenBrainz:** forwards as `listen_type: "playing_now"` to `/1/submit-listens` (default on)
- **Last.fm:** calls `track.updateNowPlaying` via `ws.audioscrobbler.com/2.0/` (default on)
- **Koito:** disabled by default pending confirmation of deduplication behaviour

### Key implementation details

- New `NowPlayingEvent` struct in `src/event.rs` — mirrors `PlayEvent` but without `played_at`
- Per-target `forward_now_playing: Option<bool>` config flags in each target config struct
- `parse_now_playing()` in `src/sources/navidrome.rs` extracts track info from LB payload
- `build_now_playing_payload()` in `src/targets/listenbrainz.rs` — reused by Koito (DRY, same LB wire format)
- Last.fm `track.updateNowPlaying` uses bare param names (`artist`, `track`) without `[0]` suffix — different from `track.scrobble`
- `fan_out_now_playing()` in `src/targets/mod.rs` — fire-and-forget (tasks spawned, not joined); failures logged with `[NOW-FAIL]` prefix, not retried
- Router wiring: `playing_now` events parsed and dispatched before the scrobble path; always returns `lb_ok()` regardless of parse outcome

### Config additions

```toml
[koito]
# forward_now_playing = false  # default false

[listenbrainz]
# forward_now_playing = true   # default true

[lastfm]
# forward_now_playing = true   # default true
```

---

## Session 4 — ListenBrainz Now-Playing Payload Fix (2026-05-31)

### Bug: `additional_info` at wrong level in playing_now payload

**Symptom:** `[NOW-FAIL] Navidrome → ListenBrainz now-playing` with HTTP 400: `"JSON document may only contain track_metadata as top level key when submitting playing_now."`

**Root cause:** `build_now_playing_payload()` placed `additional_info` as a sibling of `track_metadata` in the listen object. The ListenBrainz API only permits `track_metadata` as a top-level key in a `playing_now` listen — `additional_info` must be nested inside `track_metadata`.

**Fix:** `src/targets/listenbrainz.rs` — moved `additional_info` inside `track_metadata` instead of on the listen object. Test assertion updated to match new path `payload[0].track_metadata.additional_info.duration`.

---

## Session 5 — Plex/Jellyfin Auth + LB Payload Fix (2026-06-02)

### Bug: ListenBrainz `playing_now` payload rejected (400)

`additional_info` was placed at the listen level alongside `track_metadata`. The LB API requires `additional_info` to be nested inside `track_metadata` for `playing_now` events. Fixed in `src/targets/listenbrainz.rs`.

### Feature: Plex and Jellyfin webhook authentication

Implemented optional per-source token auth for the Plex and Jellyfin webhook handlers. Navidrome was already authenticated via `server.webhook_token`; this extends that protection to the other two sources.

**Plex:** URL-embedded token. Route changed from `/webhooks/plex` to `/webhooks/plex/{token}`. A legacy `/webhooks/plex` route returns 404 with a migration hint log. Configure in `config.toml`:
```toml
[plex]
webhook_token = "your-secret"
```
Webhook URL in Plex: `http://scrobgoblin:4567/webhooks/plex/your-secret`

**Jellyfin:** Fixed header `X-Scroblin-Token`. Configure in `config.toml`:
```toml
[jellyfin]
webhook_token = "your-secret"
```
In Jellyfin's webhook plugin, add header: `X-Scroblin-Token: your-secret`

**Both** default to open (all requests allowed) when the section is absent — safe default for internal deployments.

### Key implementation details

- `PlexConfig { webhook_token: Option<String> }` and `JellyfinConfig { webhook_token: Option<String> }` added to `src/config.rs` with `#[serde(default)]` — existing configs without these sections parse correctly
- `token_matches(expected: Option<&str>, provided: &str) -> bool` helper in `src/router.rs` — `None` and `Some("")` both treat as open; used by both new handlers
- Token scrubbed from `unmatched_handler` 404 logs for `/webhooks/plex/` paths to avoid credential exposure
- 48 tests (was 36 before this session)

### Status

Code is deployed. **Production testing not yet complete** — user is testing Plex and Jellyfin webhook auth against the live server before confirming. See next steps below.

---

## Session 6 — ScrobbleTarget Trait Refactor: Deploy + Production Test (2026-07-21)

Pulled and deployed a major architecture rewrite from Forgejo (`24197fa..0beeab2`, 9 commits), then ran the accompanying production test plan (`docs/testing/2026-07-21-scrobble-target-trait-production-test-plan.md`) against the live system. Full results in `docs/testing/2026-07-21-scrobble-target-trait-test-results.md`.

### What changed

Each of `[koito]`, `[listenbrainz]`, `[lastfm]` is now independently optional in `config.toml` (previously all three were mandatory). Each target is a struct implementing a new `ScrobbleTarget` trait (`name`, `submit`, `submit_now_playing` with a no-op default, `submit_with_retry` with shared retry logic), constructed via `build_targets()` in `src/targets/mod.rs`. `fan_out`/`fan_out_now_playing` collapsed into one generic `dispatch()` helper that loops over `Vec<Arc<dyn ScrobbleTarget>>` — adding a new target no longer requires touching fan-out logic. Startup now logs the active target set (`Active scrobble targets: ...`, or `[WARN] No scrobble targets configured` if none), specifically so a config mistake isn't silent. See repo `CLAUDE.md` for the full architectural description.

### Deploy

`cargo check` and `cargo test` (75/75 passing) both clean before deploying. `docker compose build && docker compose up -d` — container recreated on the new image. Config format is backward compatible (`config.toml.example` only gained a comment about optional sections); the live `conf/config.toml` needed no changes.

### Test results summary

All phases passed — see full report for exact log lines and API verification:
- **Optional-target behavior confirmed real, not just theoretical:** removing `[lastfm]` produced zero log lines mentioning Last.fm (true silence, not a suppressed error) while Koito/ListenBrainz kept working; removing all three sections produced the `[WARN]` line and the container stayed healthy (no crash/restart-loop) with webhooks still accepted and silently dropped.
- **Regression check across all three sources** (Navidrome, Plex, Jellyfin) × both event paths (scrobble, now-playing) × threshold/dedup edge cases (below-30s discard, Jellyfin position-0 duplicate filter) — all still behave exactly as before the refactor.
- Scrobbles were independently verified via each target's own API (ListenBrainz `user/.../listens`, live `playing-now` endpoint), not just Scrobgoblin's self-reported logs.
- **One doc-only finding:** the test plan describes a `[NOW]` success log line for now-playing forwarding that doesn't exist in the code — now-playing success is silent by design (only `[NOW-FAIL]` on error). Not a regression; the test plan doc should be corrected.

Test tracks (labeled "... regression check") are left in Koito/ListenBrainz/Last.fm listen history per user decision — not scrubbed.

---

## Deployment Notes

- Container: `scrobgoblin`, port 4567, `restart: unless-stopped`
- Config: the `conf/` directory is mounted read-only at `/conf`, and the binary runs from there (see CLAUDE.md). The live config is multi-user (`[[users]]`).
- Network: `proxiable` (Traefik), plus `extra_hosts: koito.geary.quest:host-gateway` for internal routing
- `mem_limit: 128m` in `docker-compose.yml`; the real footprint is ~8 MB
- GitHub mirror (`github.com/pghaven/scrobgoblin`) is a Forgejo push mirror authenticated with a GitHub fine-grained token (Contents + Workflows read/write on this repo). It silently stopped after 2026-07-23 when the original token expired (error: invalid username or token) and was resynced on 2026-12-14 with a new token that has no expiration. If GitHub falls behind, check Settings → Repository → Mirror settings on Forgejo first.
- Navidrome env vars: `ND_LISTENBRAINZ_BASEURL=http://host.docker.internal:4567`, `ND_LISTENBRAINZ_APIKEY=<webhook_token value>` (historical: `ND_LISTENBRAINZ_APIKEY` is no longer how the token is set. In legacy mode the token is the one entered in Navidrome → Personal → ListenBrainz; see README.)

## Session 7 — README Overhaul, License, and GitHub CI (2026-07-22)

Scope was documentation/presentation and repo tooling, not application code (aside from a formatting-only pass) — aimed at making the project's GitHub mirror (`github.com/pghaven/scrobgoblin`) more presentable to outside viewers, e.g. recruiters.

### What was built

- **README.md rewritten** — added a "Why" section, feature list, corrected the Plex webhook URL (`/webhooks/plex/{token}`, not `/webhooks/plex`), documented the Jellyfin webhook template requirement, replaced the stale "no authentication" security note with an accurate table of the three sources' actual auth mechanisms (Navidrome header token, Plex URL token, Jellyfin header token), and genericized example hostnames (was `scrobgoblin:4567`, specific to this deployment).
- **CLAUDE.md** — added two gaps found during the README review: the Navidrome `authorized()` auth function (distinct from `token_matches()` used by Plex/Jellyfin) wasn't documented anywhere, and the startup active-targets log line (`main.rs`) wasn't mentioned.
- **LICENSE added** — MIT, chosen over Apache-2.0/dual/GPL for simplicity; this is a personal self-hosted tool, not a published crate.
- **GitHub Actions CI** (`.github/workflows/ci.yml`) — runs on push/PR to `main`: `cargo build`, `cargo test`, `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`. Since Forgejo replicates to GitHub, the workflow file rides along and GitHub runs it on the mirror automatically — confirmed working (run #2, commit `f890ea5`, success).
- **`cargo fmt` applied repo-wide** (formatting-only, separate commit `ecb7768`) — required before turning on the `fmt --check` CI gate, since the existing code wasn't rustfmt-clean. All 75 tests re-verified passing after.
- **Cargo.toml metadata filled in** — `description`, `license = "MIT"`, `repository` were previously blank.
- **README** now states the test count (75 tests) and that CI runs clippy/fmt.
- **Tagged `v0.1.0`** — first version tag, pushed and replicated to GitHub.
- **Badges added to README** — CI status and MIT license, both confirmed rendering against the live GitHub mirror.

### GitHub web UI polish — completed

All done manually on `github.com/pghaven/scrobgoblin`:

1. **Repo topics added** — `rust`, `axum`, `self-hosted`, `webhook`, `listenbrainz`, `scrobbler`, `navidrome`, `plex`, `jellyfin`, `docker`
2. **Unused tabs disabled** — Wikis and Projects turned off (Settings → General → Features)
3. **`v0.1.0` release published** — from the existing tag, with release notes summarizing the initial feature set (webhook normalization, all three sources/targets, retry/backoff, Docker deployment, 75 tests, CI)

### Rust edition badge added

Added a `![Rust Edition](...)` badge to README (commit `1ca635f`, pushed). Chose an **edition 2021** badge over an MSRV badge since no minimum-supported-Rust-version has actually been tested/pinned — an edition badge is accurate without needing that verification work.

### Deliberately deferred

- **Test-count badge** — needs CI plumbing (parsing `cargo test` output, pushing to a badge service) or a coverage tool; deferred as a future task, not started.
- **Code coverage badge** (`cargo-tarpaulin` + Codecov or similar) — explicitly deferred since Session 6, still not started.

---

## Session 8 — Multi-User Support (2026-12-13)

Each family member now scrobbles to their own Koito / ListenBrainz / Last.fm accounts. Design: `docs/superpowers/specs/2026-12-13-multi-user-design.md`; plan: `docs/superpowers/plans/`. Merged as PR #11. **Status: live on minimac since 2026-12-13; Navidrome and Jellyfin verified, Plex untested.**

### What was built

- **`[[users]]` in `config.toml`**: each user has `name`, optional `navidrome_token` / `plex_user` / `jellyfin_user`, and optional `[users.koito]`, `[users.listenbrainz]`, `[users.lastfm]`. Top-level `[lastfm]` now holds only the app's `api_key` + `shared_secret`; the per-user `session_key` lives under `[users.lastfm]`.
- **`UserDirectory`** (`src/users.rs`): resolves the user from the Navidrome token (exact), Plex `Account.title` and Jellyfin `User` (both case-insensitive), validates the config at startup, and builds each user's targets. `AppState` holds it instead of a flat target list; handlers fan out only to the resolved user's targets.
- **Unidentified plays are never sent to a default user**: Navidrome `401`; Plex/Jellyfin `200` plus `[SKIP] ... unknown user` log.
- **Legacy mode**: no `[[users]]` means one implicit user (`scrobgoblin`) matching everything, using the top-level sections and `server.webhook_token` exactly as before (except `[lastfm]` must have `session_key`, with a clear error if missing).
- **`scrobgoblin lastfm-auth`** (`src/lastfm_auth.rs`): obtains a Last.fm session key and prints a `[users.lastfm]` snippet. Docker form: `docker exec -it scrobgoblin sh -c 'cd /conf && /app/scrobgoblin lastfm-auth'`.
- **Jellyfin template** gains `"User": "{{NotificationUsername}}",`.
- **Startup validation** also refuses a user with `plex_user` when `[plex].webhook_token` is unset or blank, and likewise `jellyfin_user` with `[jellyfin].webhook_token`: Plex/Jellyfin plays are attributed by the user name in the body, so the server-wide token is what stops someone who can reach the port from forging plays.

### Migration for the live deployment

Reuse the current `server.webhook_token` as Paul's `navidrome_token` (his Navidrome profile needs no change), then delete `server.webhook_token`, move `[koito]` / `[listenbrainz]` / Last.fm `session_key` under his `[[users]]` entry, and set non-blank `[plex]` / `[jellyfin]` tokens before adding `plex_user` / `jellyfin_user`. Each other user gets a generated `navidrome_token` (`openssl rand -hex 16`) to enter in Navidrome.

### Production rollout (2026-12-13)

- **CI:** Forgejo CI was stuck: the only workflow targeted `ubuntu-latest`, which no runner offers. PR #12 added `.forgejo/workflows/ci.yml` on the `devmac` host runner (fmt, clippy, test), with PR jobs limited to the owner's same-repo branches.
- **Deploy:** the image was built on the dev Mac and shipped with `docker save | gzip | ssh minimac 'gunzip | docker load'`, then `docker compose up -d --no-build` (minimac never compiles Rust). The previous image is tagged `scrobgoblin:pre-multiuser` for rollback.
- **Legacy check first:** the new image ran the old single-user config unchanged; Navidrome and Jellyfin plays scrobbled to all three targets.
- **Switch to multi-user:** `conf/config.toml` now has one `[[users]]` entry for the owner. The old `server.webhook_token` became the owner's `navidrome_token`, so Navidrome needed no change. The Jellyfin webhook template gained `"User": "{{NotificationUsername}}"` (edited in `Jellyfin.Plugin.Webhook.xml`). Backups: `conf/config.toml.bak-pre-multiuser-20261213` and `Jellyfin.Plugin.Webhook.xml.bak-pre-multiuser-20261213`.
- **Verified:** a Navidrome play and two Jellyfin plays were attributed to the owner by name and reached Koito, ListenBrainz and Last.fm (`[OK]` for each).
- **Not verified:** Plex (no Plex client available during the rollout), and attribution for a second user (none configured yet).
- **Found:** a Jellyfin track skipped early is still scrobbled, because `PlaybackStop` carries no "counts as a listen" signal. This predates multi-user; filed as #14.
- **July notes:** minimac's uncommitted Session 6 notes were committed in PR #13; minimac's checkout is back on `main`.

### Still to do

1. Add family members: read each person's Plex/Jellyfin name from the `[SKIP] ... unknown user` log, give Navidrome users a generated `navidrome_token` (`openssl rand -hex 16`), and run `lastfm-auth` for each Last.fm account. Confirm no Plex shared friend's name matches a configured `plex_user`.
2. Verify Plex attribution (`Account.title`) on a real play.
3. Optional: give the owner a longer `navidrome_token` (the current 11-character one triggers the startup warning).

---

## Next Steps

1. **Add family members and verify Plex** (Session 8, "Still to do")
2. **Jellyfin skip threshold** (#14): scrobble a `PlaybackStop` only after 50% of the track or 240 s
3. **Koito now-playing** — test Koito deduplication behaviour, then enable `forward_now_playing = true` in `config.toml` under `[koito]` if confirmed safe
4. **Structured logging** (`tracing` crate) — nice-to-have for log aggregation
5. **Test-count badge** — deferred; needs CI plumbing to parse `cargo test` output and push to a badge service (or a coverage tool)
6. **Optional: code coverage badge** (`cargo-tarpaulin`/Codecov) — explicitly deferred, not yet started

~~Complete Plex/Jellyfin auth testing~~ and ~~Test Plex/Jellyfin scrobbles~~ (#4, #5) — confirmed via curl-based regression testing in Session 6 (401 on wrong token, `[OK]` across all targets for both sources' scrobble and now-playing paths). Multi-user attribution is verified for Navidrome and Jellyfin; Plex is still untested (Session 8).
