// SPDX-License-Identifier: GPL-2.0-or-later
//! Minimal async client for the Lichess Board API.

use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (HTTP {})", self.message, self.status)
    }
}

impl std::error::Error for ApiError {}

/// HTTP status of an API error, if the error came from the server.
pub fn error_status(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<ApiError>().map(|e| e.status)
}

#[derive(Clone)]
pub struct Api {
    client: reqwest::Client,
    stream_client: reqwest::Client,
    base: String,
    token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Account {
    pub id: String,
    pub username: String,
}

impl Api {
    pub fn new(base: &str, token: &str) -> Result<Api> {
        let ua = concat!("chesswm/", env!("CARGO_PKG_VERSION"));
        let client = reqwest::Client::builder()
            .user_agent(ua)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        let stream_client = reqwest::Client::builder()
            .user_agent(ua)
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(20))
            .build()?;
        Ok(Api { client, stream_client, base: base.trim_end_matches('/').to_string(), token: token.to_string() })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    async fn check(resp: reqwest::Response) -> Result<reqwest::Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| match v.get("error") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(other) => Some(other.to_string()),
                None => None,
            })
            .unwrap_or_else(|| {
                let b = body.trim();
                if b.is_empty() || b.len() > 200 {
                    status.canonical_reason().unwrap_or("erro").to_string()
                } else {
                    b.to_string()
                }
            });
        Err(ApiError { status: status.as_u16(), message }.into())
    }

    pub async fn get_json(&self, path: &str) -> Result<Value> {
        let resp = self.client.get(self.url(path)).bearer_auth(&self.token).send().await?;
        Ok(Self::check(resp).await?.json().await?)
    }

    pub async fn post(&self, path: &str, form: &[(&str, String)]) -> Result<Value> {
        let resp = self.client.post(self.url(path)).bearer_auth(&self.token).form(form).send().await?;
        let resp = Self::check(resp).await?;
        let text = resp.text().await.unwrap_or_default();
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Opens an NDJSON stream (GET).
    pub async fn stream(&self, path: &str) -> Result<LineReader> {
        let resp = self
            .stream_client
            .get(self.url(path))
            .bearer_auth(&self.token)
            .header("Accept", "application/x-ndjson")
            .send()
            .await?;
        Ok(LineReader::new(Self::check(resp).await?))
    }

    /// Opens an NDJSON stream (POST with form), used by seeks.
    pub async fn post_stream(&self, path: &str, form: &[(&str, String)]) -> Result<LineReader> {
        let resp = self
            .stream_client
            .post(self.url(path))
            .bearer_auth(&self.token)
            .header("Accept", "application/x-ndjson")
            .form(form)
            .send()
            .await?;
        Ok(LineReader::new(Self::check(resp).await?))
    }

    pub async fn account(&self) -> Result<Account> {
        let v = self.get_json("/api/account").await?;
        Ok(serde_json::from_value(v)?)
    }

    pub async fn make_move(&self, game: &str, uci: &str) -> Result<()> {
        self.post(&format!("/api/board/game/{game}/move/{uci}"), &[]).await.map(|_| ())
    }

    pub async fn game_action(&self, game: &str, action: &str) -> Result<()> {
        self.post(&format!("/api/board/game/{game}/{action}"), &[]).await.map(|_| ())
    }

    pub async fn challenge_ai(&self, level: u8, limit_secs: u32, inc_secs: u32, color: &str, variant: &str) -> Result<Value> {
        self.post(
            "/api/challenge/ai",
            &[
                ("level", level.to_string()),
                ("clock.limit", limit_secs.to_string()),
                ("clock.increment", inc_secs.to_string()),
                ("color", color.to_string()),
                ("variant", variant.to_string()),
            ],
        )
        .await
    }

    pub async fn challenge_user(
        &self,
        user: &str,
        limit_secs: u32,
        inc_secs: u32,
        rated: bool,
        color: &str,
        variant: &str,
    ) -> Result<Value> {
        self.post(
            &format!("/api/challenge/{user}"),
            &[
                ("rated", rated.to_string()),
                ("clock.limit", limit_secs.to_string()),
                ("clock.increment", inc_secs.to_string()),
                ("color", color.to_string()),
                ("variant", variant.to_string()),
            ],
        )
        .await
    }

    pub async fn challenge_action(&self, id: &str, action: &str) -> Result<()> {
        self.post(&format!("/api/challenge/{id}/{action}"), &[]).await.map(|_| ())
    }
}

/// Splits a streamed HTTP body into lines.
pub struct LineReader {
    resp: reqwest::Response,
    buf: Vec<u8>,
}

impl LineReader {
    fn new(resp: reqwest::Response) -> Self {
        LineReader { resp, buf: Vec::new() }
    }

    /// Next line (possibly empty: Lichess sends blank keep-alive lines).
    /// `Ok(None)` at the end of the stream. Fails if nothing arrives within `idle`.
    pub async fn next_line(&mut self, idle: Duration) -> Result<Option<String>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=pos).collect();
                return Ok(Some(String::from_utf8_lossy(&line).trim().to_string()));
            }
            match tokio::time::timeout(idle, self.resp.chunk()).await {
                Err(_) => return Err(anyhow!("conexão sem resposta por {}s", idle.as_secs())),
                Ok(Err(e)) => return Err(e.into()),
                Ok(Ok(None)) => {
                    if self.buf.is_empty() {
                        return Ok(None);
                    }
                    let line = String::from_utf8_lossy(&self.buf).trim().to_string();
                    self.buf.clear();
                    return Ok(Some(line));
                }
                Ok(Ok(Some(chunk))) => self.buf.extend_from_slice(&chunk),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Payloads

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VariantInfo {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Opponent {
    pub id: Option<String>,
    pub username: Option<String>,
    pub rating: Option<u32>,
    pub ai: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventGame {
    pub game_id: String,
    pub color: String,
    pub is_my_turn: bool,
    pub opponent: Opponent,
    pub speed: String,
    pub variant: VariantInfo,
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChallengeUser {
    pub id: String,
    pub name: String,
    pub rating: Option<u32>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimeControl {
    #[serde(rename = "type")]
    pub kind: String,
    pub limit: Option<u64>,
    pub increment: Option<u64>,
    pub days_per_turn: Option<u64>,
    pub show: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Challenge {
    pub id: String,
    pub status: String,
    pub challenger: Option<ChallengeUser>,
    pub dest_user: Option<ChallengeUser>,
    pub variant: VariantInfo,
    pub rated: bool,
    pub speed: String,
    pub time_control: TimeControl,
    pub color: String,
    pub direction: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GamePlayer {
    pub id: Option<String>,
    pub name: Option<String>,
    pub title: Option<String>,
    pub rating: Option<u32>,
    pub provisional: bool,
    pub ai_level: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Clock {
    pub initial: u64,
    pub increment: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameState {
    pub moves: String,
    pub wtime: Option<f64>,
    pub btime: Option<f64>,
    pub winc: Option<f64>,
    pub binc: Option<f64>,
    pub status: String,
    pub winner: Option<String>,
    pub wdraw: bool,
    pub bdraw: bool,
    pub wtakeback: bool,
    pub btakeback: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameFull {
    pub id: String,
    pub variant: VariantInfo,
    pub clock: Option<Clock>,
    pub speed: String,
    pub rated: bool,
    pub white: GamePlayer,
    pub black: GamePlayer,
    pub initial_fen: String,
    pub state: GameState,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OpponentGone {
    pub gone: bool,
    pub claim_win_in_seconds: Option<i64>,
}
