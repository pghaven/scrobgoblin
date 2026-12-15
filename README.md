# Scrobgoblin 👺

[![CI](https://github.com/pghaven/scrobgoblin/actions/workflows/ci.yml/badge.svg)](https://github.com/pghaven/scrobgoblin/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Rust Edition](https://img.shields.io/badge/edition-2021-orange.svg)](Cargo.toml)

**One webhook listener. Every scrobble target.**

Scrobgoblin is a small, fast Rust service (built on [axum](https://github.com/tokio-rs/axum)) that sits between your self-hosted media servers and your scrobbling services. It exposes a **ListenBrainz-compatible API**, so anything that already knows how to scrobble to ListenBrainz — Navidrome included — can point at Scrobgoblin instead just by changing a URL. It also accepts native Plex and Jellyfin webhooks directly. Every play event is normalized and fanned out — concurrently — to Koito, ListenBrainz, and Last.fm.

There's no database and nothing persisted to disk — a single small binary holding request state in memory only, so it runs comfortably alongside the rest of a self-hosted media stack without adding meaningful resource overhead.

## Why

If you run more than one media server, you've probably hit this: each server wants its own scrobbling configuration, and each scrobble target (ListenBrainz, Last.fm, Koito) wants its own plugin or API integration per server. That's a lot of separate integrations to keep track of.

Scrobgoblin collapses that down to one place. Point your media servers at a single service, configure your targets once, and every play event gets normalized and routed automatically:

```
Navidrome (or any    ─┐                  ┌─▶ Koito
LB-compatible client)  │                  │
Plex                  ─┼──▶ Scrobgoblin ──┼─▶ ListenBrainz
Jellyfin              ─┘                  └─▶ Last.fm
```

## Features

- **ListenBrainz-compatible endpoint** — any service that scrobbles to ListenBrainz (Navidrome, and others that speak the same API) can switch to Scrobgoblin by changing its base URL, no plugin needed
- **Native Plex and Jellyfin webhooks** — accepted directly, no LB translation required on their end
- **Modular scrobble targets** — Koito, ListenBrainz, and Last.fm today; each target is an independent, optional implementation of a shared trait, so adding a new one doesn't touch the fan-out or routing logic
- **Multiple users** — each person scrobbles to their own Koito / ListenBrainz / Last.fm accounts; plays are attributed from data the source already sends (see [Multiple users](#multiple-users))
- **Concurrent fan-out** — every configured target is scrobbled to independently, in parallel
- **Now-playing support** — forwards "currently playing" updates to targets that support it
- **Retry with backoff** — failed scrobbles retry automatically before being dropped
- **Duration-threshold filtering** — skips scrobbles for tracks that were barely played
- **Per-source webhook auth** — optional token/header checks for Navidrome, Plex, and Jellyfin
- **Docker-first** — one `docker compose up` and it's running alongside the rest of your stack

## Sources → Targets

| Source | How it connects |
| --- | --- |
| Navidrome (or any ListenBrainz-compatible client) | Point it at Scrobgoblin's base URL — it uses the same paths as the real ListenBrainz API (`/1/submit-listens`, `/1/validate-token`) |
| Plex | Webhook URL: `http://<scrobgoblin-host>:<port>/webhooks/plex/<token>` (token required in the URL — see [Security](#security)) |
| Jellyfin | Webhook URL: `http://<scrobgoblin-host>:<port>/webhooks/jellyfin` (requires a webhook template — see [Setup](#setup)) |

| Target | Protocol |
| --- | --- |
| Koito | ListenBrainz-compatible API at `/apis/listenbrainz/1/` |
| ListenBrainz | Native ListenBrainz API |
| Last.fm | `track.scrobble` with MD5 signature |

Each of `[koito]`, `[listenbrainz]`, and `[lastfm]` in `config.toml` is independently optional — omit any section to disable scrobbling to that target. At least one should typically be configured; Scrobgoblin logs a warning at startup if none are, but it isn't enforced.

## Setup

1. Copy `config.toml.example` to `config.toml` and fill in your credentials (see [Configuration](#configuration))
2. Point Navidrome (or any other ListenBrainz-compatible client) at Scrobgoblin's base URL and API key, the same way you would point it at listenbrainz.org
3. Set your Plex webhook URL to `http://<scrobgoblin-host>:<port>/webhooks/plex/<token>` — a token segment is required in the URL even if you leave auth disabled (use any placeholder value, e.g. `open`)
4. For Jellyfin, install the webhook plugin, add the `X-Scroblin-Token` header if you're using auth, and configure a webhook template (Jellyfin sends an empty body without one). Only flat `{{expression}}` placeholders work — Handlebars block helpers (`{{#if}}`, `{{#each}}`) are broken in the bundled plugin version:
   ```json
   {
       "NotificationType": "{{NotificationType}}",
       "Artist": "{{Artist}}",
       "Album": "{{Album}}",
       "Name": "{{Name}}",
       "User": "{{NotificationUsername}}",
       "RunTimeTicks": {{RunTimeTicks}},
       "PlaybackPositionTicks": {{PlaybackPositionTicks}}
   }
   ```

## Running

```bash
docker compose up -d
```

Or directly:
```bash
cargo run
```

## Configuration

`config.toml.example` has a full multi-user example and a commented single-user block. With no `[[users]]` entries Scrobgoblin runs in single-user mode, shown here:

```toml
[server]
port = 4567
# Optional. If set, Navidrome (and any other LB-compatible client) must send
# Authorization: Token <webhook_token>. This is the token you enter in
# Navidrome -> Personal -> ListenBrainz. Omit the key to allow all requests;
# a blank value is a startup error.
webhook_token = "your-webhook-token"

[plex]
# Optional. Must match the token embedded in the Plex webhook URL.
# webhook_token = "your-plex-secret"

[jellyfin]
# Optional. Must match the X-Scroblin-Token header sent by the webhook plugin.
# webhook_token = "your-jellyfin-secret"

# [koito], [listenbrainz], and [lastfm] are all optional — omit any section
# entirely to disable scrobbling to that target.
[koito]
base_url = "https://koito.example.com"
api_key  = "your-koito-api-key"
# forward_now_playing = false  # default false — enable only after confirming Koito deduplicates

[listenbrainz]
user_token = "your-listenbrainz-token"
# forward_now_playing = true   # default true

[lastfm]
api_key       = "your-lastfm-api-key"
shared_secret = "your-lastfm-shared-secret"
session_key   = "your-lastfm-session-key"
# forward_now_playing = true   # default true
```

## Multiple users

To give each person their own scrobble accounts, add one `[[users]]` entry per person. Each play is sent only to the targets of the user it is attributed to. A play that can't be attributed is dropped, never sent to a default user.

```toml
[plex]
webhook_token = "plex-secret"
[jellyfin]
webhook_token = "jellyfin-secret"

[lastfm]                       # application credentials, shared by all users
api_key       = "your-lastfm-api-key"
shared_secret = "your-lastfm-shared-secret"

[[users]]
name            = "alice"
navidrome_token = "random-string-1"
plex_user       = "alice"
jellyfin_user   = "alice"

  [users.listenbrainz]
  user_token = "alice-listenbrainz-token"
  [users.koito]
  base_url = "https://koito.example.com"
  api_key  = "alice-koito-api-key"
  [users.lastfm]
  session_key = "alice-lastfm-session-key"
```

`name` is required. `navidrome_token`, `plex_user`, and `jellyfin_user` are each optional, and so is each per-user target section. `forward_now_playing` works per user target with the same defaults as above. At startup Scrobgoblin logs each user and their targets (`User alice: Koito, ListenBrainz, Last.fm`).

**How each source identifies the user**

- **Navidrome:** generate a random `navidrome_token` per person (`openssl rand -hex 16`) and have them enter it in Navidrome → Personal → ListenBrainz, with Scrobgoblin's base URL as the ListenBrainz URL. It is not their real ListenBrainz token. An unknown token gets `401`.
- **Plex:** matched on the webhook's `Account.title`, case-insensitive, against `plex_user`. (`Account.id` is not used: it is `1` for the server owner.)
- **Jellyfin:** add `"User": "{{NotificationUsername}}",` to the webhook template (see [Setup](#setup)); it is matched case-insensitively against `jellyfin_user`.

Unknown Plex and Jellyfin users get `200` (so the server doesn't retry) and the play is dropped, with a log line. The name comes from the webhook, so it is printed in quoted, escaped form (Rust `Debug`): a crafted name containing a newline shows as `\n` and can't fake a second log line.

```
[SKIP] plex: unknown user "guest"
[SKIP] plex: event has no Account title
[SKIP] jellyfin: unknown user "guest"
[SKIP] jellyfin: webhook has no User field — add "User": "{{NotificationUsername}}" to the webhook template
```

**Last.fm session keys.** The `[lastfm]` `api_key` and `shared_secret` identify your installation; each person also needs their own `session_key`. With `api_key` and `shared_secret` in `config.toml`, run the built-in helper from the directory that holds it:

```bash
scrobgoblin lastfm-auth
# in Docker:
docker exec -it scrobgoblin sh -c 'cd /conf && /app/scrobgoblin lastfm-auth'
```

It prints an authorization URL. Open it as the user in question (any device), approve, then press Enter. It prints the Last.fm username and a ready-to-paste `[users.lastfm]` snippet.

**Startup checks.** In multi-user mode Scrobgoblin refuses to start (with a message naming the problem) if:

- a top-level `[koito]` or `[listenbrainz]` section exists, or `[lastfm]` contains `session_key` (whose would it be?);
- `server.webhook_token` is set (Navidrome auth now comes from each `navidrome_token`);
- `[lastfm]` contains `forward_now_playing` (set it in each user's `[users.lastfm]` instead);
- a user has `[users.lastfm]` but the top-level `[lastfm]` lacks `api_key` or `shared_secret`;
- a user's `name` is empty, or a `navidrome_token`, `plex_user` or `jellyfin_user` is present but blank;
- two users share a `name`, `navidrome_token`, `plex_user`, or `jellyfin_user` (names, `plex_user` and `jellyfin_user` compared case-insensitively);
- a user sets `plex_user` but `[plex].webhook_token` is unset or blank, or sets `jellyfin_user` but `[jellyfin].webhook_token` is unset or blank. Plex and Jellyfin plays are attributed by the user name inside the webhook body, so the server-wide webhook token is what stops anyone who can reach the port from forging plays as a family member. Treat the Plex and Jellyfin webhook tokens as server-only secrets: configure them in the media server and nowhere else, and never give them to individual users. Anyone holding one can send plays as any user on that server. (Per-user secrets aren't possible here, because one Plex or Jellyfin webhook carries every user's plays.)

In single-user mode Scrobgoblin refuses to start if `server.webhook_token` is present but blank (`server.webhook_token is blank: remove the line to allow all requests, or set a token`), or if `[lastfm]` has no `session_key`.

A user with no targets is allowed but logged as a warning (`User <name>: (no targets)`). Startup also warns about a user with none of `navidrome_token`, `plex_user` or `jellyfin_user` (none of their plays can match), and about a `navidrome_token` shorter than 16 characters.

**Migrating from single-user.** Your Navidrome profile does not need to change:

1. Add a `[[users]]` entry for yourself, using your existing `server.webhook_token` value as your `navidrome_token`.
2. Move your `[koito]`, `[listenbrainz]`, and Last.fm `session_key` into that entry's `[users.koito]`, `[users.listenbrainz]`, `[users.lastfm]`. Leave only `api_key` and `shared_secret` in `[lastfm]`.
3. Delete `server.webhook_token`.
4. Add `plex_user` / `jellyfin_user` and the Jellyfin `User` template line if you use those sources. Each needs its `[plex]` / `[jellyfin]` `webhook_token` set (non-blank), which is optional in single-user mode. Then restart.

## Scrobble threshold

Tracks under 30 seconds are silently ignored. If a track has no duration in the webhook payload, it is always scrobbled.

## Now playing

Scrobgoblin forwards "now playing" events to targets that support it. Controlled per-target via `forward_now_playing` in `config.toml`:

| Target | Default | API method |
| --- | --- | --- |
| ListenBrainz | `true` | `listen_type: "playing_now"` to `/1/submit-listens` |
| Last.fm | `true` | `track.updateNowPlaying` |
| Koito | `false` | Same LB payload (enable after confirming deduplication) |

Now-playing failures are logged with `[NOW-FAIL]` and not retried.

## Retry behavior

Each target is submitted independently. A failed scrobble is tried up to 3 times in all, waiting 1 s and then 4 s between attempts. After the third failure the event is logged and discarded. Nothing is persisted across restarts.

## Security

Each source has its own optional token-based auth, disabled by default:

| Source | Mechanism | Config |
| --- | --- | --- |
| Navidrome (LB-compatible) | `Authorization: Token <token>` header | `server.webhook_token` (single-user) or each user's `navidrome_token` (multi-user, always required) |
| Plex | Token embedded in the webhook URL path | `plex.webhook_token` |
| Jellyfin | `X-Scroblin-Token` header | `jellyfin.webhook_token` |

Omitting a `webhook_token` allows all requests for that source — reasonable for deployments where the port is only reachable over a trusted internal network (e.g. a Docker Compose bridge network not exposed to the internet). In multi-user mode the Navidrome token is always required, and `plex.webhook_token` / `jellyfin.webhook_token` must be set for any user who uses that source. A blank value behaves differently per source: a blank `[plex]`/`[jellyfin]` token is treated as unset (open) in single-user mode and refused at startup in multi-user mode, while a blank `server.webhook_token` is always a startup error (omit the key to allow all requests). If you expose Scrobgoblin externally, set a token for every source you use. Worst case without auth is spam scrobbles — no upstream credentials are ever exposed through the webhook interface.

## Architecture

Every play event flows through the same pipeline, regardless of where it came from:

```
sources/*.rs   →   event.rs   →   users.rs        →   targets/*.rs
(parse the         (one normalized  (which user is    (submit to that
 upstream           internal event)  this play for?)   user's targets,
 webhook)                                              concurrently)
```

- **`sources/`** — one parser per upstream webhook format (Navidrome's ListenBrainz-shaped JSON, Plex's multipart form payload, Jellyfin's notification JSON). Each converts its own format into the same internal `PlayEvent` / `NowPlayingEvent`, and exposes the user identity the source sends (Plex `Account.title`, Jellyfin `User`).
- **`users.rs`** — `UserDirectory`, built once at startup from `config.toml`. It validates the config, builds each user's targets, and resolves each play to a user (Navidrome by token, Plex and Jellyfin by name). An unmatched play is dropped, never sent to someone else. With no `[[users]]`, one implicit user matches everything.
- **`targets/`** — one implementation per downstream scrobbling service, behind a shared `ScrobbleTarget` trait. A target only has to implement `name()` and `submit()`; retry-with-backoff and now-playing support come from the trait's default methods unless a target needs to override them.
- Sources never know about targets and targets never know about sources — `event.rs` is the only thing both sides depend on.

### Adding a new target

A new scrobble target is additive — nothing existing has to change:

1. Implement `ScrobbleTarget` for a new struct in `src/targets/` (`name()` + `submit()` is enough to start).
2. Add its config struct to `src/config.rs`, as an optional field on `UserConfig` (`[users.<target>]`) and, for single-user configs, on `Config` (top-level `[<target>]`).
3. Add it to `build_targets()` in `src/targets/mod.rs`, and pass its config from both call sites in `src/users.rs` (per user, and the legacy single user).

Fan-out, retry, and now-playing dispatch all work automatically, because they're written against the trait, not against any specific target.

## Building

```bash
cargo build --release
docker build -t scrobgoblin:latest .
```

## Testing

```bash
cargo test
```

144 tests covering source parsers (Navidrome/Plex/Jellyfin), all three scrobble targets, threshold filtering, retry/backoff, fan-out dispatch, per-user routing, config validation, and `lastfm-auth`. HTTP calls to targets are mocked (via `mockito`), so the full suite runs offline — no live Koito, ListenBrainz, or Last.fm credentials are needed. CI runs the full suite plus `cargo clippy` and `cargo fmt --check` on every push.

## License

MIT — see [LICENSE](LICENSE).
