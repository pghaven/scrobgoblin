# Multi-User Support — Design

**Date:** 2026-12-13
**Status:** Draft, awaiting approval

## Intent

Scrobgoblin was built for one listener: every play that reaches it is sent to one set of target accounts. Paul's family now uses the same Navidrome/Plex/Jellyfin servers, and each person should scrobble to **their own** Koito / ListenBrainz / Last.fm accounts. Doing this also makes Scrobgoblin useful to other self-hosters, who almost always have more than one person on their media server.

Paul sets every user up himself. Low resource usage is the project's defining property and must be kept. A web admin UI may come later, but not now.

## Goals

- Several users, each with their own, independently optional, set of targets.
- Each incoming play is attributed to a user from data the source already sends, and fanned out **only** to that user's targets.
- All user setup lives in `config.toml`; adding a user is "edit the file, restart the container".
- A built-in way to obtain a Last.fm session key, so a user can be set up without external scripts.
- Existing single-user `config.toml` files keep working unchanged.
- No new runtime dependencies; idle memory stays in the current ~8 MB range.

## Non-goals

- Web-based administration, self-service sign-up, or user-facing account linking (possible future work).
- Hot reload of config (restart is acceptable).
- Secret indirection (env-var substitution, `_FILE` secrets). Worth a later issue for open-source users.
- Changing the source plug-in architecture (that is issue #10).

## Anti-goals (a failure even if it "works")

- **A play scrobbled to the wrong person's account.** Misattribution is worse than a dropped scrobble. In multi-user mode an unidentified play is never sent to a "default" user.
- A noticeable increase in memory, CPU, image size, or dependencies.
- Breaking or silently changing behavior of an existing single-user deployment.

## Constraints and facts the design rests on

- **Navidrome** is per-user by design: each Navidrome user enters a "ListenBrainz token" in their own profile, and Navidrome sends it as `Authorization: Token <token>` on `/1/validate-token` and `/1/submit-listens`. Scrobgoblin's existing `server.webhook_token` works only because it equals Paul's token. A per-user token therefore identifies the user with no change on Navidrome's side.
- **Plex** webhooks are attached to the owner's account (Plex Pass) and fire for the owner and for shared/managed users on their server. The payload's `Account.title` is the user's name. `Account.id` is unreliable for this — it is `1` for the server owner — so match on `title`. Guest access can produce an empty `Account`; such plays are unidentified.
- **Jellyfin**'s webhook plugin exposes `{{NotificationUsername}}` in templates. Only flat `{{expression}}` placeholders work (see CLAUDE.md), which is all that is needed.
- **Last.fm** credentials split in two: `api_key` + `shared_secret` identify the *application* (one per installation); `session_key` identifies the *user* and can only be obtained via a browser authorization (`auth.getToken` → user approves at last.fm → `auth.getSession`).
- **ListenBrainz** `user_token` and **Koito** `api_key` are per user.

## Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **A (chosen)** | `[[users]]` array in `config.toml`, plus a `lastfm-auth` subcommand | Zero runtime cost, no new deps, config stays a readable file. Adding a user needs a file edit + restart. |
| B | SQLite user store with `scrobgoblin user add …` admin commands | Lays groundwork for a web UI now, but adds a DB dependency, migrations, a data volume, and secrets in a DB — cost paid for an uncertain future. |
| C | One container per user | No code change, but impossible for Plex: one owner webhook carries every user's plays, so routing must happen inside Scrobgoblin anyway. |

**Chosen: A** (Paul, 2026-12-13). To keep B reachable later, all user lookup goes through one internal component (`UserDirectory`, below) that a DB-backed implementation could later replace without touching sources or targets.

## Design

### Configuration

Multi-user mode is enabled by the presence of one or more `[[users]]` entries.

```toml
[server]
port = 4567

[plex]
webhook_token = "plex-secret"        # unchanged: authenticates the webhook URL

[jellyfin]
webhook_token = "jellyfin-secret"    # unchanged: X-Scroblin-Token header

[lastfm]                             # application credentials only, shared by all users
api_key       = "..."
shared_secret = "..."

[[users]]
name            = "paul"
navidrome_token = "random-string-1"  # what this person enters in Navidrome → Personal → ListenBrainz
plex_user       = "paulg"            # matches Plex Account.title (case-insensitive)
jellyfin_user   = "paul"             # matches Jellyfin NotificationUsername (case-insensitive)

  [users.listenbrainz]
  user_token = "..."
  # forward_now_playing = true

  [users.koito]
  base_url = "https://koito.example.com"
  api_key  = "..."
  # forward_now_playing = false

  [users.lastfm]
  session_key = "..."                # from `scrobgoblin lastfm-auth`
  # forward_now_playing = true

[[users]]
name            = "sam"
navidrome_token = "random-string-2"
  [users.listenbrainz]
  user_token = "..."
```

- Every source identifier (`navidrome_token`, `plex_user`, `jellyfin_user`) is optional — a user only needs the ones for servers they use.
- Every per-user target section is optional, with the same `forward_now_playing` defaults as today (Koito off, ListenBrainz and Last.fm on).
- `name` is required; it is used in logs and returned to Navidrome by `validate-token`.
- `navidrome_token` is a random string Paul generates (e.g. `openssl rand -hex 16`), **not** the user's real ListenBrainz token.

### Single-user (legacy) mode

If there are no `[[users]]`, behavior is exactly as today: the top-level `[koito]`, `[listenbrainz]`, `[lastfm]` sections (with `[lastfm].session_key`) and `server.webhook_token` describe one implicit user who matches every play from every source. No existing config needs to change.

### Startup validation (fail fast, with a clear message)

In multi-user mode the process refuses to start if:

- a top-level `[koito]` or `[listenbrainz]` section is present, or `[lastfm]` contains a `session_key` (ambiguous: whose is it?);
- `server.webhook_token` is set (Navidrome auth now comes from each user's `navidrome_token`; the message tells the admin to move it to a user);
- any user has `[users.lastfm]` but there is no top-level `[lastfm]` with `api_key` + `shared_secret`;
- two users share a `name`, `navidrome_token`, `plex_user`, or `jellyfin_user` (the last two compared case-insensitively);
- a `navidrome_token` is empty.

A user with no targets is allowed but logged as a warning. The startup log lists each user and their targets, e.g. `User paul: Koito, ListenBrainz, Last.fm`.

### User resolution per source

| Source | Identity | Unidentified play |
|---|---|---|
| Navidrome | `Authorization: Token` matched exactly against `navidrome_token` | `401`, same body as today's auth failure. Navidrome shows the link as failed, which is the right feedback. |
| Plex | `Account.title`, case-insensitive, against `plex_user` (URL token still checked first) | `200`, logged `[SKIP] plex: unknown user "<title>"` |
| Jellyfin | New template field `User` (`{{NotificationUsername}}`), case-insensitive, against `jellyfin_user` (header token still checked first) | `200`, logged `[SKIP] jellyfin: unknown user "<name>"` |

Plex and Jellyfin return `200` for unknown users so their servers don't retry; dropping is intentional (see anti-goals). In legacy mode the implicit user matches everything, so these columns don't apply.

`validate-token` returns the resolved user's `name` as `user_name` (legacy mode keeps `"scrobgoblin"`).

The Jellyfin template documented in `CLAUDE.md` and the README gains one line:

```json
"User": "{{NotificationUsername}}",
```

### Internal structure

- **`UserDirectory`** — built once at startup from config. Holds each `User { name, targets: Vec<Arc<dyn ScrobbleTarget>> }` and three lookup maps (Navidrome token → user, lowercase Plex name → user, lowercase Jellyfin name → user). Exposes `by_navidrome_token`, `by_plex_user`, `by_jellyfin_user`; in legacy mode each returns the implicit user. This is the seam a future DB-backed store would replace.
- `AppState` holds `Arc<UserDirectory>` instead of a flat `targets` list. Handlers resolve the user, then call the existing `fan_out` / `fan_out_now_playing` with **that user's** targets. `dispatch`, `fan_out`, the retry policy, and the `ScrobbleTarget` trait are unchanged.
- Target construction: `build_targets` becomes per-user. The Last.fm target is built from the shared app credentials plus the user's `session_key`. A single `reqwest::Client` is still shared by all targets.
- Parsers gain the user field (`PlexPayload.Account.title`, `JellyfinPayload.User`) but stay pure; resolution happens in the router.
- Every `[REQ]`, `[OK]`, `[FAIL]`, `[NOW-FAIL]`, `[SKIP]` log line for a play includes the user's name.

### `scrobgoblin lastfm-auth`

A subcommand of the same binary, parsed from `std::env::args` (no CLI-parsing dependency):

1. Read `config.toml` from the current directory; require top-level `[lastfm]` `api_key` + `shared_secret`.
2. Call `auth.getToken` (signed), print `https://www.last.fm/api/auth/?api_key=…&token=…`.
3. Wait for Enter while the user approves in a browser (on whichever device they're on).
4. Call `auth.getSession` (signed), print the Last.fm username and the `session_key`, formatted as a ready-to-paste `[users.lastfm]` snippet.

Run in Docker as: `docker exec -it scrobgoblin sh -c 'cd /conf && /app/scrobgoblin lastfm-auth'`. Signing reuses the existing `BTreeMap` + MD5 signature code in `src/targets/lastfm.rs`.

### Resource impact

No new crates. Per user: a few small structs and `Arc`s in memory; one shared HTTP client and connection pool. The request path adds one `HashMap` lookup.

## Testing

- Config parsing: legacy config unchanged; multi-user config; every startup-validation error above.
- `UserDirectory`: lookups by each identifier, case-insensitivity, legacy implicit-user behavior.
- Router (using the existing `CountingTarget` pattern): a play from each source reaches only the right user's targets; unknown users give `401` (Navidrome) / `200` with no fan-out (Plex, Jellyfin); `validate-token` returns the user's name.
- Parsers: Plex `Account.title` and Jellyfin `User` are extracted; missing fields parse as `None`.
- `lastfm-auth`: `auth.getToken` / `auth.getSession` requests and signatures against `mockito`.

## Rollout on Paul's server

1. **Verify the user fields against real payloads first** (designer's call). Plex and Jellyfin have not been production-tested even in single-user mode (HANDOFF next steps). Before relying on multi-user routing, capture one real webhook per source and per user type: Plex owner, Plex shared/managed user, and Jellyfin `PlaybackStart`/`PlaybackStop`. Confirm `Account.title` and `User` hold what this design assumes. Misattribution is the main anti-goal, so this check gates go-live.
2. **Migrate without touching Paul's Navidrome profile** (designer's call). Paul's `[[users]]` entry reuses his current `server.webhook_token` value as his `navidrome_token`, and `server.webhook_token` is removed in the same edit. His Navidrome keeps working without re-linking. The README's migration section describes this path for any existing single-user deployment.
3. Generate a `navidrome_token` for each family member. Each person enters theirs in Navidrome → Personal → ListenBrainz.

## Documentation

`config.toml.example` (multi-user example plus legacy note; also correct the stale line saying `server.webhook_token` should equal `ND_LISTENBRAINZ_APIKEY`, since Navidrome's ListenBrainz token is set per user in their profile), README (multi-user setup: per-user Navidrome token, Plex `Account.title`, Jellyfin template line, `lastfm-auth`), `CLAUDE.md`, `HANDOFF.md`, `ROADMAP.md`.

## Relationship to open issues

- **#10 (source extensibility):** not a prerequisite. "Which user is this?" becomes one more thing each source must answer; when #10 designs a source trait, user extraction belongs on it.
- **#7 / #8 (now-playing page, Homepage widget):** will need now-playing state keyed by user; this design makes the user available at the point of fan-out.
- **#2 (structured logging):** `user` becomes one of the standard fields.

## Left to the builder

- Exact struct and module names (e.g. `src/users.rs`), and how the user's name reaches the log lines (field on the event vs. carried by the target).
- Whether legacy mode is represented as a single synthesized `[[users]]` entry or as a separate variant inside `UserDirectory`.
- Error message wording.
