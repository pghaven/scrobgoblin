# Scrobgoblin Roadmap

---

## ✅ Done — Webhook token authentication

**Status:** Implemented 2026-05-31.

The `validate-token` and `submit-listens` handlers now check the `Authorization: Token <value>` header against `server.webhook_token` in `config.toml`. This matches the token Navidrome already sends via `ND_LISTENBRAINZ_APIKEY`. (Historical note: `ND_LISTENBRAINZ_APIKEY` is not how it works today. In legacy mode the token is the one entered in Navidrome → Personal → ListenBrainz; see README.) If the token is unset, all requests are allowed (safe for internal-only deployments). If set, mismatched requests receive HTTP 401.

This closes the public-exposure risk from the Traefik routing at `https://scrobgoblin.geary.quest`.

---

## ✅ Done — Mobile client scrobbling

**Status:** Confirmed working 2026-05-31.

Scrobbling from both the Navidrome web UI and mobile Subsonic clients is confirmed working.

---

## ✅ Done — Plex and Jellyfin webhook authentication

**Status:** Implemented 2026-06-02. Confirmed in production 2026-07-21 (see `docs/testing/2026-07-21-scrobble-target-trait-test-results.md`).

Plex and Jellyfin webhook handlers now support optional per-source token authentication:
- **Plex:** URL-embedded token — webhook URL becomes `http://scrobgoblin:4567/webhooks/plex/{token}`. Legacy `/webhooks/plex` returns 404 with a helpful migration log.
- **Jellyfin:** Fixed header `X-Scroblin-Token` — configure in Jellyfin's webhook plugin as a custom header.

Both default to open (all requests allowed) when the section is absent from `config.toml`. If set, mismatched requests receive HTTP 401. Token scrubbed from 404 logs to avoid credential exposure.

---

## ✅ Done — ScrobbleTarget trait + independently optional targets

**Status:** Implemented and production-tested 2026-07-21.

Each of `[koito]`, `[listenbrainz]`, `[lastfm]` in `config.toml` is now independently optional — previously all three were mandatory. Each target implements a shared `ScrobbleTarget` trait; `build_targets()` constructs only the targets whose config section is present. Startup logs the active target set (or a `[WARN]` if none configured) so a config mistake isn't silent. Fan-out logic (`dispatch()` in `src/targets/mod.rs`) is now generic over `Vec<Arc<dyn ScrobbleTarget>>` — adding a new target requires no changes to fan-out/retry code. See `docs/superpowers/specs/2026-07-21-scrobble-target-trait-design.md` and `docs/testing/2026-07-21-scrobble-target-trait-test-results.md`.

---

## ✅ Done — Per-target "now playing" forwarding

**Status:** Implemented 2026-05-31.

`playing_now` events from Navidrome are now forwarded to ListenBrainz and Last.fm by default, and optionally to Koito. Per-target `forward_now_playing` flags in `config.toml` control which targets receive these events:
- **ListenBrainz:** default `true` — forwards as `listen_type: "playing_now"` to `/1/submit-listens`
- **Last.fm:** default `true` — calls `track.updateNowPlaying`
- **Koito:** default `false` — enable once Koito deduplication is confirmed

If a flag is omitted from config, defaults apply. Failures are logged with `[NOW-FAIL]` prefix and not retried.

---

## ✅ Done — Multi-user support

**Status:** Live 2026-12-13. Verified in production for Navidrome and Jellyfin; Plex untested.

Each person can scrobble to their own Koito / ListenBrainz / Last.fm accounts. Users are `[[users]]` entries in `config.toml`; a play is attributed from data the source already sends (Navidrome per-user token, Plex `Account.title`, Jellyfin `User` template field) and fanned out only to that user's targets. Unidentified plays are dropped, never sent to a default user. `scrobgoblin lastfm-auth` obtains per-user Last.fm session keys. Configs with no `[[users]]` keep working unchanged (legacy single-user mode). Startup validation fails fast on ambiguous config, including a Plex/Jellyfin user without the matching server `webhook_token`.

Remaining: add the other family members, and confirm Plex attribution on a real play (see `HANDOFF.md` Session 8).

---

## Jellyfin skip threshold (#14)

**Status:** Not started.

Jellyfin has no scrobble event, so every `PlaybackStop` past position 0 is scrobbled, even a skip a few seconds in. Apply the usual rule: scrobble only after 50% of the track or 240 s, using `PlaybackPositionTicks` and `RunTimeTicks`, which the template already sends.

---

## 3 — Structured logging

**Status:** Not started.

Replace `println!`/`eprintln!` with `tracing` crate structured logs. Benefits:
- JSON output mode for log aggregation (Loki/Promtail)
- Log levels (`INFO`, `WARN`, `ERROR`) filterable at runtime via `RUST_LOG`
- Consistent field names (`target`, `artist`, `track`, `attempt`, `listened_at`)
