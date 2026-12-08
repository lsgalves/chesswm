// SPDX-License-Identifier: GPL-2.0-or-later
//! Status bar integration: i3blocks, polybar, waybar, i3bar/i3status, plain text.

use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use clap::ValueEnum;
use serde_json::{json, Value};

use crate::config::StatusConfig;
use crate::ipc;
use crate::state::{format_clock, now_ms, GameSnapshot, Side, Snapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    /// Plain text (lemonbar, dzen, scripts…)
    Plain,
    /// One JSON object per line (i3blocks with `format=json`)
    I3blocks,
    /// Text with %{F#rrggbb} color tags
    Polybar,
    /// JSON with text/tooltip/class (waybar `return-type: json`)
    Waybar,
    /// An i3bar protocol block
    I3bar,
}

/// How long the result stays in the bar after the game ends.
const FINISHED_VISIBLE_MS: u64 = 120_000;

pub struct Line {
    pub text: String,
    pub short: String,
    pub color: Option<String>,
    pub class: &'static str,
    pub tooltip: String,
}

fn non_empty(s: &str) -> Option<String> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn fill(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

fn symbol(side: Side) -> &'static str {
    match side {
        Side::White => "♔",
        Side::Black => "♚",
    }
}

fn game_vars(g: &GameSnapshot, cfg: &StatusConfig, now: u64) -> Vec<(&'static str, String)> {
    let time = |side: Side| g.time_left(side, now).map(|t| format_clock(t, false)).unwrap_or_else(|| "∞".into());
    let me = g.my_color;
    let opp = me.opposite();
    let opponent = g.opponent().display_name();
    let turn = if g.is_my_turn() {
        cfg.my_turn_text.clone()
    } else {
        fill(&cfg.opponent_turn_text, &[("opponent", opponent.clone())])
    };
    vec![
        ("my_time", time(me)),
        ("opp_time", time(opp)),
        ("white_time", time(Side::White)),
        ("black_time", time(Side::Black)),
        ("my_symbol", symbol(me).into()),
        ("opp_symbol", symbol(opp).into()),
        ("me", g.me().display_name()),
        ("opponent", opponent),
        ("opp_rating", g.opponent().rating_text()),
        ("white", g.white.display_name()),
        ("black", g.black.display_name()),
        ("last", g.last_move_label.clone().unwrap_or_else(|| "—".into())),
        ("last_san", g.last_san.clone().unwrap_or_default()),
        ("last_uci", g.pending.clone().or_else(|| g.moves.last().cloned()).unwrap_or_default()),
        ("turn", turn),
        ("turn_color", if g.turn == Side::White { "brancas".into() } else { "pretas".into() }),
        ("result", g.result().to_string()),
        ("reason", g.end_reason()),
        ("outcome", g.outcome_for_me().to_string()),
        ("time_control", g.time_control()),
        ("speed", g.speed.clone()),
        ("moves", g.san.len().to_string()),
        ("id", g.id.clone()),
    ]
}

fn game_tooltip(g: &GameSnapshot) -> String {
    format!(
        "{} ({}) vs {} ({}) · {} · {}",
        g.white.display_name(),
        g.white.rating_text(),
        g.black.display_name(),
        g.black.rating_text(),
        g.time_control(),
        if g.rated { "ranqueada" } else { "casual" }
    )
}

pub fn render(snap: Option<&Snapshot>, cfg: &StatusConfig, now: u64) -> Line {
    let Some(snap) = snap else {
        return Line {
            text: cfg.offline_format.clone(),
            short: cfg.offline_format.clone(),
            color: None,
            class: "offline",
            tooltip: "chesswm daemon parado".into(),
        };
    };
    // Priority: game in progress > seek > incoming challenge > recent result > idle.
    if let Some(g) = snap.game.as_ref().filter(|g| !g.is_over()) {
        let vars = game_vars(g, cfg, now);
        let text = fill(&cfg.format, &vars);
        let short = fill("{my_time} {opp_time}", &vars);
        let my_time = g.time_left(g.my_color, now);
        let low = my_time.map(|t| t < cfg.low_time_seconds * 1000).unwrap_or(false) && g.clock_running;
        let (color, class) = if low {
            (non_empty(&cfg.low_time_color), "low-time")
        } else if g.is_my_turn() {
            (non_empty(&cfg.my_turn_color), "my-turn")
        } else {
            (None, "opponent-turn")
        };
        return Line { text, short, color, class, tooltip: game_tooltip(g) };
    }
    if snap.seeking {
        return Line {
            text: cfg.seeking_format.clone(),
            short: cfg.seeking_format.clone(),
            color: None,
            class: "seeking",
            tooltip: "Procurando adversário".into(),
        };
    }
    if let Some(c) = snap.challenges.iter().rev().find(|c| c.incoming) {
        let vars = [
            ("challenger", c.user.clone()),
            ("time_control", c.time_control.clone()),
            ("rating", c.rating.map(|r| r.to_string()).unwrap_or_default()),
            ("variant", c.variant.clone()),
        ];
        let text = fill(&cfg.challenge_format, &vars);
        return Line {
            short: text.clone(),
            text,
            color: non_empty(&cfg.my_turn_color),
            class: "challenge",
            tooltip: "chesswm accept / chesswm decline".into(),
        };
    }
    if let Some(g) = snap.game.as_ref().filter(|g| now.saturating_sub(g.clock_ts) < FINISHED_VISIBLE_MS) {
        let text = fill(&cfg.finished_format, &game_vars(g, cfg, now));
        return Line {
            short: text.clone(),
            text,
            color: non_empty(&cfg.finished_color),
            class: "finished",
            tooltip: game_tooltip(g),
        };
    }
    let tooltip = match (&snap.error, &snap.username, snap.online) {
        (Some(e), _, _) => e.clone(),
        (None, Some(u), true) => format!("{u} · conectado ao Lichess"),
        _ => "desconectado do Lichess".into(),
    };
    Line {
        text: cfg.idle_format.clone(),
        short: cfg.idle_format.clone(),
        color: None,
        class: if snap.error.is_some() { "error" } else { "idle" },
        tooltip,
    }
}

pub fn i3bar_block(line: &Line) -> Value {
    let mut block = json!({
        "name": "chesswm",
        "full_text": line.text,
        "short_text": line.short,
    });
    if let Some(c) = &line.color {
        block["color"] = json!(c);
    }
    block
}

pub fn format_line(line: &Line, mode: Mode) -> String {
    match mode {
        Mode::Plain => line.text.clone(),
        Mode::Polybar => match &line.color {
            Some(c) if !line.text.is_empty() => format!("%{{F{c}}}{}%{{F-}}", line.text),
            _ => line.text.clone(),
        },
        Mode::I3blocks => {
            let mut v = json!({ "full_text": line.text, "short_text": line.short });
            if let Some(c) = &line.color {
                v["color"] = json!(c);
            }
            v.to_string()
        }
        Mode::Waybar => json!({
            "text": line.text,
            "alt": line.class,
            "class": line.class,
            "tooltip": line.tooltip,
        })
        .to_string(),
        Mode::I3bar => i3bar_block(line).to_string(),
    }
}

/// Spawns a thread that keeps a subscription to the daemon and forwards the
/// snapshots (None = daemon unreachable).
fn spawn_subscriber<T: Send + 'static>(tx: mpsc::Sender<T>, wrap: fn(Option<Snapshot>) -> T) {
    std::thread::spawn(move || loop {
        if let Ok(iter) = ipc::subscribe() {
            for snap in iter {
                match snap {
                    Ok(s) => {
                        if tx.send(wrap(Some(s))).is_err() {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        if tx.send(wrap(None)).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
    });
}

pub fn run(cfg: &StatusConfig, mode: Mode, follow: bool) -> Result<()> {
    if !follow {
        let snap = ipc::status().ok();
        println!("{}", format_line(&render(snap.as_ref(), cfg, now_ms()), mode));
        return Ok(());
    }
    if mode == Mode::I3blocks {
        spawn_click_reader();
    }
    let (tx, rx) = mpsc::channel::<Option<Snapshot>>();
    spawn_subscriber(tx, |s| s);
    let mut snap: Option<Snapshot> = None;
    let mut last = None::<String>;
    let stdout = std::io::stdout();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(s) => snap = s,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let out = format_line(&render(snap.as_ref(), cfg, now_ms()), mode);
        if last.as_deref() != Some(out.as_str()) {
            let mut lock = stdout.lock();
            if writeln!(lock, "{out}").and_then(|_| lock.flush()).is_err() {
                return Ok(()); // the bar went away
            }
            last = Some(out);
        }
    }
}

/// In i3blocks' persistent mode, clicks arrive on stdin (one JSON object or a
/// button number per line). A left click toggles the board.
fn spawn_click_reader() {
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let button = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|v| v.get("button").and_then(Value::as_u64))
                .or_else(|| line.trim().parse::<u64>().ok());
            if button == Some(1) {
                let _ = ipc::request(&ipc::Cmd::Toggle);
            }
        }
    });
}

enum WrapMsg {
    Line(String),
    Eof,
    Snap(Box<Option<Snapshot>>),
}

/// `i3status | chesswm i3status`: injects the chess block into i3status' output.
pub fn i3status_wrapper(cfg: &StatusConfig, at_start: bool) -> Result<()> {
    let (tx, rx) = mpsc::channel::<WrapMsg>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                match line {
                    Ok(l) => {
                        if tx.send(WrapMsg::Line(l)).is_err() {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(WrapMsg::Eof);
        });
    }
    spawn_subscriber(tx, |s| WrapMsg::Snap(Box::new(s)));

    let stdout = std::io::stdout();
    let mut snap: Option<Snapshot> = None;
    let mut blocks: Option<Vec<Value>> = None;
    let mut plain: Option<String> = None;
    let mut emitted_first = false;
    let mut last_out = String::new();
    loop {
        let mut force = false;
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(WrapMsg::Line(l)) => {
                let trimmed = l.trim();
                if trimmed.starts_with("{\"version\"") || trimmed == "[" {
                    let mut lock = stdout.lock();
                    writeln!(lock, "{trimmed}")?;
                    lock.flush()?;
                    continue;
                }
                let body = trimmed.strip_prefix(',').unwrap_or(trimmed);
                match serde_json::from_str::<Vec<Value>>(body) {
                    Ok(b) => blocks = Some(b),
                    Err(_) => plain = Some(l.clone()),
                }
                force = true;
            }
            Ok(WrapMsg::Eof) => return Ok(()),
            Ok(WrapMsg::Snap(s)) => snap = *s,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        let line = render(snap.as_ref(), cfg, now_ms());
        let out = if let Some(b) = &blocks {
            let mut all = b.clone();
            if !line.text.is_empty() {
                if at_start {
                    all.insert(0, i3bar_block(&line));
                } else {
                    all.push(i3bar_block(&line));
                }
            }
            let arr = Value::Array(all).to_string();
            if emitted_first {
                format!(",{arr}")
            } else {
                arr
            }
        } else if let Some(p) = &plain {
            if line.text.is_empty() {
                p.clone()
            } else if at_start {
                format!("{} | {p}", line.text)
            } else {
                format!("{p} | {}", line.text)
            }
        } else {
            continue;
        };
        if force || out != last_out {
            let mut lock = stdout.lock();
            writeln!(lock, "{out}")?;
            lock.flush()?;
            if blocks.is_some() {
                emitted_first = true;
            }
            last_out = out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PlayerInfo;

    fn game() -> GameSnapshot {
        GameSnapshot {
            id: "abc".into(),
            variant: "standard".into(),
            variant_name: "Standard".into(),
            speed: "rapid".into(),
            rated: true,
            initial_fen: "startpos".into(),
            my_color: Side::White,
            white: PlayerInfo { name: "eu".into(), rating: Some(1500), ..Default::default() },
            black: PlayerInfo { name: "rival".into(), rating: Some(1600), ..Default::default() },
            moves: vec!["e2e4".into(), "e7e5".into()],
            pending: None,
            wtime: Some(300_000),
            btime: Some(299_000),
            winc: 0,
            binc: 0,
            clock_initial: Some(600_000),
            clock_increment: Some(0),
            clock_ts: 1_000_000,
            clock_running: true,
            status: "started".into(),
            winner: None,
            wdraw: false,
            bdraw: false,
            wtakeback: false,
            btakeback: false,
            opponent_gone_deadline: None,
            turn: Side::White,
            fen: String::new(),
            san: vec!["e4".into(), "e5".into()],
            last_san: Some("e5".into()),
            last_move_label: Some("1… e5".into()),
            check: false,
        }
    }

    #[test]
    fn renders_game_line() {
        let snap = Snapshot { game: Some(game()), ..Default::default() };
        let cfg = StatusConfig::default();
        let line = render(Some(&snap), &cfg, 1_010_000);
        assert_eq!(line.text, "♔ 04:50  ♚ 04:59  1… e5  sua vez");
        assert_eq!(line.class, "my-turn");
        assert_eq!(format_line(&line, Mode::Polybar), "%{F#9bc700}♔ 04:50  ♚ 04:59  1… e5  sua vez%{F-}");
    }
}
