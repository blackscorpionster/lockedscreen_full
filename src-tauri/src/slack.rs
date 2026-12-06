use std::collections::HashMap;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::StatusCode;
use reqwest::header::{HeaderValue, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use url::Url;

const CLIENT_ID: Option<&str> = option_env!("SLACK_CLIENT_ID");
const PORT: u16 = 53682;
const CALLBACK_PATH: &str = "/slack/callback";
const REDIRECT_URI: &str = "http://localhost:53682/slack/callback";
const USER_SCOPES: &str = "users.profile:write,users.profile:read,emoji:read";
const AUTHORIZE_URL: &str = "https://slack.com/oauth/v2/authorize";
const ACCESS_URL: &str = "https://slack.com/api/oauth.v2.access";
const REVOKE_URL: &str = "https://slack.com/api/auth.revoke";
const PROFILE_SET_URL: &str = "https://slack.com/api/users.profile.set";
const PROFILE_GET_URL: &str = "https://slack.com/api/users.profile.get";
const EMOJI_LIST_URL: &str = "https://slack.com/api/emoji.list";
const KEYRING_SERVICE: &str = "com.ttg.toilet-break";
const KEYRING_USER: &str = "slack";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SLACK_API_TIMEOUT: Duration = Duration::from_secs(15);
const REFRESH_MARGIN_SECS: u64 = 5 * 60;
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);
const SIGN_IN_EXPIRED: &str = "Your Slack sign-in expired. Connect Slack again.";

/// Slack refresh tokens work once, so every read-refresh-write of the saved
/// session holds this lock. Two quick status updates can't spend the same token.
static SESSION_LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Serialize, Deserialize)]
struct SlackSession {
    team_id: String,
    team_name: String,
    user_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub emoji: String,
    /// Unix seconds when Slack clears the status by itself, or `None` for never.
    pub expires_at: Option<u64>,
}

impl Status {
    pub fn cleared() -> Self {
        Status {
            text: String::new(),
            emoji: String::new(),
            expires_at: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackConnection {
    team_name: String,
}

impl SlackSession {
    fn needs_refresh(&self, now: u64) -> bool {
        self.refresh_token.is_some()
            && self
                .expires_at
                .is_some_and(|at| at <= now + REFRESH_MARGIN_SECS)
    }

    fn connection(&self) -> SlackConnection {
        SlackConnection {
            team_name: self.team_name.clone(),
        }
    }
}

pub(crate) async fn connect() -> Result<SlackConnection, String> {
    let client_id = CLIENT_ID.filter(|id| !id.is_empty()).ok_or(
        "This build has no Slack client ID. Add SLACK_CLIENT_ID=<your Slack app's client ID> to src-tauri/.env, then rebuild.",
    )?;
    let listeners = bind_loopback(PORT).await?;
    let (mut browser, session) = sign_in(listeners, client_id, |url| {
        tauri_plugin_opener::open_url(url, None::<&str>)
            .map_err(|e| format!("Couldn't open your browser: {e}"))
    })
    .await?;
    let result = match session {
        Ok(session) => {
            let connection = session.connection();
            let _guard = SESSION_LOCK.lock().await;
            blocking(move || save_session(KEYRING_USER, &session))
                .await
                .map(|()| connection)
        }
        Err(e) => Err(e),
    };
    respond(&mut browser, result.is_ok()).await;
    result
}

#[tauri::command]
pub async fn slack_connection() -> Result<Option<SlackConnection>, String> {
    let session = blocking(|| load_session(KEYRING_USER)).await?;
    Ok(session.map(|s| s.connection()))
}

#[tauri::command]
pub async fn slack_disconnect() -> Result<(), String> {
    let _guard = SESSION_LOCK.lock().await;
    if let Ok(Some(session)) = blocking(|| load_session(KEYRING_USER)).await {
        let _ = reqwest::Client::new()
            .post(REVOKE_URL)
            .bearer_auth(&session.access_token)
            .timeout(SLACK_API_TIMEOUT)
            .send()
            .await;
    }
    blocking(|| delete_session(KEYRING_USER)).await
}

pub(crate) async fn set_status(status: &Status) -> Result<(), StatusFailure> {
    with_token(|token| async move { post_status(&token, status).await }).await
}

/// What Slack shows as the user's status right now, ready for display.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackStatus {
    text: String,
    /// The emoji as a character when Slack names its Unicode code points,
    /// otherwise Slack's `:shortcode:`, as for a workspace's custom emoji.
    emoji: String,
    /// Unix seconds, or `None` when the status never expires.
    expires_at: Option<u64>,
}

#[tauri::command]
pub async fn slack_current_status() -> Result<Option<SlackStatus>, String> {
    match with_token(|token| async move { get_status(&token).await }).await {
        Ok(status) => Ok(Some(status)),
        Err(StatusFailure::NotConnected) => Ok(None),
        Err(failure) => Err(failure.into_message()),
    }
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEmoji {
    name: String,
    url: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CustomEmojiList {
    Ready { emoji: Vec<CustomEmoji> },
    /// The saved sign-in predates the `emoji:read` scope.
    NeedsReconnect,
    NotConnected,
}

#[tauri::command]
pub async fn slack_custom_emoji() -> Result<CustomEmojiList, String> {
    match with_token(|token| async move { get_custom_emoji(&token).await }).await {
        Err(StatusFailure::NotConnected) => Ok(CustomEmojiList::NotConnected),
        Err(failure) => Err(failure.into_message()),
        Ok(list) => Ok(list),
    }
}

async fn get_custom_emoji(token: &str) -> Result<CustomEmojiList, StatusFailure> {
    let response = reqwest::Client::new()
        .get(EMOJI_LIST_URL)
        .bearer_auth(token)
        .timeout(SLACK_API_TIMEOUT)
        .send()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't reach Slack: {e}")))?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(StatusFailure::RateLimited(retry_after(
            response.headers().get(RETRY_AFTER),
        )));
    }
    let body = response
        .error_for_status()
        .map_err(|e| StatusFailure::Failed(format!("Slack refused to share its emoji: {e}")))?
        .bytes()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't read Slack's reply: {e}")))?;
    parse_emoji_list(&body)
}

#[derive(Deserialize)]
struct EmojiListReply {
    emoji: HashMap<String, String>,
}

/// Slack lists an alias as `alias:<name>`. Aliases of custom emoji get the
/// original's image. Aliases of standard emoji are dropped, because the
/// picker already has the standard emoji.
fn parse_emoji_list(body: &[u8]) -> Result<CustomEmojiList, StatusFailure> {
    let unexpected =
        |e: serde_json::Error| StatusFailure::Failed(format!("Slack sent an unexpected reply: {e}"));
    let status: ApiStatus = serde_json::from_slice(body).map_err(unexpected)?;
    match status.error {
        _ if status.ok => {}
        Some(error) if error == "token_expired" => return Err(StatusFailure::TokenExpired),
        Some(error) if error == "missing_scope" => return Ok(CustomEmojiList::NeedsReconnect),
        error => {
            return Err(StatusFailure::Failed(format!(
                "Slack didn't share its emoji: {}",
                error.as_deref().unwrap_or("unknown_error")
            )));
        }
    }
    let listed = serde_json::from_slice::<EmojiListReply>(body)
        .map_err(unexpected)?
        .emoji;
    let mut emoji: Vec<CustomEmoji> = listed
        .iter()
        .filter_map(|(name, value)| {
            let url = match value.strip_prefix("alias:") {
                Some(original) => listed.get(original)?,
                None => value,
            };
            (!url.starts_with("alias:")).then(|| CustomEmoji {
                name: name.clone(),
                url: url.clone(),
            })
        })
        .collect();
    emoji.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(CustomEmojiList::Ready { emoji })
}

/// Runs a Slack call with a current access token, renewing the token first
/// when it's about to expire, or once when Slack reports it expired.
async fn with_token<T, F, Fut>(call: F) -> Result<T, StatusFailure>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<T, StatusFailure>>,
{
    let _guard = SESSION_LOCK.lock().await;
    let mut session = blocking(|| load_session(KEYRING_USER))
        .await
        .map_err(StatusFailure::Failed)?
        .ok_or(StatusFailure::NotConnected)?;
    if session.needs_refresh(unix_now()) {
        session = refresh(session).await.map_err(StatusFailure::Failed)?;
    }
    match call(session.access_token.clone()).await {
        Err(StatusFailure::TokenExpired) if session.refresh_token.is_some() => {
            session = refresh(session).await.map_err(StatusFailure::Failed)?;
            call(session.access_token).await
        }
        Err(StatusFailure::TokenExpired) => {
            blocking(|| delete_session(KEYRING_USER))
                .await
                .map_err(StatusFailure::Failed)?;
            Err(StatusFailure::Failed(SIGN_IN_EXPIRED.into()))
        }
        result => result,
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum StatusFailure {
    NotConnected,
    TokenExpired,
    RateLimited(Duration),
    Failed(String),
}

impl StatusFailure {
    pub(crate) fn into_message(self) -> String {
        match self {
            StatusFailure::NotConnected => "Slack isn't connected.".into(),
            StatusFailure::TokenExpired => "Slack didn't update your status: token_expired".into(),
            StatusFailure::RateLimited(wait) => format!(
                "Slack is limiting status updates. Try again in {} s.",
                wait.as_secs()
            ),
            StatusFailure::Failed(message) => message,
        }
    }
}

/// Reads a 429's `Retry-After` seconds, falling back to a full rate-limit
/// window when Slack leaves it out or sends something unreadable.
fn retry_after(value: Option<&HeaderValue>) -> Duration {
    value
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_RETRY_AFTER)
}

async fn post_status(token: &str, status: &Status) -> Result<(), StatusFailure> {
    let response = reqwest::Client::new()
        .post(PROFILE_SET_URL)
        .bearer_auth(token)
        .timeout(SLACK_API_TIMEOUT)
        .json(&profile_update(status))
        .send()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't reach Slack: {e}")))?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(StatusFailure::RateLimited(retry_after(
            response.headers().get(RETRY_AFTER),
        )));
    }
    let body = response
        .error_for_status()
        .map_err(|e| StatusFailure::Failed(format!("Slack refused the status update: {e}")))?
        .bytes()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't read Slack's reply: {e}")))?;
    parse_status_reply(&body)
}

fn profile_update(status: &Status) -> serde_json::Value {
    serde_json::json!({
        "profile": {
            "status_text": status.text,
            "status_emoji": status.emoji,
            "status_expiration": status.expires_at.unwrap_or(0)
        }
    })
}

fn parse_status_reply(body: &[u8]) -> Result<(), StatusFailure> {
    let status: ApiStatus = serde_json::from_slice(body)
        .map_err(|e| StatusFailure::Failed(format!("Slack sent an unexpected reply: {e}")))?;
    match status.error {
        _ if status.ok => Ok(()),
        Some(error) if error == "token_expired" => Err(StatusFailure::TokenExpired),
        error => Err(StatusFailure::Failed(format!(
            "Slack didn't update your status: {}",
            error.as_deref().unwrap_or("unknown_error")
        ))),
    }
}

async fn get_status(token: &str) -> Result<SlackStatus, StatusFailure> {
    let response = reqwest::Client::new()
        .get(PROFILE_GET_URL)
        .bearer_auth(token)
        .timeout(SLACK_API_TIMEOUT)
        .send()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't reach Slack: {e}")))?;
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(StatusFailure::RateLimited(retry_after(
            response.headers().get(RETRY_AFTER),
        )));
    }
    let body = response
        .error_for_status()
        .map_err(|e| StatusFailure::Failed(format!("Slack refused to share your status: {e}")))?
        .bytes()
        .await
        .map_err(|e| StatusFailure::Failed(format!("Couldn't read Slack's reply: {e}")))?;
    parse_profile_reply(&body)
}

#[derive(Deserialize)]
struct ProfileReply {
    profile: Profile,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(default)]
    status_text: String,
    #[serde(default)]
    status_emoji: String,
    #[serde(default)]
    status_expiration: u64,
    #[serde(default)]
    status_emoji_display_info: Vec<EmojiDisplayInfo>,
}

#[derive(Deserialize)]
struct EmojiDisplayInfo {
    unicode: Option<String>,
}

fn parse_profile_reply(body: &[u8]) -> Result<SlackStatus, StatusFailure> {
    let unexpected =
        |e: serde_json::Error| StatusFailure::Failed(format!("Slack sent an unexpected reply: {e}"));
    let status: ApiStatus = serde_json::from_slice(body).map_err(unexpected)?;
    match status.error {
        _ if status.ok => {}
        Some(error) if error == "token_expired" => return Err(StatusFailure::TokenExpired),
        error => {
            return Err(StatusFailure::Failed(format!(
                "Slack didn't share your status: {}",
                error.as_deref().unwrap_or("unknown_error")
            )));
        }
    }
    let profile = serde_json::from_slice::<ProfileReply>(body)
        .map_err(unexpected)?
        .profile;
    let glyph = profile
        .status_emoji_display_info
        .iter()
        .find_map(|info| info.unicode.as_deref().and_then(unicode_glyph));
    Ok(SlackStatus {
        text: profile.status_text,
        emoji: glyph.unwrap_or(profile.status_emoji),
        expires_at: Some(profile.status_expiration).filter(|&at| at != 0),
    })
}

/// Turns Slack's code point list, such as `1f6bd` or `1f44d-1f3fb`, into text.
fn unicode_glyph(code_points: &str) -> Option<String> {
    code_points
        .split('-')
        .map(|hex| u32::from_str_radix(hex, 16).ok().and_then(char::from_u32))
        .collect()
}

/// Swaps the session's single-use refresh token for a new token pair and saves
/// it before returning. A refusal from Slack means the sign-in is gone for
/// good, so the saved session is deleted and the user has to connect again.
/// A network failure keeps the session, because the refresh token is unspent.
async fn refresh(session: SlackSession) -> Result<SlackSession, String> {
    let client_id = CLIENT_ID
        .filter(|id| !id.is_empty())
        .ok_or("This build has no Slack client ID, so it can't renew your Slack sign-in.")?;
    let refresh_token = session.refresh_token.as_deref().ok_or(SIGN_IN_EXPIRED)?;
    let body = reqwest::Client::new()
        .post(ACCESS_URL)
        .timeout(SLACK_API_TIMEOUT)
        .form(&[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Couldn't reach Slack to renew your sign-in: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("Couldn't read Slack's reply: {e}"))?;
    match parse_refresh(&body, unix_now(), session) {
        Ok(renewed) => {
            let json = serde_json::to_string(&renewed).map_err(|e| e.to_string())?;
            blocking(move || save_session_json(KEYRING_USER, &json)).await?;
            Ok(renewed)
        }
        Err(RefreshFailure::Rejected) => {
            blocking(|| delete_session(KEYRING_USER)).await?;
            Err(SIGN_IN_EXPIRED.into())
        }
        Err(RefreshFailure::Failed(message)) => Err(message),
    }
}

#[derive(Debug, PartialEq)]
enum RefreshFailure {
    Rejected,
    Failed(String),
}

#[derive(Deserialize)]
struct TokenSet {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

fn parse_refresh(
    body: &[u8],
    now: u64,
    session: SlackSession,
) -> Result<SlackSession, RefreshFailure> {
    let unexpected = |e: serde_json::Error| {
        RefreshFailure::Failed(format!("Slack sent an unexpected reply: {e}"))
    };
    let status: ApiStatus = serde_json::from_slice(body).map_err(unexpected)?;
    if !status.ok {
        let error = status.error.unwrap_or_else(|| "unknown_error".into());
        return Err(match error.as_str() {
            "invalid_refresh_token" | "token_revoked" | "token_expired" | "invalid_grant" => {
                RefreshFailure::Rejected
            }
            _ => RefreshFailure::Failed(format!("Slack didn't renew your sign-in: {error}")),
        });
    }
    let tokens: TokenSet = serde_json::from_slice(body).map_err(unexpected)?;
    Ok(SlackSession {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token.or(session.refresh_token),
        expires_at: tokens.expires_in.map(|secs| now + secs),
        ..session
    })
}

/// Runs the browser half of the PKCE flow. The outer error means no browser
/// request arrived. Otherwise the caller gets the browser's connection back so
/// it can report the final outcome on that page.
async fn sign_in(
    listeners: Vec<TcpListener>,
    client_id: &str,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(TcpStream, Result<SlackSession, String>), String> {
    let verifier = random_token(32);
    let state = random_token(16);
    open(authorize_url(client_id, &state, &code_challenge(&verifier)).as_str())?;
    let (browser, code) = timeout(SIGN_IN_TIMEOUT, next_callback(listeners, state))
        .await
        .map_err(|_| "Timed out waiting for Slack. Try connecting again.".to_string())??;
    let session = match code {
        Ok(code) => exchange(client_id, &code, &verifier).await,
        Err(e) => Err(e),
    };
    Ok((browser, session))
}

fn random_token(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    URL_SAFE_NO_PAD.encode(bytes)
}

fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn authorize_url(client_id: &str, state: &str, challenge: &str) -> Url {
    Url::parse_with_params(
        AUTHORIZE_URL,
        [
            ("client_id", client_id),
            ("user_scope", USER_SCOPES),
            ("redirect_uri", REDIRECT_URI),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .expect("the authorize URL is a valid base")
}

#[derive(Debug, PartialEq)]
enum Callback {
    Ignored,
    Code(String),
    Failed(String),
}

fn parse_callback(target: &str, expected_state: &str) -> Callback {
    let Ok(url) = Url::parse(&format!("http://localhost{target}")) else {
        return Callback::Ignored;
    };
    if url.path() != CALLBACK_PATH {
        return Callback::Ignored;
    }
    let query: HashMap<_, _> = url.query_pairs().collect();
    // A forged error can only cancel the attempt, so it is safe to read before the state check.
    match query.get("error").map(|e| e.as_ref()) {
        Some("access_denied") => {
            return Callback::Failed("You cancelled the Slack sign-in.".into());
        }
        Some(error) => return Callback::Failed(format!("Slack sign-in failed: {error}")),
        None => {}
    }
    if query.get("state").map(|s| s.as_ref()) != Some(expected_state) {
        return Callback::Failed(
            "Slack's reply didn't match this sign-in attempt. Try connecting again.".into(),
        );
    }
    match query.get("code") {
        Some(code) if !code.is_empty() => Callback::Code(code.to_string()),
        _ => Callback::Failed("Slack didn't send a sign-in code. Try connecting again.".into()),
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Binds the callback port on both loopback addresses, because a browser may
/// resolve `localhost` to either one. A missing address family is skipped, but
/// a port held by another process fails the sign-in.
async fn bind_loopback(port: u16) -> Result<Vec<TcpListener>, String> {
    let mut listeners = Vec::new();
    let mut errors = Vec::new();
    for ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        match TcpListener::bind((ip, port)).await {
            Ok(listener) => listeners.push(listener),
            Err(e) if e.kind() == ErrorKind::AddrInUse => {
                return Err(format!(
                    "Port {port} is already in use, so the Slack sign-in can't receive Slack's reply. Close whatever is using the port, then try again."
                ));
            }
            Err(e) => errors.push(format!("{ip}: {e}")),
        }
    }
    if listeners.is_empty() {
        return Err(format!(
            "Couldn't listen on port {port} for the Slack sign-in ({}).",
            errors.join("; ")
        ));
    }
    Ok(listeners)
}

/// Serves loopback requests until one reaches the callback path. Each
/// connection is read on its own task so an idle browser preconnect can't
/// stall the real redirect.
async fn next_callback(
    listeners: Vec<TcpListener>,
    state: String,
) -> Result<(TcpStream, Result<String, String>), String> {
    let (tx, mut rx) = mpsc::channel(8);
    let _acceptors: Vec<_> = listeners
        .into_iter()
        .map(|listener| {
            let tx = tx.clone();
            AbortOnDrop(tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        if let Ok(Ok(request)) =
                            timeout(REQUEST_TIMEOUT, read_request_target(stream)).await
                        {
                            let _ = tx.send(request).await;
                        }
                    });
                }
            }))
        })
        .collect();
    drop(tx);
    while let Some((mut stream, target)) = rx.recv().await {
        match parse_callback(&target, &state) {
            Callback::Ignored => write_response(&mut stream, "404 Not Found", "").await,
            Callback::Code(code) => return Ok((stream, Ok(code))),
            Callback::Failed(message) => return Ok((stream, Err(message))),
        }
    }
    Err("Stopped listening for Slack's reply. Try connecting again.".into())
}

async fn read_request_target(stream: TcpStream) -> std::io::Result<(TcpStream, String)> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await?;
    // Drain the headers so closing the socket doesn't reset the browser's connection.
    let mut header = String::new();
    loop {
        header.clear();
        if reader.read_line(&mut header).await? == 0 || header.trim().is_empty() {
            break;
        }
    }
    let target = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();
    Ok((reader.into_inner(), target))
}

async fn respond(browser: &mut TcpStream, connected: bool) {
    write_response(browser, "200 OK", &callback_page(connected)).await;
}

const CALLBACK_PAGE: &str = include_str!("callback.html");
const CHECK_ICON: &str = "<svg viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" \
     stroke-width=\"2.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\">\
     <path d=\"M3.5 8.5l3 3 6-7\"/></svg>";
const CROSS_ICON: &str = "<svg viewBox=\"0 0 16 16\" fill=\"none\" stroke=\"currentColor\" \
     stroke-width=\"2.5\" stroke-linecap=\"round\"><path d=\"M4.5 4.5l7 7M11.5 4.5l-7 7\"/></svg>";

/// The page the browser shows after Slack redirects back to the app.
fn callback_page(connected: bool) -> String {
    let (status, badge, title, detail) = if connected {
        (
            "ok",
            CHECK_ICON,
            "You're connected",
            "Toilet Break is connected to Slack. Your status will update when you step away.",
        )
    } else {
        (
            "failed",
            CROSS_ICON,
            "Couldn't connect",
            "Toilet Break couldn't connect to Slack. Go back to the app for details.",
        )
    };
    CALLBACK_PAGE
        .replace("{{STATUS}}", status)
        .replace("{{BADGE}}", badge)
        .replace("{{TITLE}}", title)
        .replace("{{DETAIL}}", detail)
}

async fn write_response(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn exchange(client_id: &str, code: &str, verifier: &str) -> Result<SlackSession, String> {
    let body = reqwest::Client::new()
        .post(ACCESS_URL)
        .timeout(SLACK_API_TIMEOUT)
        .form(&[
            ("client_id", client_id),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", REDIRECT_URI),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Couldn't reach Slack: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("Couldn't read Slack's reply: {e}"))?;
    parse_access(&body, unix_now())
}

#[derive(Deserialize)]
struct ApiStatus {
    ok: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
struct AccessReply {
    team: Team,
    authed_user: AuthedUser,
}

#[derive(Deserialize)]
struct Team {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct AuthedUser {
    id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

fn parse_access(body: &[u8], now: u64) -> Result<SlackSession, String> {
    let unexpected = |e: serde_json::Error| format!("Slack sent an unexpected reply: {e}");
    let status: ApiStatus = serde_json::from_slice(body).map_err(unexpected)?;
    if !status.ok {
        let error = status.error.unwrap_or_else(|| "unknown_error".into());
        return Err(format!("Slack refused the sign-in: {error}"));
    }
    let reply: AccessReply = serde_json::from_slice(body).map_err(unexpected)?;
    Ok(SlackSession {
        team_id: reply.team.id,
        team_name: reply.team.name,
        user_id: reply.authed_user.id,
        access_token: reply.authed_user.access_token,
        refresh_token: reply.authed_user.refresh_token,
        expires_at: reply.authed_user.expires_in.map(|secs| now + secs),
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("Keyring task failed: {e}"))?
}

fn keyring_entry(user: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, user).map_err(keyring_error)
}

fn keyring_error(e: keyring::Error) -> String {
    format!("Couldn't use the system keyring: {e}")
}

fn load_session(user: &str) -> Result<Option<SlackSession>, String> {
    match keyring_entry(user)?.get_password() {
        Ok(json) => serde_json::from_str(&json).map(Some).map_err(|e| {
            format!("The saved Slack sign-in is unreadable ({e}). Disconnect and connect again.")
        }),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(keyring_error(e)),
    }
}

fn save_session(user: &str, session: &SlackSession) -> Result<(), String> {
    let json = serde_json::to_string(session).map_err(|e| e.to_string())?;
    save_session_json(user, &json)
}

fn save_session_json(user: &str, json: &str) -> Result<(), String> {
    keyring_entry(user)?
        .set_password(json)
        .map_err(keyring_error)
}

fn delete_session(user: &str) -> Result<(), String> {
    match keyring_entry(user)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(keyring_error(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_challenge_matches_rfc_7636_appendix_b() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn random_tokens_are_unpadded_base64url() {
        let token = random_token(32);
        assert_eq!(token.len(), 43);
        assert!(
            token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(token, random_token(32));
    }

    #[test]
    fn authorize_url_requests_user_scopes_with_pkce() {
        let url = authorize_url("123.456", "st", "ch");
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("slack.com"));
        assert_eq!(query["client_id"], "123.456");
        assert_eq!(query["user_scope"], USER_SCOPES);
        assert_eq!(query["redirect_uri"], REDIRECT_URI);
        assert_eq!(query["state"], "st");
        assert_eq!(query["code_challenge"], "ch");
        assert_eq!(query["code_challenge_method"], "S256");
        assert!(!query.contains_key("scope"));
    }

    #[test]
    fn redirect_uri_uses_the_listener_port_and_path() {
        let url = Url::parse(REDIRECT_URI).unwrap();
        assert_eq!(url.port(), Some(PORT));
        assert_eq!(url.path(), CALLBACK_PATH);
    }

    #[test]
    fn callback_parsing() {
        assert_eq!(parse_callback("/favicon.ico", "s"), Callback::Ignored);
        assert_eq!(
            parse_callback("/slack/callback?code=abc&state=s", "s"),
            Callback::Code("abc".into())
        );
        assert!(matches!(
            parse_callback("/slack/callback?code=abc&state=other", "s"),
            Callback::Failed(m) if m.contains("didn't match")
        ));
        assert!(matches!(
            parse_callback("/slack/callback?code=abc", "s"),
            Callback::Failed(m) if m.contains("didn't match")
        ));
        assert!(matches!(
            parse_callback("/slack/callback?error=access_denied&state=s", "s"),
            Callback::Failed(m) if m.contains("cancelled")
        ));
        assert!(matches!(
            parse_callback("/slack/callback?state=s", "s"),
            Callback::Failed(m) if m.contains("didn't send")
        ));
    }

    #[test]
    fn access_reply_becomes_a_session() {
        let body = br#"{"ok":true,"team":{"id":"T1","name":"Acme"},
            "authed_user":{"id":"U1","access_token":"xoxe.xoxp-a","refresh_token":"xoxe-r",
            "expires_in":43200,"scope":"users.profile:write,users.profile:read"}}"#;
        let session = parse_access(body, 1_000).unwrap();
        assert_eq!(session.team_id, "T1");
        assert_eq!(session.team_name, "Acme");
        assert_eq!(session.user_id, "U1");
        assert_eq!(session.access_token, "xoxe.xoxp-a");
        assert_eq!(session.refresh_token.as_deref(), Some("xoxe-r"));
        assert_eq!(session.expires_at, Some(44_200));
    }

    #[test]
    fn access_reply_without_rotation_becomes_a_session() {
        let body = br#"{"ok":true,"team":{"id":"T1","name":"Acme"},
            "authed_user":{"id":"U1","access_token":"xoxp-a","scope":"users.profile:write"}}"#;
        let session = parse_access(body, 1_000).unwrap();
        assert_eq!(session.access_token, "xoxp-a");
        assert_eq!(session.refresh_token, None);
        assert_eq!(session.expires_at, None);
    }

    #[test]
    fn a_status_update_sends_its_expiry_or_zero_for_never() {
        let lunch = Status {
            text: "Eating".into(),
            emoji: ":hamburger:".into(),
            expires_at: Some(1_700_000_000),
        };
        assert_eq!(
            profile_update(&lunch),
            serde_json::json!({ "profile": {
                "status_text": "Eating",
                "status_emoji": ":hamburger:",
                "status_expiration": 1_700_000_000
            }})
        );
        assert_eq!(
            profile_update(&Status::cleared()),
            serde_json::json!({ "profile": {
                "status_text": "",
                "status_emoji": "",
                "status_expiration": 0
            }})
        );
    }

    #[test]
    fn status_reply_reports_slack_errors() {
        assert_eq!(parse_status_reply(br#"{"ok":true}"#), Ok(()));
        let err = parse_status_reply(br#"{"ok":false,"error":"too_long"}"#)
            .err()
            .unwrap()
            .into_message();
        assert!(err.contains("too_long"), "{err}");
        assert_eq!(
            parse_status_reply(br#"{"ok":false,"error":"token_expired"}"#),
            Err(StatusFailure::TokenExpired)
        );
    }

    #[test]
    fn profile_reply_becomes_the_shown_status() {
        let body = br#"{"ok":true,"profile":{"status_text":"Toilet break",
            "status_emoji":":toilet:","status_expiration":1700000000,
            "status_emoji_display_info":[{"emoji_name":"toilet","unicode":"1f6bd"}]}}"#;
        assert_eq!(
            parse_profile_reply(body),
            Ok(SlackStatus {
                text: "Toilet break".into(),
                emoji: "\u{1f6bd}".into(),
                expires_at: Some(1700000000),
            })
        );
    }

    #[test]
    fn custom_emoji_keeps_its_shortcode_and_zero_expiry_means_never() {
        let body = br#"{"ok":true,"profile":{"status_text":"Deploying",
            "status_emoji":":shipit:","status_expiration":0,
            "status_emoji_display_info":[{"emoji_name":"shipit","display_url":"https://e.example/shipit.png"}]}}"#;
        assert_eq!(
            parse_profile_reply(body),
            Ok(SlackStatus {
                text: "Deploying".into(),
                emoji: ":shipit:".into(),
                expires_at: None,
            })
        );
    }

    #[test]
    fn a_cleared_profile_status_is_empty() {
        let body = br#"{"ok":true,"profile":{"status_text":"","status_emoji":""}}"#;
        assert_eq!(
            parse_profile_reply(body),
            Ok(SlackStatus {
                text: String::new(),
                emoji: String::new(),
                expires_at: None,
            })
        );
    }

    #[test]
    fn emoji_list_resolves_custom_aliases_and_drops_standard_ones() {
        let body = br#"{"ok":true,"emoji":{
            "shipit":"https://e.example/shipit.png",
            "ship":"alias:shipit",
            "yes":"alias:+1"}}"#;
        assert_eq!(
            parse_emoji_list(body),
            Ok(CustomEmojiList::Ready {
                emoji: vec![
                    CustomEmoji { name: "ship".into(), url: "https://e.example/shipit.png".into() },
                    CustomEmoji { name: "shipit".into(), url: "https://e.example/shipit.png".into() },
                ]
            })
        );
    }

    #[test]
    fn emoji_list_without_the_scope_asks_to_reconnect() {
        assert_eq!(
            parse_emoji_list(br#"{"ok":false,"error":"missing_scope"}"#),
            Ok(CustomEmojiList::NeedsReconnect)
        );
        assert_eq!(
            parse_emoji_list(br#"{"ok":false,"error":"token_expired"}"#),
            Err(StatusFailure::TokenExpired)
        );
    }

    #[test]
    fn profile_reply_reports_slack_errors() {
        assert_eq!(
            parse_profile_reply(br#"{"ok":false,"error":"token_expired"}"#),
            Err(StatusFailure::TokenExpired)
        );
        assert_eq!(
            parse_profile_reply(br#"{"ok":false,"error":"missing_scope"}"#),
            Err(StatusFailure::Failed(
                "Slack didn't share your status: missing_scope".into()
            ))
        );
    }

    #[test]
    fn retry_after_uses_slacks_seconds_or_a_full_window() {
        let header = |v: &'static str| HeaderValue::from_static(v);
        assert_eq!(retry_after(Some(&header("23"))), Duration::from_secs(23));
        assert_eq!(retry_after(Some(&header(" 5 "))), Duration::from_secs(5));
        assert_eq!(retry_after(Some(&header("soon"))), DEFAULT_RETRY_AFTER);
        assert_eq!(retry_after(None), DEFAULT_RETRY_AFTER);
    }

    fn rotating_session(expires_at: Option<u64>) -> SlackSession {
        SlackSession {
            team_id: "T1".into(),
            team_name: "Acme".into(),
            user_id: "U1".into(),
            access_token: "old".into(),
            refresh_token: Some("old-r".into()),
            expires_at,
        }
    }

    #[test]
    fn sessions_refresh_shortly_before_they_expire() {
        assert!(!rotating_session(Some(10_000)).needs_refresh(1_000));
        assert!(rotating_session(Some(1_000 + REFRESH_MARGIN_SECS)).needs_refresh(1_000));
        assert!(rotating_session(Some(500)).needs_refresh(1_000));
        assert!(!rotating_session(None).needs_refresh(1_000));
        let mut fixed = rotating_session(Some(500));
        fixed.refresh_token = None;
        assert!(!fixed.needs_refresh(1_000));
    }

    #[test]
    fn refresh_reply_renews_the_session() {
        let body = br#"{"ok":true,"access_token":"new","refresh_token":"new-r",
            "expires_in":43200,"token_type":"user"}"#;
        let session = parse_refresh(body, 1_000, rotating_session(Some(1))).unwrap();
        assert_eq!(session.access_token, "new");
        assert_eq!(session.refresh_token.as_deref(), Some("new-r"));
        assert_eq!(session.expires_at, Some(44_200));
        assert_eq!(session.team_name, "Acme");
        assert_eq!(session.user_id, "U1");
    }

    #[test]
    fn refresh_refusals_end_the_sign_in_and_other_errors_keep_it() {
        let refused = parse_refresh(
            br#"{"ok":false,"error":"invalid_refresh_token"}"#,
            0,
            rotating_session(Some(1)),
        );
        assert!(matches!(refused, Err(RefreshFailure::Rejected)));
        let other = parse_refresh(
            br#"{"ok":false,"error":"ratelimited"}"#,
            0,
            rotating_session(Some(1)),
        );
        assert!(matches!(other, Err(RefreshFailure::Failed(m)) if m.contains("ratelimited")));
    }

    #[test]
    fn access_error_is_reported() {
        let err = parse_access(br#"{"ok":false,"error":"invalid_code"}"#, 0)
            .err()
            .unwrap();
        assert!(err.contains("invalid_code"), "{err}");
    }

    /// Runs `sign_in` on a real loopback socket. `browser` builds the callback
    /// query from the state the authorize URL carried, and the returned page is
    /// what a browser would show.
    async fn drive(browser: impl FnOnce(&str) -> String) -> (Result<SlackSession, String>, String) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let listeners = vec![listener];
        let favicon = reqwest::get(format!("{base}/favicon.ico"));
        let mut page = None;
        let (mut stream, session) = sign_in(listeners, "test", |url| {
            let url = Url::parse(url).unwrap();
            let state = url
                .query_pairs()
                .find(|(k, _)| k == "state")
                .unwrap()
                .1
                .into_owned();
            let callback = format!("{base}{CALLBACK_PATH}?{}", browser(&state));
            page = Some(tokio::spawn(async move {
                let favicon = favicon.await.unwrap();
                assert_eq!(favicon.status(), 404, "unrelated paths are ignored");
                reqwest::get(callback).await.unwrap().text().await.unwrap()
            }));
            Ok(())
        })
        .await
        .unwrap();
        respond(&mut stream, session.is_ok()).await;
        (session, page.unwrap().await.unwrap())
    }

    #[tokio::test]
    async fn loopback_rejects_a_state_mismatch() {
        let (session, page) = drive(|_| "code=abc&state=forged".into()).await;
        assert!(session.err().unwrap().contains("didn't match"));
        assert!(page.contains("couldn't connect"), "{page}");
    }

    #[tokio::test]
    async fn loopback_reports_access_denied() {
        let (session, page) = drive(|state| format!("error=access_denied&state={state}")).await;
        assert!(session.err().unwrap().contains("cancelled"));
        assert!(page.contains("couldn't connect"), "{page}");
    }

    #[tokio::test]
    #[ignore = "calls slack.com"]
    async fn loopback_exchanges_the_code_with_slack() {
        let (session, page) = drive(|state| format!("code=fake&state={state}")).await;
        let err = session.err().unwrap();
        assert!(err.contains("Slack refused the sign-in"), "{err}");
        assert!(page.contains("couldn't connect"), "{page}");
    }

    /// Sends a callback with curl to the real port on one loopback address,
    /// as a browser that resolved `localhost` to that address would.
    async fn curl_callback(host: &str, query: &str) -> (Result<String, String>, String) {
        let listeners = bind_loopback(PORT).await.unwrap();
        assert_eq!(listeners.len(), 2, "bound on IPv4 and IPv6");
        let url = format!("http://{host}:{PORT}{CALLBACK_PATH}?{query}");
        let curl = tokio::task::spawn_blocking(move || {
            let out = std::process::Command::new("curl")
                .args(["-sS", &url])
                .output()
                .unwrap();
            assert!(out.status.success(), "curl {url} failed");
            String::from_utf8(out.stdout).unwrap()
        });
        let (mut stream, code) = next_callback(listeners, "expected".into()).await.unwrap();
        respond(&mut stream, code.is_ok()).await;
        (code, curl.await.unwrap())
    }

    #[tokio::test]
    #[ignore = "binds the fixed port 53682 and runs curl"]
    async fn loopback_callbacks_on_ipv4_and_ipv6() {
        for host in ["127.0.0.1", "[::1]", "localhost"] {
            let (code, page) = curl_callback(host, "code=abc&state=expected").await;
            assert_eq!(code, Ok("abc".to_string()), "{host}");
            assert!(page.contains("is connected"), "{host}: {page}");

            let (code, page) = curl_callback(host, "code=abc&state=forged").await;
            assert!(code.unwrap_err().contains("didn't match"), "{host}");
            assert!(page.contains("couldn't connect"), "{host}: {page}");

            let (code, page) = curl_callback(host, "error=access_denied&state=expected").await;
            assert!(code.unwrap_err().contains("cancelled"), "{host}");
            assert!(page.contains("couldn't connect"), "{host}: {page}");
        }
    }

    #[tokio::test]
    #[ignore = "binds the fixed port 53682"]
    async fn loopback_reports_a_taken_port() {
        let _held = TcpListener::bind((Ipv4Addr::LOCALHOST, PORT))
            .await
            .unwrap();
        let err = bind_loopback(PORT).await.err().unwrap();
        assert!(err.contains("already in use"), "{err}");
    }

    #[test]
    #[ignore = "writes to the real system keyring"]
    fn keyring_round_trip() {
        let user = format!("slack-test-{}", random_token(6));
        let session = SlackSession {
            team_id: "T1".into(),
            team_name: "Acme".into(),
            user_id: "U1".into(),
            access_token: "a".into(),
            refresh_token: Some("r".into()),
            expires_at: Some(1),
        };
        assert!(load_session(&user).unwrap().is_none());
        save_session(&user, &session).unwrap();
        assert_eq!(load_session(&user).unwrap().unwrap().team_name, "Acme");
        delete_session(&user).unwrap();
        assert!(load_session(&user).unwrap().is_none());
        delete_session(&user).unwrap();
    }
}
