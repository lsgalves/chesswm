// SPDX-License-Identifier: GPL-2.0-or-later
//! Configuration file (`~/.config/chesswm/config.toml`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

pub const EXAMPLE_CONFIG: &str = include_str!("../config.example.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Lichess personal access token (scopes: board:play, challenge:read, challenge:write).
    pub token: Option<String>,
    /// Command whose stdout is the token (e.g. `pass show lichess`).
    pub token_command: Option<String>,
    pub server: String,
    pub board: BoardConfig,
    pub sound: SoundConfig,
    pub status: StatusConfig,
    pub hotkeys: HotkeyConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            token: None,
            token_command: None,
            server: "https://lichess.org".into(),
            board: BoardConfig::default(),
            sound: SoundConfig::default(),
            status: StatusConfig::default(),
            hotkeys: HotkeyConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoQueen {
    Never,
    Premove,
    Always,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BoardConfig {
    /// Board side in logical pixels. Default: ~70% of the monitor height.
    pub size: Option<u32>,
    pub coordinates: bool,
    /// Piece animation duration in ms (Lichess default: 200). 0 disables it.
    pub animation_ms: u64,
    pub show_legal_moves: bool,
    pub highlight_last_move: bool,
    pub highlight_check: bool,
    pub premoves: bool,
    pub auto_queen: AutoQueen,
    pub always_on_top: bool,
    /// Open the board automatically when a new game starts.
    pub open_on_game_start: bool,
}

impl Default for BoardConfig {
    fn default() -> Self {
        Self {
            size: None,
            coordinates: true,
            animation_ms: 200,
            show_legal_moves: true,
            highlight_last_move: true,
            highlight_check: true,
            premoves: true,
            auto_queen: AutoQueen::Premove,
            always_on_top: true,
            open_on_game_start: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SoundConfig {
    pub enabled: bool,
    /// 0.0 - 1.0 (applies to the built-in sounds).
    pub volume: f32,
    pub opponent_move: bool,
    pub own_move: bool,
    pub game_start: bool,
    pub game_end: bool,
    pub challenge: bool,
    pub low_time: bool,
    pub low_time_seconds: u64,
    /// Player command; `{file}` is replaced by the audio file. Default: auto-detect
    /// (pw-play, paplay, aplay, ffplay).
    pub command: Option<String>,
    pub move_file: Option<PathBuf>,
    pub capture_file: Option<PathBuf>,
    pub notify_file: Option<PathBuf>,
    pub low_time_file: Option<PathBuf>,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: 0.8,
            opponent_move: true,
            own_move: false,
            game_start: true,
            game_end: true,
            challenge: true,
            low_time: true,
            low_time_seconds: 20,
            command: None,
            move_file: None,
            capture_file: None,
            notify_file: None,
            low_time_file: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct StatusConfig {
    /// Template used while a game is in progress.
    pub format: String,
    /// Template used after the game is over.
    pub finished_format: String,
    /// Text shown when there is no game.
    pub idle_format: String,
    /// Text shown while searching for an opponent.
    pub seeking_format: String,
    /// Text shown when there is an incoming challenge.
    pub challenge_format: String,
    /// Text shown when the daemon is not running.
    pub offline_format: String,
    pub my_turn_text: String,
    pub opponent_turn_text: String,
    pub my_turn_color: String,
    pub low_time_color: String,
    pub finished_color: String,
    /// Below this, the time is shown in `low_time_color`.
    pub low_time_seconds: u64,
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            format: "{my_symbol} {my_time}  {opp_symbol} {opp_time}  {last}  {turn}".into(),
            finished_format: "♞ {result} {reason}".into(),
            idle_format: "♞".into(),
            seeking_format: "♞ procurando…".into(),
            challenge_format: "♞ desafio de {challenger} ({time_control})".into(),
            offline_format: String::new(),
            my_turn_text: "sua vez".into(),
            opponent_turn_text: "vez de {opponent}".into(),
            my_turn_color: "#9bc700".into(),
            low_time_color: "#e5533d".into(),
            finished_color: String::new(),
            low_time_seconds: 30,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Global X11 shortcuts handled by the daemon itself (e.g. "super+ctrl+c").
    /// Leave empty to disable and bind `chesswm toggle` in your WM instead.
    pub toggle: String,
    pub show: String,
    pub hide: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self { toggle: "super+ctrl+c".into(), show: String::new(), hide: String::new() }
    }
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("chesswm");
    }
    home_dir().join(".config").join("chesswm")
}

pub fn default_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Config> {
        let path = path.map(Path::to_path_buf).unwrap_or_else(default_path);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("erro ao ler {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("erro ao abrir {}", path.display())),
        }
    }

    /// Resolves the token: `LICHESS_TOKEN` env var > `token_command` > `token`.
    pub fn resolve_token(&self) -> Result<String> {
        if let Ok(t) = std::env::var("LICHESS_TOKEN") {
            if !t.trim().is_empty() {
                return Ok(t.trim().to_string());
            }
        }
        if let Some(cmd) = self.token_command.as_deref().filter(|c| !c.trim().is_empty()) {
            let out = Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .output()
                .with_context(|| format!("falha ao executar token_command `{cmd}`"))?;
            if !out.status.success() {
                bail!("token_command `{cmd}` terminou com erro");
            }
            let token = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
            if token.is_empty() {
                bail!("token_command `{cmd}` não imprimiu nenhum token");
            }
            return Ok(token);
        }
        if let Some(t) = self.token.as_deref().filter(|t| !t.trim().is_empty()) {
            return Ok(t.trim().to_string());
        }
        bail!(
            "token do Lichess não configurado. Crie um em {}/account/oauth/token/create?scopes[]=board:play&scopes[]=challenge:read&scopes[]=challenge:write&description=chesswm \
             e coloque em {} (token = \"lip_...\") ou na variável LICHESS_TOKEN",
            self.server.trim_end_matches('/'),
            default_path().display()
        )
    }
}
