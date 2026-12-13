//! `scrobgoblin lastfm-auth`: obtain a per-user Last.fm session key via the
//! desktop auth flow (getToken -> user approves in browser -> getSession).

use crate::config::Config;
use crate::targets::lastfm::build_signature;
use anyhow::{anyhow, Result};
use std::collections::BTreeMap;

const LFM_BASE_URL: &str = "https://ws.audioscrobbler.com";

/// Sign `params`, add `format=json`, POST to `{base_url}/2.0/` and return the
/// parsed JSON body. Any non-2xx status or `error` field becomes an `Err`
/// carrying Last.fm's message.
async fn signed_call(
    base_url: &str,
    shared_secret: &str,
    mut params: BTreeMap<String, String>,
    client: &reqwest::Client,
) -> Result<serde_json::Value> {
    let api_sig = build_signature(&params, shared_secret);
    params.insert("api_sig".to_string(), api_sig);
    params.insert("format".to_string(), "json".to_string());

    let resp = client
        .post(format!("{}/2.0/", base_url))
        .form(&params)
        .send()
        .await?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let body: Option<serde_json::Value> = serde_json::from_str(&text).ok();

    if let Some(message) = body
        .as_ref()
        .filter(|b| b.get("error").is_some())
        .map(|b| b["message"].as_str().unwrap_or("unknown error"))
    {
        anyhow::bail!("Last.fm error: {}", message);
    }
    if !status.is_success() {
        anyhow::bail!("Last.fm error: HTTP {}: {}", status, text);
    }
    body.ok_or_else(|| anyhow!("Last.fm returned an unreadable response: {}", text))
}

pub async fn get_token(
    base_url: &str,
    api_key: &str,
    shared_secret: &str,
    client: &reqwest::Client,
) -> Result<String> {
    let mut params = BTreeMap::new();
    params.insert("method".to_string(), "auth.getToken".to_string());
    params.insert("api_key".to_string(), api_key.to_string());
    let body = signed_call(base_url, shared_secret, params, client).await?;
    body["token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("Last.fm response had no token"))
}

/// Returns `(username, session_key)`.
pub async fn get_session(
    base_url: &str,
    api_key: &str,
    shared_secret: &str,
    token: &str,
    client: &reqwest::Client,
) -> Result<(String, String)> {
    let mut params = BTreeMap::new();
    params.insert("method".to_string(), "auth.getSession".to_string());
    params.insert("api_key".to_string(), api_key.to_string());
    params.insert("token".to_string(), token.to_string());
    let body = signed_call(base_url, shared_secret, params, client).await?;
    let name = body["session"]["name"]
        .as_str()
        .ok_or_else(|| anyhow!("Last.fm response had no session name"))?;
    let key = body["session"]["key"]
        .as_str()
        .ok_or_else(|| anyhow!("Last.fm response had no session key"))?;
    Ok((name.to_string(), key.to_string()))
}

pub fn auth_url(api_key: &str, token: &str) -> String {
    format!("https://www.last.fm/api/auth/?api_key={api_key}&token={token}")
}

pub fn session_snippet(username: &str, session_key: &str) -> String {
    format!("# Last.fm user: {username}\n[users.lastfm]\nsession_key = \"{session_key}\"\n")
}

pub async fn run(cfg: &Config) -> Result<()> {
    let app = cfg.lastfm.as_ref().ok_or_else(|| {
        anyhow!("lastfm-auth needs a top-level [lastfm] section with api_key and shared_secret")
    })?;
    let client = reqwest::Client::new();

    let token = get_token(LFM_BASE_URL, &app.api_key, &app.shared_secret, &client).await?;
    println!("Open this URL, approve access, then press Enter:");
    println!("{}", auth_url(&app.api_key, &token));

    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;

    let (name, key) = get_session(
        LFM_BASE_URL,
        &app.api_key,
        &app.shared_secret,
        &token,
        &client,
    )
    .await?;
    println!();
    print!("{}", session_snippet(&name, &key));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::lastfm::build_signature;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn get_token_signs_request_and_returns_token() {
        let mut params = BTreeMap::new();
        params.insert("method".to_string(), "auth.getToken".to_string());
        params.insert("api_key".to_string(), "key".to_string());
        let sig = build_signature(&params, "secret");

        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/2.0/")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex("method=auth.getToken".into()),
                mockito::Matcher::Regex(format!("api_sig={sig}")),
            ]))
            .with_status(200)
            .with_body(r#"{"token":"tok123"}"#)
            .create_async()
            .await;

        let client = reqwest::Client::new();
        let token = get_token(&server.url(), "key", "secret", &client)
            .await
            .unwrap();
        assert_eq!(token, "tok123");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn get_session_returns_name_and_key() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/2.0/")
            .match_body(mockito::Matcher::Regex("method=auth.getSession".into()))
            .with_status(200)
            .with_body(r#"{"session":{"name":"paulg","key":"sk1","subscriber":0}}"#)
            .create_async()
            .await;

        let client = reqwest::Client::new();
        let (name, key) = get_session(&server.url(), "key", "secret", "tok", &client)
            .await
            .unwrap();
        assert_eq!(name, "paulg");
        assert_eq!(key, "sk1");
    }

    #[tokio::test]
    async fn get_session_signs_request_with_token() {
        // The signature covers api_key, method and token (not format/api_sig).
        let mut params = BTreeMap::new();
        params.insert("api_key".to_string(), "key".to_string());
        params.insert("method".to_string(), "auth.getSession".to_string());
        params.insert("token".to_string(), "tok".to_string());
        let sig = build_signature(&params, "secret");

        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", "/2.0/")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("method".into(), "auth.getSession".into()),
                mockito::Matcher::UrlEncoded("token".into(), "tok".into()),
                mockito::Matcher::UrlEncoded("api_key".into(), "key".into()),
                mockito::Matcher::UrlEncoded("api_sig".into(), sig),
            ]))
            .with_status(200)
            .with_body(r#"{"session":{"name":"paulg","key":"sk1","subscriber":0}}"#)
            .create_async()
            .await;

        let client = reqwest::Client::new();
        get_session(&server.url(), "key", "secret", "tok", &client)
            .await
            .unwrap();
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn get_session_unauthorized_token_errors() {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/2.0/")
            .with_status(403)
            .with_body(r#"{"error":14,"message":"This token has not been authorized"}"#)
            .create_async()
            .await;

        let client = reqwest::Client::new();
        let err = get_session(&server.url(), "key", "secret", "tok", &client)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not been authorized"), "{err}");
    }

    #[test]
    fn auth_url_format() {
        assert_eq!(
            auth_url("k", "t"),
            "https://www.last.fm/api/auth/?api_key=k&token=t"
        );
    }

    #[test]
    fn session_snippet_format() {
        assert_eq!(
            session_snippet("paulg", "sk1"),
            "# Last.fm user: paulg\n[users.lastfm]\nsession_key = \"sk1\"\n"
        );
    }
}
