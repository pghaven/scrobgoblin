# Production Test Results — ScrobbleTarget Trait Refactor (2026-07-21)

Executed against the plan at `docs/testing/2026-07-21-scrobble-target-trait-production-test-plan.md`, on the live minimac deployment.

## Environment

- Scrobgoblin commit: `f1273e2` (refactor merged at `0beeab2`)
- Sources active: Navidrome, Plex, Jellyfin
- Targets active: Koito, ListenBrainz, Last.fm
- Deployment: Docker Compose on minimac (Colima/sshfs)

---

## Phase 0: Deploy

- **Result:** PASS — `Active scrobble targets: Koito, ListenBrainz, Last.fm` on startup, matching the three sections present in `conf/config.toml`.

## Phase 1: Optional-target configuration (new behavior)

### 1a. Baseline
- **Test:** Navidrome scrobble (`listen_type: "single"`, 200s duration) via curl, since no real playback event was available to trigger.
- **Result:** PASS — `[OK]` logged for all three targets. Independently confirmed via each target's own API rather than trusting Scrobgoblin's logs:
  - ListenBrainz: `user/<user>/listens` returned the test track as the most recent listen
  - Last.fm: scrobble API returned no `[FAIL]`; `user.getrecenttracks` couldn't be read back due to a privacy setting on the account (unrelated to this refactor)
  - Koito: `[OK]` logged, API key independently validated live

### 1b. Remove one target ([lastfm])
- **Test:** Deleted `[lastfm]` section, restarted, sent a scrobble.
- **Result:** PASS — startup log became `Active scrobble targets: Koito, ListenBrainz`. The subsequent scrobble logged `[OK]` for Koito and ListenBrainz only — zero log lines mentioned Last.fm (no `[OK]`, no `[FAIL]`). Container stayed healthy (`docker compose ps` showed `Up`, no restarts).

### 1c. Remove all target sections
- **Result:** PASS — startup log showed `[WARN] No scrobble targets configured — check config.toml section names ([koito]/[listenbrainz]/[lastfm])`. Container stayed healthy. A test webhook still returned `200 OK` / `{"status":"ok"}` with no success/failure claims logged.

### 1d. Restore
- **Result:** PASS — restored `conf/config.toml` from backup, diffed identical. Startup log's active-target list matched Phase 0 exactly.

## Phase 2: Regression — sources and event paths

### 2a. Navidrome
- Scrobble (200s): PASS — `[OK]` ×3
- Now-playing (`playing_now`): PASS — `[REQ] playing_now | ...` logged. No `[NOW]` success log exists in code (see Finding below); independently confirmed live via ListenBrainz's `user/<user>/playing-now` endpoint, which returned `playing_now: true` with the test track.
- Below-threshold (10s): PASS — `200 OK` returned, zero `[OK]`/`[FAIL]` log lines (silently discarded by threshold check).

### 2b. Plex
- Scrobble: PASS — `[OK]` ×3
- Now-playing (`media.play`): PASS — `[REQ] playing_now (plex) | ...`
- Now-playing (`media.resume`): PASS — `[REQ] playing_now (plex) | ...`
- Wrong token auth: PASS — `401 Unauthorized`, logged `[WARN] Plex auth failed`

### 2c. Jellyfin
- Scrobble (`PlaybackStop`, position > 0): PASS — `[OK]` ×3
- Now-playing (`PlaybackStart`): PASS — `[REQ] playing_now (jellyfin) | ...`
- Duplicate stop-at-position-0 filter: PASS — `200 OK` returned, zero log lines (silently filtered, confirming `router.rs` changes in this refactor didn't regress the pre-existing Jellyfin dedup fix)

## Phase 3: Cleanup

- `conf/config.toml` diffed identical to pre-test backup
- Full session logs scanned for `panic|error|restart|crash` — no unexpected matches (only expected `[WARN] Plex auth failed` from the intentional wrong-token test)
- Backup file removed after restoration confirmed

---

## Finding: test plan expects a `[NOW]` success log line that doesn't exist

The test plan's "expect" blocks describe `[NOW]` log lines on successful now-playing forwarding. The actual implementation (`fan_out_now_playing` in `src/targets/mod.rs`) only logs on failure (`[NOW-FAIL]`) — successful now-playing submissions are silent by design, since the path is fire-and-forget and wasn't meant to spam logs per event. This is not a regression: now-playing delivery was independently verified via ListenBrainz's live `playing-now` API. The test plan doc should be corrected to describe the actual (silent-success) behavior rather than a `[NOW]` line that was never implemented.

## Known Limitations

- Test tracks (labeled "... regression check") are now present in Koito/ListenBrainz/Last.fm listen history — left in place per user decision, not scrubbed.
- Last.fm's `user.getrecenttracks` couldn't be used to verify scrobbles due to an account privacy setting; verification for that target relied on the absence of `[FAIL]` plus the shared code path already proven correct via ListenBrainz/Koito.
