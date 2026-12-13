use axum::{
    extract::{Multipart, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use std::sync::Arc;

use crate::{
    config::Config,
    sources, targets, threshold,
    users::{User, UserDirectory},
};

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub users: Arc<UserDirectory>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        // Navidrome uses ND_LISTENBRAINZ_BASEURL and calls the real LB API paths
        .route("/validate-token", get(validate_token_handler))
        .route("/1/validate-token", get(validate_token_handler))
        .route("/submit-listens", post(navidrome_handler))
        .route("/1/submit-listens", post(navidrome_handler))
        .route("/webhooks/plex/{token}", post(plex_handler))
        .route("/webhooks/plex", post(plex_missing_token_handler))
        .route("/webhooks/jellyfin", post(jellyfin_handler))
        .fallback(unmatched_handler)
        .with_state(state)
}

async fn unmatched_handler(req: Request) -> StatusCode {
    let path = req.uri().path();
    // Scrub the token segment from Plex webhook URLs to avoid logging credentials.
    let safe_path = if path.starts_with("/webhooks/plex/") {
        "/webhooks/plex/<token>"
    } else {
        path
    };
    eprintln!("[404] {} {}", req.method(), safe_path);
    StatusCode::NOT_FOUND
}

async fn validate_token_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let Some(user) = state.users.by_navidrome_token(navidrome_token(&headers)) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "code": 401,
                "message": "Token invalid.",
                "valid": false
            })),
        )
            .into_response();
    };
    println!("[REQ] GET /validate-token | {}", user.name);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "code": 200,
            "message": "Token valid.",
            "valid": true,
            "user_name": user.name
        })),
    )
        .into_response()
}

/// The token from `Authorization: Token <token>`, trimmed, or `None` when
/// the header is absent or uses another scheme. Which user (if any) it
/// belongs to is decided by `UserDirectory::by_navidrome_token`.
fn navidrome_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Token "))
        .map(str::trim)
}

fn token_matches(expected: Option<&str>, provided: &str) -> bool {
    match expected {
        None | Some("") => true, // not configured or misconfigured empty string — open
        Some(t) => t == provided,
    }
}

fn lb_ok() -> impl IntoResponse {
    (StatusCode::OK, Json(serde_json::json!({"status": "ok"})))
}

async fn navidrome_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<sources::navidrome::LbPayload>,
) -> impl IntoResponse {
    let Some(user) = state.users.by_navidrome_token(navidrome_token(&headers)) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"status": "error", "error": "invalid token"})),
        )
            .into_response();
    };
    if body.listen_type.as_deref() == Some("playing_now") {
        match sources::navidrome::parse_now_playing(&body) {
            Ok(event) => {
                println!(
                    "[REQ] playing_now | {} - {} | {}",
                    event.artist, event.track, user.name
                );
                tokio::spawn(targets::fan_out_now_playing(user, event));
            }
            Err(e) => eprintln!("[WARN] Navidrome now-playing parse error: {}", e),
        }
        return lb_ok().into_response();
    }
    let ts_info = body
        .payload
        .first()
        .map(|l| {
            format!(
                " listened_at={}",
                l.listened_at
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "none".into())
            )
        })
        .unwrap_or_default();
    println!(
        "[REQ] POST /1/submit-listens ({} listen(s)){} | {}",
        body.payload.len(),
        ts_info,
        user.name
    );
    match sources::navidrome::parse(&body) {
        Ok(event) if threshold::qualifies(&event) => {
            tokio::spawn(targets::fan_out(user, event));
            lb_ok().into_response()
        }
        Ok(_) => lb_ok().into_response(),
        Err(e) => {
            eprintln!("[WARN] Navidrome parse error: {}", e);
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"status": "error"})),
            )
                .into_response()
        }
    }
}

/// The user a Plex event belongs to, or `None` (logged as `[SKIP]`).
fn plex_user(state: &AppState, payload: &sources::plex::PlexPayload) -> Option<Arc<User>> {
    let title = payload.account_title();
    let user = state.users.by_plex_user(title);
    if user.is_none() {
        match title {
            // Debug-format the untrusted name so it can't forge log lines.
            Some(t) => eprintln!("[SKIP] plex: unknown user {:?}", t),
            None => eprintln!("[SKIP] plex: event has no Account title"),
        }
    }
    user
}

/// The user a Jellyfin event belongs to, or `None` (logged as `[SKIP]`).
fn jellyfin_user(
    state: &AppState,
    payload: &sources::jellyfin::JellyfinPayload,
) -> Option<Arc<User>> {
    let user = state.users.by_jellyfin_user(payload.user.as_deref());
    if user.is_none() {
        match payload.user.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            Some(n) => eprintln!("[SKIP] jellyfin: unknown user {:?}", n),
            None => eprintln!(
                "[SKIP] jellyfin: webhook has no User field — add \"User\": \"{{{{NotificationUsername}}}}\" to the webhook template"
            ),
        }
    }
    user
}

async fn plex_missing_token_handler() -> StatusCode {
    eprintln!(
        "[WARN] Plex webhook received at /webhooks/plex — update URL to /webhooks/plex/{{token}}"
    );
    StatusCode::NOT_FOUND
}

async fn plex_handler(
    State(state): State<AppState>,
    Path(url_token): Path<String>,
    mut multipart: Multipart,
) -> StatusCode {
    if !token_matches(state.cfg.plex.webhook_token.as_deref(), &url_token) {
        eprintln!("[WARN] Plex auth failed");
        return StatusCode::UNAUTHORIZED;
    }

    let mut payload_json: Option<String> = None;

    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("payload") {
            if let Ok(text) = field.text().await {
                payload_json = Some(text);
                break;
            }
        }
    }

    let json_str = match payload_json {
        Some(s) => s,
        None => {
            eprintln!("[WARN] Plex webhook missing payload field");
            return StatusCode::BAD_REQUEST;
        }
    };

    let plex_payload = match serde_json::from_str::<sources::plex::PlexPayload>(&json_str) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[WARN] Plex JSON parse error: {}", e);
            return StatusCode::BAD_REQUEST;
        }
    };

    match plex_payload.event.as_str() {
        "media.play" | "media.resume" => {
            match sources::plex::parse_now_playing(&plex_payload) {
                Ok(event) => {
                    if let Some(user) = plex_user(&state, &plex_payload) {
                        println!(
                            "[REQ] playing_now (plex) | {} - {} | {}",
                            event.artist, event.track, user.name
                        );
                        tokio::spawn(targets::fan_out_now_playing(user, event));
                    }
                }
                Err(e) => eprintln!("[WARN] Plex now-playing parse error: {}", e),
            }
            StatusCode::OK
        }
        "media.scrobble" => {
            match sources::plex::parse(&plex_payload) {
                Ok(event) if threshold::qualifies(&event) => {
                    if let Some(user) = plex_user(&state, &plex_payload) {
                        tokio::spawn(targets::fan_out(user, event));
                    }
                }
                Ok(_) => {}
                Err(e) => eprintln!("[WARN] Plex scrobble parse error: {}", e),
            }
            StatusCode::OK
        }
        _ => StatusCode::OK,
    }
}

async fn jellyfin_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<sources::jellyfin::JellyfinPayload>,
) -> StatusCode {
    let provided = headers
        .get("x-scroblin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !token_matches(state.cfg.jellyfin.webhook_token.as_deref(), provided) {
        eprintln!("[WARN] Jellyfin auth failed");
        return StatusCode::UNAUTHORIZED;
    }

    match body.notification_type.as_str() {
        "PlaybackStart" => {
            match sources::jellyfin::parse_now_playing(&body) {
                Ok(event) => {
                    if let Some(user) = jellyfin_user(&state, &body) {
                        println!(
                            "[REQ] playing_now (jellyfin) | {} - {} | {}",
                            event.artist, event.track, user.name
                        );
                        tokio::spawn(targets::fan_out_now_playing(user, event));
                    }
                }
                Err(e) => eprintln!("[WARN] Jellyfin now-playing parse error: {}", e),
            }
            StatusCode::OK
        }
        "PlaybackStop" => {
            match sources::jellyfin::parse(&body) {
                Ok(event) if threshold::qualifies(&event) => {
                    if let Some(user) = jellyfin_user(&state, &body) {
                        tokio::spawn(targets::fan_out(user, event));
                    }
                }
                Ok(_) => {}
                Err(e) if e.to_string().contains("position 0") => {}
                Err(e) => eprintln!("[WARN] Jellyfin scrobble parse error: {}", e),
            }
            StatusCode::OK
        }
        _ => StatusCode::OK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    const LEGACY_BASE: &str = "[server]\nport = 4567\n";
    const LEGACY_TARGETS: &str = r#"
[koito]
base_url = "http://k"
api_key = "k"
[listenbrainz]
user_token = "t"
[lastfm]
api_key = "a"
shared_secret = "s"
session_key = "k"
"#;
    const LEGACY_TARGETS_NOW_OFF: &str = r#"
[koito]
base_url = "http://k"
api_key = "k"
forward_now_playing = false
[listenbrainz]
user_token = "t"
forward_now_playing = false
[lastfm]
api_key = "a"
shared_secret = "s"
session_key = "k"
forward_now_playing = false
"#;

    fn app_from_toml(toml: &str) -> Router {
        let cfg: Config = toml::from_str(toml).expect("config should parse");
        let users = UserDirectory::from_config(&cfg, reqwest::Client::new())
            .expect("config should validate");
        build_router(AppState {
            cfg: Arc::new(cfg),
            users: Arc::new(users),
        })
    }

    fn test_app_plex_token(plex_token: Option<&str>) -> Router {
        let plex = match plex_token {
            Some(t) => format!("[plex]\nwebhook_token = \"{t}\"\n"),
            None => String::new(),
        };
        app_from_toml(&format!("{LEGACY_BASE}{plex}{LEGACY_TARGETS}"))
    }

    #[tokio::test]
    async fn plex_handler_rejects_wrong_url_token() {
        let app = test_app_plex_token(Some("secret"));
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/plex/wrong")
                    .header("content-type", "multipart/form-data; boundary=----boundary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn plex_handler_allows_when_no_token_configured() {
        let app = test_app_plex_token(None);
        // With no token configured, auth passes regardless of URL segment.
        // Multipart will be malformed so we get 400, but NOT 401.
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/plex/anything")
                    .header("content-type", "multipart/form-data; boundary=----boundary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn plex_handler_accepts_correct_url_token() {
        let app = test_app_plex_token(Some("secret"));
        // Correct token — auth passes. Multipart is malformed → 400, but NOT 401.
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/plex/secret")
                    .header("content-type", "multipart/form-data; boundary=----boundary")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
    }

    fn test_app_jellyfin_token(jellyfin_token: Option<&str>) -> Router {
        let jellyfin = match jellyfin_token {
            Some(t) => format!("[jellyfin]\nwebhook_token = \"{t}\"\n"),
            None => String::new(),
        };
        app_from_toml(&format!("{LEGACY_BASE}{jellyfin}{LEGACY_TARGETS}"))
    }

    #[tokio::test]
    async fn jellyfin_handler_rejects_wrong_header_token() {
        let app = test_app_jellyfin_token(Some("secret"));
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/jellyfin")
                    .header("content-type", "application/json")
                    .header("x-scroblin-token", "wrong")
                    .body(Body::from(
                        r#"{"NotificationType":"PlaybackStopped","Name":"Track"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn jellyfin_handler_rejects_missing_header_when_token_configured() {
        let app = test_app_jellyfin_token(Some("secret"));
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/jellyfin")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"NotificationType":"PlaybackStopped","Name":"Track"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn jellyfin_handler_allows_when_no_token_configured() {
        let app = test_app_jellyfin_token(None);
        // No token configured — auth passes regardless of header presence.
        // Valid minimal payload so deserialization succeeds and we get 200.
        let response = app
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/webhooks/jellyfin")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"NotificationType":"PlaybackStopped","Name":"Track"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn token_matches_allows_when_no_expected_token() {
        assert!(token_matches(None, "anything"));
        assert!(token_matches(None, ""));
    }

    #[test]
    fn token_matches_allows_when_tokens_match() {
        assert!(token_matches(Some("secret"), "secret"));
    }

    #[test]
    fn token_matches_rejects_when_tokens_differ() {
        assert!(!token_matches(Some("secret"), "wrong"));
        assert!(!token_matches(Some("secret"), ""));
    }

    #[test]
    fn token_matches_allows_when_empty_string_configured() {
        // Some("") is a misconfigured token — treated as open (same as None).
        assert!(token_matches(Some(""), ""));
        assert!(token_matches(Some(""), "anything"));
    }

    fn test_app_plex_nowplaying() -> Router {
        // All forward_now_playing flags set to false so fan_out_now_playing
        // does not make real HTTP calls during tests.
        app_from_toml(&format!("{LEGACY_BASE}{LEGACY_TARGETS_NOW_OFF}"))
    }

    fn plex_nowplaying_request(event_type: &str) -> http::Request<Body> {
        let json = format!(
            r#"{{"event":"{}","Metadata":{{"grandparentTitle":"Radiohead","parentTitle":"OK Computer","title":"Karma Police","duration":264000}}}}"#,
            event_type
        );
        let body = format!(
            "--testboundary\r\nContent-Disposition: form-data; name=\"payload\"\r\n\r\n{}\r\n--testboundary--",
            json
        );
        http::Request::builder()
            .method("POST")
            .uri("/webhooks/plex/open")
            .header("content-type", "multipart/form-data; boundary=testboundary")
            .body(Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn plex_handler_returns_200_for_media_play() {
        let app = test_app_plex_nowplaying();
        let response = app
            .oneshot(plex_nowplaying_request("media.play"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn plex_handler_returns_200_for_media_resume() {
        let app = test_app_plex_nowplaying();
        let response = app
            .oneshot(plex_nowplaying_request("media.resume"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn plex_handler_returns_200_for_unrecognised_event() {
        let app = test_app_plex_nowplaying();
        let response = app
            .oneshot(plex_nowplaying_request("media.stop"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    // ---- multi-user routing ----

    const KOITO_PATH: &str = "/apis/listenbrainz/1/submit-listens";

    const JELLYFIN_TOKEN: &str = "jf-secret";

    fn multi_user_toml(koito_url: &str) -> String {
        format!(
            r#"
[server]
port = 1
[plex]
webhook_token = "open"
[jellyfin]
webhook_token = "{JELLYFIN_TOKEN}"
[[users]]
name = "paul"
navidrome_token = "tok-paul"
plex_user = "paulg"
jellyfin_user = "paul"
  [users.koito]
  base_url = "{koito_url}"
  api_key = "koito-paul"
  forward_now_playing = true
[[users]]
name = "sam"
navidrome_token = "tok-sam"
plex_user = "sam"
jellyfin_user = "sam"
  [users.koito]
  base_url = "{koito_url}"
  api_key = "koito-sam"
  forward_now_playing = true
"#
        )
    }

    async fn koito_mock(server: &mut mockito::Server, api_key: &str, hits: usize) -> mockito::Mock {
        server
            .mock("POST", KOITO_PATH)
            .match_header("authorization", format!("Token {api_key}").as_str())
            .with_status(200)
            .expect(hits)
            .create_async()
            .await
    }

    /// Fan-out is spawned, so poll until the mock has been hit (up to 2 s).
    async fn wait_until_matched(m: &mockito::Mock) {
        for _ in 0..100 {
            if m.matched_async().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("mock was not matched within 2 s");
    }

    /// Give any (unwanted) spawned fan-out time to run, then check the mock.
    async fn assert_no_fanout(m: &mockito::Mock) {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        m.assert_async().await;
    }

    const NAVIDROME_SCROBBLE: &str = r#"{"listen_type":"single","payload":[{"listened_at":1700000000,"track_metadata":{"artist_name":"Radiohead","track_name":"Karma Police","additional_info":{"duration":264}}}]}"#;

    fn navidrome_request(auth: Option<&str>) -> http::Request<Body> {
        let mut b = http::Request::builder()
            .method("POST")
            .uri("/1/submit-listens")
            .header("content-type", "application/json");
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        b.body(Body::from(NAVIDROME_SCROBBLE)).unwrap()
    }

    fn validate_request(auth: &str) -> http::Request<Body> {
        http::Request::builder()
            .method("GET")
            .uri("/1/validate-token")
            .header("authorization", auth)
            .body(Body::empty())
            .unwrap()
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn plex_scrobble_request(account: Option<&str>) -> http::Request<Body> {
        plex_request("media.scrobble", account)
    }

    fn plex_request(event: &str, account: Option<&str>) -> http::Request<Body> {
        let account = account
            .map(|t| format!(r#","Account":{{"title":"{t}"}}"#))
            .unwrap_or_default();
        let json = format!(
            r#"{{"event":"{event}","Metadata":{{"grandparentTitle":"Radiohead","parentTitle":"OK Computer","title":"Karma Police","duration":264000}}{account}}}"#
        );
        let body = format!(
            "--testboundary\r\nContent-Disposition: form-data; name=\"payload\"\r\n\r\n{json}\r\n--testboundary--"
        );
        http::Request::builder()
            .method("POST")
            .uri("/webhooks/plex/open")
            .header("content-type", "multipart/form-data; boundary=testboundary")
            .body(Body::from(body))
            .unwrap()
    }

    fn jellyfin_stop_request(user: Option<&str>) -> http::Request<Body> {
        jellyfin_request("PlaybackStop", user)
    }

    /// A Jellyfin webhook carrying the multi-user fixture's token header.
    fn jellyfin_request(notification: &str, user: Option<&str>) -> http::Request<Body> {
        let user = user
            .map(|u| format!(r#","User":"{u}""#))
            .unwrap_or_default();
        let json = format!(
            r#"{{"NotificationType":"{notification}","Artist":"Radiohead","Album":"OK Computer","Name":"Karma Police","RunTimeTicks":2640000000,"PlaybackPositionTicks":2600000000{user}}}"#
        );
        http::Request::builder()
            .method("POST")
            .uri("/webhooks/jellyfin")
            .header("content-type", "application/json")
            .header("x-scroblin-token", JELLYFIN_TOKEN)
            .body(Body::from(json))
            .unwrap()
    }

    #[tokio::test]
    async fn navidrome_scrobble_goes_only_to_token_owner() {
        let mut server = mockito::Server::new_async().await;
        let paul = koito_mock(&mut server, "koito-paul", 0).await;
        let sam = koito_mock(&mut server, "koito-sam", 1).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(navidrome_request(Some("Token tok-sam")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await["status"], "ok");
        wait_until_matched(&sam).await;
        assert_no_fanout(&paul).await;
        sam.assert_async().await;
    }

    #[tokio::test]
    async fn navidrome_unknown_token_401() {
        let app = app_from_toml(&multi_user_toml("http://localhost:1"));
        let response = app
            .oneshot(navidrome_request(Some("Token nobody")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = body_json(response).await;
        assert_eq!(body["status"], "error");
        assert_eq!(body["error"], "invalid token");
    }

    #[tokio::test]
    async fn navidrome_missing_header_401() {
        let app = app_from_toml(&multi_user_toml("http://localhost:1"));
        let response = app.oneshot(navidrome_request(None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn navidrome_token_with_padding_matches() {
        let mut server = mockito::Server::new_async().await;
        let sam = koito_mock(&mut server, "koito-sam", 1).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(navidrome_request(Some("Token  tok-sam ")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&sam).await;
    }

    #[tokio::test]
    async fn validate_token_returns_user_name() {
        let app = app_from_toml(&multi_user_toml("http://localhost:1"));
        let response = app
            .oneshot(validate_request("Token tok-sam"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["user_name"], "sam");
        assert_eq!(body["valid"], true);
    }

    #[tokio::test]
    async fn validate_token_unknown_token_401() {
        let app = app_from_toml(&multi_user_toml("http://localhost:1"));
        let response = app.oneshot(validate_request("Token nobody")).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(body_json(response).await["valid"], false);
    }

    #[tokio::test]
    async fn validate_token_legacy_returns_scrobgoblin() {
        let app = app_from_toml(&format!("{LEGACY_BASE}{LEGACY_TARGETS}"));
        let response = app
            .oneshot(validate_request("Token whatever"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await["user_name"], "scrobgoblin");
    }

    #[tokio::test]
    async fn plex_scrobble_routes_by_account_title_case_insensitive() {
        let mut server = mockito::Server::new_async().await;
        let paul = koito_mock(&mut server, "koito-paul", 1).await;
        let sam = koito_mock(&mut server, "koito-sam", 0).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(plex_scrobble_request(Some("PAULG")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&paul).await;
        assert_no_fanout(&sam).await;
        paul.assert_async().await;
    }

    #[tokio::test]
    async fn plex_unknown_account_200_no_fanout() {
        let mut server = mockito::Server::new_async().await;
        let any = server
            .mock("POST", KOITO_PATH)
            .expect(0)
            .create_async()
            .await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(plex_scrobble_request(Some("stranger")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_no_fanout(&any).await;
    }

    #[tokio::test]
    async fn plex_missing_account_200_no_fanout() {
        let mut server = mockito::Server::new_async().await;
        let any = server
            .mock("POST", KOITO_PATH)
            .expect(0)
            .create_async()
            .await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app.oneshot(plex_scrobble_request(None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_no_fanout(&any).await;
    }

    #[tokio::test]
    async fn jellyfin_scrobble_routes_by_user() {
        let mut server = mockito::Server::new_async().await;
        let paul = koito_mock(&mut server, "koito-paul", 0).await;
        let sam = koito_mock(&mut server, "koito-sam", 1).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(jellyfin_stop_request(Some("Sam")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&sam).await;
        assert_no_fanout(&paul).await;
        sam.assert_async().await;
    }

    #[tokio::test]
    async fn jellyfin_missing_user_200_no_fanout() {
        let mut server = mockito::Server::new_async().await;
        let any = server
            .mock("POST", KOITO_PATH)
            .expect(0)
            .create_async()
            .await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app.oneshot(jellyfin_stop_request(None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_no_fanout(&any).await;
    }

    #[tokio::test]
    async fn legacy_plex_scrobble_reaches_single_user() {
        let mut server = mockito::Server::new_async().await;
        let m = server
            .mock("POST", KOITO_PATH)
            .match_header("authorization", "Token legacy-key")
            .with_status(200)
            .expect(1)
            .create_async()
            .await;
        let url = server.url();
        let app = app_from_toml(&format!(
            "{LEGACY_BASE}[koito]\nbase_url = \"{url}\"\napi_key = \"legacy-key\"\n"
        ));
        let response = app.oneshot(plex_scrobble_request(None)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&m).await;
        m.assert_async().await;
    }

    // ---- legacy Navidrome auth over HTTP ----

    fn legacy_navidrome_app() -> Router {
        // No targets, so an accepted scrobble fans out to nobody.
        app_from_toml("[server]\nport = 1\nwebhook_token = \"legacy-secret\"\n")
    }

    #[tokio::test]
    async fn legacy_navidrome_right_token_200() {
        let response = legacy_navidrome_app()
            .oneshot(navidrome_request(Some("Token legacy-secret")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await["status"], "ok");
    }

    #[tokio::test]
    async fn legacy_navidrome_wrong_token_401() {
        let response = legacy_navidrome_app()
            .oneshot(navidrome_request(Some("Token wrong")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn legacy_navidrome_missing_header_401() {
        let response = legacy_navidrome_app()
            .oneshot(navidrome_request(None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    // ---- multi-user Jellyfin: unidentified plays reach nobody ----

    async fn jellyfin_user_reaches_nobody(user: &str) {
        let mut server = mockito::Server::new_async().await;
        let any = server
            .mock("POST", KOITO_PATH)
            .expect(0)
            .create_async()
            .await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(jellyfin_stop_request(Some(user)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_no_fanout(&any).await;
    }

    #[tokio::test]
    async fn jellyfin_unknown_user_200_no_fanout() {
        jellyfin_user_reaches_nobody("stranger").await;
    }

    #[tokio::test]
    async fn jellyfin_empty_user_200_no_fanout() {
        jellyfin_user_reaches_nobody("").await;
    }

    // ---- multi-user now-playing routing ----

    async fn koito_now_playing_mock(
        server: &mut mockito::Server,
        api_key: &str,
        hits: usize,
    ) -> mockito::Mock {
        server
            .mock("POST", KOITO_PATH)
            .match_header("authorization", format!("Token {api_key}").as_str())
            .match_body(mockito::Matcher::Regex(
                r#""listen_type":"playing_now""#.into(),
            ))
            .with_status(200)
            .expect(hits)
            .create_async()
            .await
    }

    #[tokio::test]
    async fn plex_now_playing_goes_only_to_account_owner() {
        let mut server = mockito::Server::new_async().await;
        let paul = koito_now_playing_mock(&mut server, "koito-paul", 1).await;
        let sam = koito_now_playing_mock(&mut server, "koito-sam", 0).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(plex_request("media.play", Some("paulg")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&paul).await;
        assert_no_fanout(&sam).await;
        paul.assert_async().await;
    }

    #[tokio::test]
    async fn jellyfin_now_playing_goes_only_to_user() {
        let mut server = mockito::Server::new_async().await;
        let paul = koito_now_playing_mock(&mut server, "koito-paul", 0).await;
        let sam = koito_now_playing_mock(&mut server, "koito-sam", 1).await;
        let app = app_from_toml(&multi_user_toml(&server.url()));
        let response = app
            .oneshot(jellyfin_request("PlaybackStart", Some("sam")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        wait_until_matched(&sam).await;
        assert_no_fanout(&paul).await;
        sam.assert_async().await;
    }
}
