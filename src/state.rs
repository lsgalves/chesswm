// SPDX-License-Identifier: GPL-2.0-or-later
//! Serializable view of the daemon state, shared by the GUI, the IPC clients
//! and the status bar integrations.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    White,
    Black,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::White => Side::Black,
            Side::Black => Side::White,
        }
    }

    pub fn from_str(s: &str) -> Option<Side> {
        match s {
            "white" => Some(Side::White),
            "black" => Some(Side::Black),
            _ => None,
        }
    }

    pub fn to_color(self) -> shakmaty::Color {
        match self {
            Side::White => shakmaty::Color::White,
            Side::Black => shakmaty::Color::Black,
        }
    }

    pub fn from_color(c: shakmaty::Color) -> Side {
        match c {
            shakmaty::Color::White => Side::White,
            shakmaty::Color::Black => Side::Black,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub name: String,
    pub title: Option<String>,
    pub rating: Option<u32>,
    pub provisional: bool,
    pub ai_level: Option<u8>,
}

impl PlayerInfo {
    pub fn display_name(&self) -> String {
        if let Some(level) = self.ai_level {
            return format!("Stockfish nível {level}");
        }
        match &self.title {
            Some(t) if !t.is_empty() => format!("{t} {}", self.name),
            _ => self.name.clone(),
        }
    }

    pub fn rating_text(&self) -> String {
        match self.rating {
            Some(r) => format!("{r}{}", if self.provisional { "?" } else { "" }),
            None => String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSnapshot {
    pub id: String,
    pub variant: String,
    pub variant_name: String,
    pub speed: String,
    pub rated: bool,
    /// "startpos" or a FEN.
    pub initial_fen: String,
    pub my_color: Side,
    pub white: PlayerInfo,
    pub black: PlayerInfo,
    /// Moves confirmed by the server, in UCI.
    pub moves: Vec<String>,
    /// Move sent to the server but not yet confirmed.
    pub pending: Option<String>,
    /// Remaining times in ms, measured at `clock_ts` (unix ms). None = no clock.
    pub wtime: Option<u64>,
    pub btime: Option<u64>,
    pub winc: u64,
    pub binc: u64,
    /// Initial time / increment in ms (real time games).
    pub clock_initial: Option<u64>,
    pub clock_increment: Option<u64>,
    pub clock_ts: u64,
    pub clock_running: bool,
    pub status: String,
    pub winner: Option<Side>,
    pub wdraw: bool,
    pub bdraw: bool,
    pub wtakeback: bool,
    pub btakeback: bool,
    /// Seconds until the win can be claimed (unix ms deadline), when the opponent left.
    pub opponent_gone_deadline: Option<u64>,
    // Derived values.
    pub turn: Side,
    pub fen: String,
    pub san: Vec<String>,
    pub last_san: Option<String>,
    pub last_move_label: Option<String>,
    pub check: bool,
}

impl GameSnapshot {
    pub fn player(&self, side: Side) -> &PlayerInfo {
        match side {
            Side::White => &self.white,
            Side::Black => &self.black,
        }
    }

    pub fn me(&self) -> &PlayerInfo {
        self.player(self.my_color)
    }

    pub fn opponent(&self) -> &PlayerInfo {
        self.player(self.my_color.opposite())
    }

    pub fn is_over(&self) -> bool {
        is_finished_status(&self.status)
    }

    pub fn is_my_turn(&self) -> bool {
        !self.is_over() && self.turn == self.my_color
    }

    /// Remaining time of `side` in ms at `now_ms`, accounting for the running clock.
    pub fn time_left(&self, side: Side, now_ms: u64) -> Option<u64> {
        let base = match side {
            Side::White => self.wtime,
            Side::Black => self.btime,
        }?;
        if self.clock_running && !self.is_over() && side == self.turn {
            Some(base.saturating_sub(now_ms.saturating_sub(self.clock_ts)))
        } else {
            Some(base)
        }
    }

    pub fn time_control(&self) -> String {
        match (self.clock_initial, self.clock_increment) {
            (Some(i), Some(inc)) => format_time_control(i / 1000, inc / 1000),
            _ => "∞".into(),
        }
    }

    pub fn result(&self) -> &'static str {
        if !self.is_over() {
            return "*";
        }
        match self.winner {
            Some(Side::White) => "1-0",
            Some(Side::Black) => "0-1",
            None if self.status == "aborted" || self.status == "noStart" => "",
            None => "½-½",
        }
    }

    pub fn end_reason(&self) -> String {
        let loser = self.winner.map(|w| self.player(w.opposite()).display_name());
        match self.status.as_str() {
            "mate" => "Xeque-mate".into(),
            "resign" => match loser {
                Some(l) => format!("{l} desistiu"),
                None => "Desistência".into(),
            },
            "stalemate" => "Afogamento".into(),
            "timeout" => match loser {
                Some(l) => format!("{l} abandonou a partida"),
                None => "Abandono".into(),
            },
            "draw" => "Empate".into(),
            "outoftime" => match loser {
                Some(l) => format!("Tempo esgotado ({l})"),
                None => "Tempo esgotado".into(),
            },
            "cheat" => "Trapaça detectada".into(),
            "noStart" => "Partida não iniciada".into(),
            "aborted" => "Partida abortada".into(),
            "insufficientMaterialClaim" => "Material insuficiente".into(),
            "variantEnd" => "Fim pela regra da variante".into(),
            "started" | "created" => String::new(),
            other => other.to_string(),
        }
    }

    /// Result text from the user's point of view ("Vitória", "Derrota", "Empate").
    pub fn outcome_for_me(&self) -> &'static str {
        match self.winner {
            Some(w) if w == self.my_color => "Vitória",
            Some(_) => "Derrota",
            None if self.status == "aborted" || self.status == "noStart" => "Abortada",
            None => "Empate",
        }
    }
}

pub fn is_finished_status(status: &str) -> bool {
    !matches!(status, "created" | "started")
}

pub fn format_time_control(limit_secs: u64, inc_secs: u64) -> String {
    let mins = match limit_secs {
        15 => "¼".to_string(),
        30 => "½".to_string(),
        45 => "¾".to_string(),
        90 => "1.5".to_string(),
        s => format!("{}", s / 60),
    };
    format!("{mins}+{inc_secs}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSummary {
    pub id: String,
    pub opponent: String,
    pub color: Side,
    pub my_turn: bool,
    pub speed: String,
    pub variant: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeInfo {
    pub id: String,
    /// Challenger (incoming) or challenged user (outgoing).
    pub user: String,
    pub rating: Option<u32>,
    pub incoming: bool,
    pub speed: String,
    pub time_control: String,
    pub variant: String,
    pub rated: bool,
    pub color: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    /// Connected to the Lichess event stream.
    pub online: bool,
    pub username: Option<String>,
    pub board_visible: bool,
    pub seeking: bool,
    pub game: Option<GameSnapshot>,
    pub games: Vec<GameSummary>,
    pub challenges: Vec<ChallengeInfo>,
    /// Last informational/error message (expires after a few seconds).
    pub message: Option<String>,
    /// Unix ms of `message`; lets clients tell repeated messages apart.
    pub message_ts: u64,
    /// Persistent error (e.g. missing/invalid token).
    pub error: Option<String>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Lichess-like clock text: `MM:SS`, `H:MM:SS`, `MM:SS.d` below 10 s.
pub fn format_clock(ms: u64, tenths: bool) -> String {
    const DAY: u64 = 86_400_000;
    if ms >= DAY {
        let days = ms / DAY;
        let hours = (ms % DAY) / 3_600_000;
        return format!("{days}d {hours}h");
    }
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else if tenths && ms < 10_000 {
        format!("{mins:02}:{secs:02}.{}", (ms % 1000) / 100)
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_format() {
        assert_eq!(format_clock(180_000, true), "03:00");
        assert_eq!(format_clock(9_450, true), "00:09.4");
        assert_eq!(format_clock(9_450, false), "00:09");
        assert_eq!(format_clock(3_723_000, true), "1:02:03");
        assert_eq!(format_clock(2 * 86_400_000 + 3_600_000 * 5, true), "2d 5h");
    }

    #[test]
    fn time_control() {
        assert_eq!(format_time_control(600, 5), "10+5");
        assert_eq!(format_time_control(30, 0), "½+0");
    }
}
