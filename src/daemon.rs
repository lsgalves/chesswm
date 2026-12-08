// SPDX-License-Identifier: GPL-2.0-or-later
//! The daemon: talks to Lichess (event stream, game stream, actions), keeps the
//! state, plays sounds and notifies the GUI and the IPC subscribers.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use winit::event_loop::EventLoopProxy;

use crate::chess;
use crate::config::Config;
use crate::ipc::{Cmd, Reply};
use crate::lichess::{self, Account, Api, Challenge, EventGame, GameFull, GameState, OpponentGone};
use crate::sound::{Sound, SoundPlayer};
use crate::state::{
    is_finished_status, now_ms, ChallengeInfo, GameSnapshot, GameSummary, PlayerInfo, Side, Snapshot,
};

#[derive(Debug, Clone)]
pub enum UserEvent {
    StateChanged,
    Show,
    Hide,
    Toggle,
    Quit,
}

const MESSAGE_TTL: Duration = Duration::from_secs(7);
const STREAM_IDLE: Duration = Duration::from_secs(75);
/// Lichess sends every ongoing game right after the event stream opens; games
/// announced within this window are not treated as "new".
const SYNC_WINDOW: Duration = Duration::from_millis(2500);

pub struct Shared {
    inner: Mutex<Inner>,
    version: watch::Sender<u64>,
    proxy: Mutex<Option<EventLoopProxy<UserEvent>>>,
    pub cfg: Config,
    api: Option<Api>,
    sound: SoundPlayer,
    rt: tokio::runtime::Handle,
}

#[derive(Default)]
struct Inner {
    user: Option<Account>,
    online: bool,
    connected_at: Option<Instant>,
    games: Vec<GameSummary>,
    game: Option<GameData>,
    game_task: Option<(String, JoinHandle<()>)>,
    challenges: Vec<ChallengeInfo>,
    seek: Option<(u64, JoinHandle<()>)>,
    seek_counter: u64,
    message: Option<(String, Instant, u64)>,
    error: Option<String>,
    board_visible: bool,
    low_time_warned: Option<String>,
}

struct GameData {
    id: String,
    variant: String,
    variant_name: String,
    speed: String,
    rated: bool,
    initial_fen: String,
    initial_turn: Side,
    my_color: Side,
    white: PlayerInfo,
    black: PlayerInfo,
    moves: Vec<String>,
    /// (uci, number of confirmed moves when it was sent)
    pending: Option<(String, usize)>,
    wtime: Option<u64>,
    btime: Option<u64>,
    winc: u64,
    binc: u64,
    clock_initial: Option<u64>,
    clock_increment: Option<u64>,
    clock_ts: u64,
    status: String,
    winner: Option<Side>,
    wdraw: bool,
    bdraw: bool,
    wtakeback: bool,
    btakeback: bool,
    opponent_gone_deadline: Option<u64>,
}

impl GameData {
    fn ply_count(&self) -> usize {
        self.moves.len() + usize::from(self.pending.is_some())
    }

    fn turn(&self) -> Side {
        if self.ply_count() % 2 == 0 {
            self.initial_turn
        } else {
            self.initial_turn.opposite()
        }
    }

    fn is_over(&self) -> bool {
        is_finished_status(&self.status)
    }

    /// On Lichess the clock only starts after both players made their first move.
    fn clock_running(&self) -> bool {
        self.status == "started" && self.wtime.is_some() && self.moves.len() >= 2
    }

    fn time_left(&self, side: Side, now: u64) -> Option<u64> {
        let base = if side == Side::White { self.wtime } else { self.btime }?;
        if self.clock_running() && side == self.turn() {
            Some(base.saturating_sub(now.saturating_sub(self.clock_ts)))
        } else {
            Some(base)
        }
    }

    fn snapshot(&self) -> GameSnapshot {
        let mut all = self.moves.clone();
        if let Some((p, _)) = &self.pending {
            all.push(p.clone());
        }
        let replay = chess::replay(&self.variant, &self.initial_fen, &all);
        let fen = shakmaty::fen::Fen::from_position(replay.pos.clone(), shakmaty::EnPassantMode::Legal).to_string();
        let last_index = replay.san.len().checked_sub(1);
        GameSnapshot {
            id: self.id.clone(),
            variant: self.variant.clone(),
            variant_name: self.variant_name.clone(),
            speed: self.speed.clone(),
            rated: self.rated,
            initial_fen: self.initial_fen.clone(),
            my_color: self.my_color,
            white: self.white.clone(),
            black: self.black.clone(),
            moves: self.moves.clone(),
            pending: self.pending.as_ref().map(|(p, _)| p.clone()),
            wtime: self.wtime,
            btime: self.btime,
            winc: self.winc,
            binc: self.binc,
            clock_initial: self.clock_initial,
            clock_increment: self.clock_increment,
            clock_ts: self.clock_ts,
            clock_running: self.clock_running(),
            status: self.status.clone(),
            winner: self.winner,
            wdraw: self.wdraw,
            bdraw: self.bdraw,
            wtakeback: self.wtakeback,
            btakeback: self.btakeback,
            opponent_gone_deadline: self.opponent_gone_deadline,
            turn: Side::from_color(shakmaty::Position::turn(&replay.pos)),
            fen,
            last_san: last_index.and_then(|i| replay.san.get(i).cloned()),
            last_move_label: last_index.and_then(|i| replay.move_label(i)),
            check: shakmaty::Position::is_check(&replay.pos),
            san: replay.san,
        }
    }
}

fn player_info(p: &lichess::GamePlayer) -> PlayerInfo {
    PlayerInfo {
        name: p.name.clone().or_else(|| p.id.clone()).unwrap_or_else(|| {
            if p.ai_level.is_some() {
                "Stockfish".into()
            } else {
                "Anônimo".into()
            }
        }),
        title: p.title.clone(),
        rating: p.rating,
        provisional: p.provisional,
        ai_level: p.ai_level,
    }
}

fn clock_value(v: Option<f64>) -> Option<u64> {
    // Correspondence games without a deadline report i32::MAX.
    v.filter(|t| *t >= 0.0 && *t < 2_147_483_647.0).map(|t| t as u64)
}

impl Shared {
    pub fn start(cfg: Config, rt: &tokio::runtime::Runtime, proxy: Option<EventLoopProxy<UserEvent>>) -> Arc<Shared> {
        let (version, _) = watch::channel(0u64);
        let mut inner = Inner::default();
        let api = match cfg.resolve_token() {
            Ok(token) => match Api::new(&cfg.server, &token) {
                Ok(api) => Some(api),
                Err(e) => {
                    inner.error = Some(format!("erro ao criar cliente HTTP: {e}"));
                    None
                }
            },
            Err(e) => {
                crate::log!("{e:#}");
                inner.error = Some("Token do Lichess não configurado (veja `chesswm config`)".into());
                None
            }
        };
        let shared = Arc::new(Shared {
            inner: Mutex::new(inner),
            version,
            proxy: Mutex::new(proxy),
            sound: SoundPlayer::new(&cfg.sound),
            cfg,
            api,
            rt: rt.handle().clone(),
        });
        {
            let s = shared.clone();
            rt.spawn(async move {
                if let Err(e) = crate::ipc::serve(s.clone()).await {
                    crate::log!("servidor IPC: {e:#}");
                    s.set_error(format!("IPC indisponível: {e}"));
                }
            });
        }
        if shared.api.is_some() {
            rt.spawn(shared.clone().run());
        }
        rt.spawn(shared.clone().ticker());
        shared
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn notify(&self) {
        self.version.send_modify(|v| *v += 1);
        if let Some(p) = self.proxy.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = p.send_event(UserEvent::StateChanged);
        }
    }

    fn send_ui(&self, ev: UserEvent) -> bool {
        match self.proxy.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(p) => p.send_event(ev).is_ok(),
            None => false,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        let message = inner.message.as_ref().filter(|(_, t, _)| t.elapsed() < MESSAGE_TTL);
        Snapshot {
            online: inner.online,
            username: inner.user.as_ref().map(|u| u.username.clone()),
            board_visible: inner.board_visible,
            seeking: inner.seek.is_some(),
            game: inner.game.as_ref().map(GameData::snapshot),
            games: inner.games.clone(),
            challenges: inner.challenges.clone(),
            message: message.map(|(m, _, _)| m.clone()),
            message_ts: message.map(|(_, _, ts)| *ts).unwrap_or(0),
            error: inner.error.clone(),
        }
    }

    pub fn set_message(&self, msg: impl Into<String>) {
        let msg = msg.into();
        crate::log!("{msg}");
        self.lock().message = Some((msg, Instant::now(), now_ms()));
        self.notify();
    }

    fn set_error(&self, msg: impl Into<String>) {
        self.lock().error = Some(msg.into());
        self.notify();
    }

    pub fn set_board_visible(&self, visible: bool) {
        let changed = {
            let mut inner = self.lock();
            let changed = inner.board_visible != visible;
            inner.board_visible = visible;
            changed
        };
        if changed {
            self.version.send_modify(|v| *v += 1);
        }
    }

    /// Runs a command without waiting (used by the GUI). Errors become messages.
    pub fn spawn_cmd(self: &Arc<Self>, cmd: Cmd) {
        let me = self.clone();
        self.rt.spawn(async move {
            let reply = me.execute(cmd).await;
            if !reply.ok {
                if let Some(m) = reply.message {
                    me.set_message(m);
                }
            }
        });
    }

    pub async fn execute(self: &Arc<Self>, cmd: Cmd) -> Reply {
        let window = |ev: UserEvent, ok: &str| {
            if self.send_ui(ev) {
                Reply::ok(ok)
            } else {
                Reply::err("o daemon está rodando sem interface gráfica")
            }
        };
        match cmd {
            Cmd::Toggle => window(UserEvent::Toggle, "ok"),
            Cmd::Show => window(UserEvent::Show, "ok"),
            Cmd::Hide => window(UserEvent::Hide, "ok"),
            Cmd::Quit => {
                if !self.send_ui(UserEvent::Quit) {
                    tokio::spawn(async {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        std::process::exit(0);
                    });
                }
                Reply::ok("encerrando")
            }
            Cmd::Status | Cmd::Subscribe => Reply::err("comando não suportado aqui"),
            Cmd::Move { mv } => self.do_move(&mv).await,
            Cmd::Resign => self.game_action("resign", "Você desistiu").await,
            Cmd::Abort => self.game_action("abort", "Partida abortada").await,
            Cmd::Draw { accept: true } => self.game_action("draw/yes", "Empate proposto/aceito").await,
            Cmd::Draw { accept: false } => self.game_action("draw/no", "Empate recusado").await,
            Cmd::Takeback { accept: true } => self.game_action("takeback/yes", "Volta de lance proposta/aceita").await,
            Cmd::Takeback { accept: false } => self.game_action("takeback/no", "Volta de lance recusada").await,
            Cmd::ClaimVictory => self.game_action("claim-victory", "Vitória reivindicada").await,
            Cmd::Seek { time, increment, rated, color, variant, days } => {
                self.start_seek(time, increment, rated, color, variant, days).await
            }
            Cmd::CancelSeek => self.cancel_seek(),
            Cmd::Ai { level, time, increment, color, variant } => {
                let Some(api) = self.api.clone() else { return self.no_api() };
                let limit = (time * 60.0).round() as u32;
                match api.challenge_ai(level.clamp(1, 8), limit, increment, &color, &variant).await {
                    Ok(_) => Reply::ok(format!("Partida contra o Stockfish nível {level} criada")),
                    Err(e) => Reply::err(format!("Erro ao desafiar o Stockfish: {e}")),
                }
            }
            Cmd::Challenge { user, time, increment, rated, color, variant } => {
                let Some(api) = self.api.clone() else { return self.no_api() };
                let limit = (time * 60.0).round() as u32;
                match api.challenge_user(&user, limit, increment, rated, &color, &variant).await {
                    Ok(_) => {
                        let msg = format!("Desafio enviado para {user}");
                        self.set_message(msg.clone());
                        Reply::ok(msg)
                    }
                    Err(e) => Reply::err(format!("Erro ao desafiar {user}: {e}")),
                }
            }
            Cmd::Accept { id } => self.challenge_action(id, "accept").await,
            Cmd::Decline { id } => self.challenge_action(id, "decline").await,
            Cmd::Switch { id } => {
                self.activate(id.clone());
                Reply::ok(format!("Partida {id} selecionada"))
            }
        }
    }

    fn no_api(&self) -> Reply {
        Reply::err(self.lock().error.clone().unwrap_or_else(|| "sem conexão com o Lichess".into()))
    }

    async fn do_move(self: &Arc<Self>, input: &str) -> Reply {
        let Some(api) = self.api.clone() else { return self.no_api() };
        let (game_id, uci) = {
            let mut inner = self.lock();
            let Some(g) = inner.game.as_mut() else { return Reply::err("Nenhuma partida em andamento") };
            if g.is_over() {
                return Reply::err("A partida já terminou");
            }
            if g.pending.is_some() {
                return Reply::err("Aguardando a confirmação do lance anterior");
            }
            let replay = chess::replay(&g.variant, &g.initial_fen, &g.moves);
            if Side::from_color(shakmaty::Position::turn(&replay.pos)) != g.my_color {
                return Reply::err("Não é a sua vez");
            }
            let (_, mode) = chess::variant_of(&g.variant);
            let Some(uci) = chess::resolve_move(&replay.pos, mode, input) else {
                return Reply::err(format!("Lance inválido: {input}"));
            };
            // Stop our clock now, like the Lichess client does, instead of
            // waiting for the server to confirm the move.
            let now = now_ms();
            if g.clock_running() {
                let mine = g.time_left(g.my_color, now);
                match g.my_color {
                    Side::White => g.wtime = mine,
                    Side::Black => g.btime = mine,
                }
            }
            g.clock_ts = now;
            g.pending = Some((uci.clone(), g.moves.len()));
            (g.id.clone(), uci)
        };
        self.notify();
        match api.make_move(&game_id, &uci).await {
            Ok(()) => Reply::ok(uci),
            Err(e) => {
                {
                    let mut inner = self.lock();
                    if let Some(g) = inner.game.as_mut().filter(|g| g.id == game_id) {
                        if g.pending.as_ref().map(|(p, _)| p == &uci).unwrap_or(false) {
                            g.pending = None;
                        }
                    }
                }
                self.notify();
                Reply::err(format!("Lance {uci} rejeitado: {e}"))
            }
        }
    }

    async fn game_action(self: &Arc<Self>, action: &str, ok_msg: &str) -> Reply {
        let Some(api) = self.api.clone() else { return self.no_api() };
        let Some(id) = self.lock().game.as_ref().map(|g| g.id.clone()) else {
            return Reply::err("Nenhuma partida em andamento");
        };
        match api.game_action(&id, action).await {
            Ok(()) => Reply::ok(ok_msg),
            Err(e) => Reply::err(format!("Erro ({action}): {e}")),
        }
    }

    async fn challenge_action(self: &Arc<Self>, id: Option<String>, action: &str) -> Reply {
        let Some(api) = self.api.clone() else { return self.no_api() };
        let id = match id {
            Some(id) => id,
            None => match self.lock().challenges.iter().rev().find(|c| c.incoming) {
                Some(c) => c.id.clone(),
                None => return Reply::err("Nenhum desafio recebido"),
            },
        };
        match api.challenge_action(&id, action).await {
            Ok(()) => {
                self.lock().challenges.retain(|c| c.id != id);
                self.notify();
                Reply::ok(if action == "accept" { "Desafio aceito" } else { "Desafio recusado" })
            }
            Err(e) => Reply::err(format!("Erro ao responder o desafio: {e}")),
        }
    }

    async fn start_seek(
        self: &Arc<Self>,
        time: f32,
        increment: u32,
        rated: bool,
        color: String,
        variant: String,
        days: Option<u32>,
    ) -> Reply {
        let Some(api) = self.api.clone() else { return self.no_api() };
        let mut form = vec![("rated", rated.to_string()), ("variant", variant), ("color", color)];
        if let Some(days) = days {
            // Correspondence seeks return immediately.
            form.push(("days", days.to_string()));
            return match api.post("/api/board/seek", &form).await {
                Ok(_) => Reply::ok("Busca por correspondência criada"),
                Err(e) => Reply::err(format!("Erro na busca: {e}")),
            };
        }
        form.push(("time", format!("{time}")));
        form.push(("increment", increment.to_string()));
        let mut inner = self.lock();
        if inner.seek.as_ref().map(|(_, h)| !h.is_finished()).unwrap_or(false) {
            return Reply::err("Já existe uma busca em andamento");
        }
        inner.seek_counter += 1;
        let seek_id = inner.seek_counter;
        let me = self.clone();
        let handle = self.rt.spawn(async move {
            match api.post_stream("/api/board/seek", &form).await {
                Ok(mut reader) => {
                    // The seek stays active while the connection is open; Lichess
                    // closes it when a game starts.
                    while let Ok(Some(_)) = reader.next_line(Duration::from_secs(3600)).await {}
                }
                Err(e) => me.set_message(format!("Erro na busca: {e}")),
            }
            let mut inner = me.lock();
            if inner.seek.as_ref().map(|(id, _)| *id == seek_id).unwrap_or(false) {
                inner.seek = None;
            }
            drop(inner);
            me.notify();
        });
        inner.seek = Some((seek_id, handle));
        drop(inner);
        self.notify();
        Reply::ok(format!("Procurando adversário ({}+{increment})…", time))
    }

    fn cancel_seek(&self) -> Reply {
        let seek = self.lock().seek.take();
        match seek {
            Some((_, handle)) => {
                handle.abort();
                self.notify();
                Reply::ok("Busca cancelada")
            }
            None => Reply::err("Nenhuma busca em andamento"),
        }
    }

    // -----------------------------------------------------------------------
    // Streams

    async fn run(self: Arc<Self>) {
        let api = self.api.clone().expect("api");
        loop {
            match api.account().await {
                Ok(acc) => {
                    crate::log!("conectado como {}", acc.username);
                    let mut inner = self.lock();
                    inner.user = Some(acc);
                    inner.error = None;
                    break;
                }
                Err(e) => {
                    crate::log!("erro ao obter a conta: {e:#}");
                    if lichess::error_status(&e) == Some(401) {
                        self.set_error("Token do Lichess inválido ou expirado");
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
        self.notify();
        let mut backoff = 2u64;
        loop {
            match api.stream("/api/stream/event").await {
                Ok(mut reader) => {
                    backoff = 2;
                    {
                        let mut inner = self.lock();
                        inner.online = true;
                        inner.connected_at = Some(Instant::now());
                    }
                    self.notify();
                    loop {
                        match reader.next_line(STREAM_IDLE).await {
                            Ok(Some(line)) if line.is_empty() => {}
                            Ok(Some(line)) => self.handle_event_line(&line),
                            Ok(None) => break,
                            Err(e) => {
                                crate::log!("stream de eventos: {e:#}");
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    crate::log!("erro ao abrir o stream de eventos: {e:#}");
                    match lichess::error_status(&e) {
                        Some(401) => {
                            self.set_error("Token do Lichess inválido ou sem permissão");
                            backoff = 60;
                        }
                        Some(429) => backoff = 60,
                        _ => {}
                    }
                }
            }
            self.lock().online = false;
            self.notify();
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
        }
    }

    fn handle_event_line(self: &Arc<Self>, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            crate::log!("evento inválido: {line}");
            return;
        };
        match v.get("type").and_then(Value::as_str).unwrap_or("") {
            "gameStart" => match serde_json::from_value::<EventGame>(v["game"].clone()) {
                Ok(g) => self.on_game_start(g),
                Err(e) => crate::log!("gameStart inválido: {e}"),
            },
            "gameFinish" => {
                let id = v["game"]["gameId"].as_str().or_else(|| v["game"]["id"].as_str()).unwrap_or("").to_string();
                self.lock().games.retain(|g| g.id != id);
                self.notify();
            }
            "challenge" => match serde_json::from_value::<Challenge>(v["challenge"].clone()) {
                Ok(c) => self.on_challenge(c),
                Err(e) => crate::log!("challenge inválido: {e}"),
            },
            "challengeCanceled" | "challengeDeclined" => {
                let declined = v["type"] == "challengeDeclined";
                let id = v["challenge"]["id"].as_str().unwrap_or("").to_string();
                let removed = {
                    let mut inner = self.lock();
                    let removed = inner.challenges.iter().find(|c| c.id == id).cloned();
                    inner.challenges.retain(|c| c.id != id);
                    removed
                };
                match removed {
                    Some(c) if declined && !c.incoming => self.set_message(format!("{} recusou o desafio", c.user)),
                    _ => self.notify(),
                }
            }
            _ => {}
        }
    }

    fn on_game_start(self: &Arc<Self>, g: EventGame) {
        let color = Side::from_str(&g.color).unwrap_or(Side::White);
        let opponent = if let Some(level) = g.opponent.ai {
            format!("Stockfish nível {level}")
        } else {
            g.opponent.username.clone().unwrap_or_else(|| "?".into())
        };
        let summary = GameSummary {
            id: g.game_id.clone(),
            opponent,
            color,
            my_turn: g.is_my_turn,
            speed: g.speed.clone(),
            variant: g.variant.key.clone(),
        };
        let (activate, is_new) = {
            let mut inner = self.lock();
            inner.games.retain(|x| x.id != summary.id);
            inner.games.push(summary);
            inner.challenges.retain(|c| c.id != g.game_id);
            let in_sync = inner.connected_at.map(|t| t.elapsed() < SYNC_WINDOW).unwrap_or(true);
            let current = inner.game_task.as_ref().map(|(id, _)| id.clone());
            let activate = if !in_sync {
                true
            } else {
                match current {
                    None => true,
                    Some(cur) if cur == g.game_id => false,
                    Some(_) => {
                        let finished = inner.game.as_ref().map(|d| d.is_over()).unwrap_or(false);
                        let cur_corr = inner.game.as_ref().map(|d| d.speed == "correspondence").unwrap_or(false);
                        finished || (cur_corr && g.speed != "correspondence")
                    }
                }
            };
            (activate, !in_sync)
        };
        if activate {
            self.activate(g.game_id.clone());
        }
        if is_new {
            if self.cfg.sound.game_start {
                self.sound.play(Sound::Notify);
            }
            if self.cfg.board.open_on_game_start {
                self.send_ui(UserEvent::Show);
            }
        }
        self.notify();
    }

    fn on_challenge(self: &Arc<Self>, c: Challenge) {
        let me = self.lock().user.as_ref().map(|u| u.id.to_lowercase()).unwrap_or_default();
        let incoming = match c.direction.as_deref() {
            Some(d) => d == "in",
            None => c.dest_user.as_ref().map(|u| u.id.to_lowercase() == me).unwrap_or(false),
        };
        let other = if incoming { c.challenger.clone() } else { c.dest_user.clone() };
        let time_control = c.time_control.show.clone().unwrap_or_else(|| match c.time_control.days_per_turn {
            Some(d) => format!("{d} dias"),
            None => "∞".into(),
        });
        let info = ChallengeInfo {
            id: c.id.clone(),
            user: other.as_ref().map(|u| u.name.clone()).unwrap_or_else(|| "Lichess".into()),
            rating: other.as_ref().and_then(|u| u.rating),
            incoming,
            speed: c.speed.clone(),
            time_control,
            variant: c.variant.name.clone(),
            rated: c.rated,
            color: c.color.clone(),
        };
        let is_new = {
            let mut inner = self.lock();
            let is_new = !inner.challenges.iter().any(|x| x.id == info.id);
            inner.challenges.retain(|x| x.id != info.id);
            inner.challenges.push(info.clone());
            is_new
        };
        if incoming && is_new {
            if self.cfg.sound.challenge {
                self.sound.play(Sound::Notify);
            }
            self.set_message(format!(
                "Desafio de {} ({}, {})",
                info.user,
                info.time_control,
                if info.rated { "ranqueada" } else { "casual" }
            ));
        } else {
            self.notify();
        }
    }

    /// Selects the game shown on the board / status bar and streams it.
    pub fn activate(self: &Arc<Self>, id: String) {
        let mut inner = self.lock();
        if let Some((cur, handle)) = &inner.game_task {
            if *cur == id && !handle.is_finished() {
                return;
            }
            handle.abort();
        }
        if inner.game.as_ref().map(|g| g.id != id).unwrap_or(false) {
            inner.game = None;
        }
        let me = self.clone();
        let gid = id.clone();
        let handle = self.rt.spawn(async move { me.game_loop(gid).await });
        inner.game_task = Some((id, handle));
    }

    async fn game_loop(self: Arc<Self>, id: String) {
        let Some(api) = self.api.clone() else { return };
        let mut backoff = 1u64;
        loop {
            match api.stream(&format!("/api/board/game/stream/{id}")).await {
                Ok(mut reader) => {
                    backoff = 1;
                    loop {
                        match reader.next_line(STREAM_IDLE).await {
                            Ok(Some(line)) if line.is_empty() => {}
                            Ok(Some(line)) => self.handle_game_line(&id, &line),
                            Ok(None) => break,
                            Err(e) => {
                                crate::log!("stream da partida {id}: {e:#}");
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    crate::log!("erro ao abrir a partida {id}: {e:#}");
                    match lichess::error_status(&e) {
                        Some(400) | Some(404) => {
                            self.set_message(format!("Não foi possível abrir a partida {id}: {e}"));
                            return;
                        }
                        Some(429) => backoff = 60,
                        _ => {}
                    }
                }
            }
            let finished = {
                let inner = self.lock();
                inner.game.as_ref().map(|g| g.id == id && g.is_over()).unwrap_or(false)
            };
            if finished {
                return;
            }
            tokio::time::sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(30);
        }
    }

    fn handle_game_line(self: &Arc<Self>, id: &str, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            crate::log!("evento de partida inválido: {line}");
            return;
        };
        let mut sounds = Vec::new();
        let mut message = None;
        {
            let mut inner = self.lock();
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "gameFull" => match serde_json::from_value::<GameFull>(v.clone()) {
                    Ok(full) => self.apply_full(&mut inner, id, full, &mut sounds),
                    Err(e) => crate::log!("gameFull inválido: {e}"),
                },
                "gameState" => match serde_json::from_value::<GameState>(v.clone()) {
                    Ok(st) => self.apply_state(&mut inner, id, st, false, &mut sounds),
                    Err(e) => crate::log!("gameState inválido: {e}"),
                },
                "opponentGone" => {
                    let og: OpponentGone = serde_json::from_value(v.clone()).unwrap_or_default();
                    if let Some(g) = inner.game.as_mut().filter(|g| g.id == id) {
                        g.opponent_gone_deadline = if og.gone {
                            Some(now_ms() + og.claim_win_in_seconds.unwrap_or(0).max(0) as u64 * 1000)
                        } else {
                            None
                        };
                        if og.gone && og.claim_win_in_seconds.is_some() {
                            crate::log!("o oponente saiu da partida {id}");
                        }
                    }
                }
                "chatLine" => {
                    let user = v["username"].as_str().unwrap_or("");
                    let text = v["text"].as_str().unwrap_or("");
                    let me = inner.user.as_ref().map(|u| u.username.as_str()).unwrap_or("");
                    if v["room"] == "player" && !user.eq_ignore_ascii_case(me) && user != "lichess" {
                        message = Some(format!("{user}: {text}"));
                    }
                }
                _ => {}
            }
            if let Some(m) = &message {
                inner.message = Some((m.clone(), Instant::now(), now_ms()));
            }
        }
        if let Some(m) = message {
            crate::log!("{m}");
        }
        self.notify();
        for s in sounds {
            self.sound.play(s);
        }
    }

    fn apply_full(
        &self,
        inner: &mut Inner,
        id: &str,
        full: GameFull,
        sounds: &mut Vec<Sound>,
    ) {
        let my_id = inner.user.as_ref().map(|u| u.id.to_lowercase()).unwrap_or_default();
        let is_me = |p: &lichess::GamePlayer| p.id.as_deref().map(|x| x.to_lowercase() == my_id).unwrap_or(false);
        let my_color = if is_me(&full.white) {
            Side::White
        } else if is_me(&full.black) {
            Side::Black
        } else {
            inner.games.iter().find(|g| g.id == id).map(|g| g.color).unwrap_or(Side::White)
        };
        let initial_fen = if full.initial_fen.is_empty() { "startpos".to_string() } else { full.initial_fen.clone() };
        let initial_turn =
            Side::from_color(shakmaty::Position::turn(&chess::initial_position(&full.variant.key, &initial_fen)));
        let previous = inner.game.take().filter(|g| g.id == id);
        let initial = previous.is_none();
        let mut data = GameData {
            id: id.to_string(),
            variant: if full.variant.key.is_empty() { "standard".into() } else { full.variant.key.clone() },
            variant_name: full.variant.name.clone(),
            speed: full.speed.clone(),
            rated: full.rated,
            initial_fen,
            initial_turn,
            my_color,
            white: player_info(&full.white),
            black: player_info(&full.black),
            moves: Vec::new(),
            pending: None,
            wtime: None,
            btime: None,
            winc: 0,
            binc: 0,
            clock_initial: full.clock.as_ref().map(|c| c.initial),
            clock_increment: full.clock.as_ref().map(|c| c.increment),
            clock_ts: now_ms(),
            status: "started".into(),
            winner: None,
            wdraw: false,
            bdraw: false,
            wtakeback: false,
            btakeback: false,
            opponent_gone_deadline: None,
        };
        if let Some(prev) = previous {
            data.moves = prev.moves;
            data.pending = prev.pending;
            data.status = prev.status;
            data.opponent_gone_deadline = prev.opponent_gone_deadline;
        }
        inner.game = Some(data);
        self.apply_state(inner, id, full.state, initial, sounds);
    }

    fn apply_state(
        &self,
        inner: &mut Inner,
        id: &str,
        st: GameState,
        initial: bool,
        sounds: &mut Vec<Sound>,
    ) {
        let cfg = &self.cfg.sound;
        let Some(g) = inner.game.as_mut().filter(|g| g.id == id) else { return };
        let old_len = g.moves.len();
        let was_over = g.is_over();
        let opp_draw_before = if g.my_color == Side::White { g.bdraw } else { g.wdraw };
        let opp_takeback_before = if g.my_color == Side::White { g.btakeback } else { g.wtakeback };

        g.moves = st.moves.split_whitespace().map(str::to_string).collect();
        g.wtime = clock_value(st.wtime);
        g.btime = clock_value(st.btime);
        g.winc = st.winc.unwrap_or(0.0).max(0.0) as u64;
        g.binc = st.binc.unwrap_or(0.0).max(0.0) as u64;
        g.clock_ts = now_ms();
        if !st.status.is_empty() {
            g.status = st.status.clone();
        }
        g.winner = st.winner.as_deref().and_then(Side::from_str);
        g.wdraw = st.wdraw;
        g.bdraw = st.bdraw;
        g.wtakeback = st.wtakeback;
        g.btakeback = st.btakeback;

        if let Some((_, idx)) = &g.pending {
            if g.moves.len() > *idx || g.moves.len() < *idx || g.is_over() {
                g.pending = None;
            }
        }

        if !initial && g.moves.len() > old_len {
            let before = chess::replay(&g.variant, &g.initial_fen, &g.moves[..g.moves.len() - 1]);
            let mover = Side::from_color(shakmaty::Position::turn(&before.pos));
            let capture = g
                .moves
                .last()
                .and_then(|m| chess::parse_uci(&before.pos, m))
                .map(|m| m.is_capture())
                .unwrap_or(false);
            let mine = mover == g.my_color;
            if (mine && cfg.own_move) || (!mine && cfg.opponent_move) {
                sounds.push(if capture { Sound::Capture } else { Sound::Move });
            }
        }

        let opp_draw = if g.my_color == Side::White { g.bdraw } else { g.wdraw };
        let opp_takeback = if g.my_color == Side::White { g.btakeback } else { g.wtakeback };
        if !g.is_over() && opp_draw && !opp_draw_before {
            crate::log!("o oponente propõe empate");
        }
        if !g.is_over() && opp_takeback && !opp_takeback_before {
            crate::log!("o oponente pede para voltar o lance");
        }

        if !initial && !was_over && g.is_over() {
            g.opponent_gone_deadline = None;
            if cfg.game_end {
                sounds.push(Sound::Notify);
            }
            let snap = g.snapshot();
            let reason = snap.end_reason();
            crate::log!("fim da partida {}: {} {}", g.id, snap.result(), reason);
            let gid = g.id.clone();
            inner.games.retain(|x| x.id != gid);
        }
    }

    /// Periodic housekeeping: low time warning and message expiry.
    async fn ticker(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        loop {
            interval.tick().await;
            let mut changed = false;
            let mut low_time = false;
            {
                let mut inner = self.lock();
                if inner.message.as_ref().map(|(_, t, _)| t.elapsed() >= MESSAGE_TTL).unwrap_or(false) {
                    inner.message = None;
                    changed = true;
                }
                if self.cfg.sound.low_time {
                    let warned = inner.low_time_warned.clone();
                    if let Some(g) = inner.game.as_ref() {
                        if !g.is_over() && g.clock_running() && g.turn() == g.my_color && warned.as_deref() != Some(&g.id) {
                            let mut threshold = self.cfg.sound.low_time_seconds * 1000;
                            if let Some(initial) = g.clock_initial {
                                threshold = threshold.min(initial / 4);
                            }
                            if g.time_left(g.my_color, now_ms()).map(|t| t < threshold).unwrap_or(false) {
                                low_time = true;
                                let id = g.id.clone();
                                inner.low_time_warned = Some(id);
                            }
                        }
                    }
                }
            }
            if changed {
                self.notify();
            }
            if low_time {
                self.sound.play(Sound::LowTime);
            }
        }
    }

}

/// Plays every sound once (for `chesswm test-sound`), without a daemon.
pub fn test_sounds(cfg: &Config) {
    let player = SoundPlayer::new(&cfg.sound);
    if !player.config().enabled {
        println!("sons desativados na configuração (sound.enabled = false)");
    }
    for (name, s) in [("lance", Sound::Move), ("captura", Sound::Capture), ("notificação", Sound::Notify), ("pouco tempo", Sound::LowTime)] {
        println!("♪ {name}");
        player.play(s);
        std::thread::sleep(Duration::from_millis(900));
    }
}
