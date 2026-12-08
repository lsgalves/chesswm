// SPDX-License-Identifier: GPL-2.0-or-later
mod chess;
mod config;
mod daemon;
mod gui;
mod hotkeys;
mod ipc;
mod lichess;
mod sound;
mod state;
mod status;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::Config;
use crate::daemon::{Shared, UserEvent};
use crate::ipc::Cmd;

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        eprintln!("[chesswm {}] {}", $crate::log_time(), format!($($arg)*));
    }};
}

pub fn log_time() -> String {
    let secs = state::now_ms() / 1000;
    format!("{:02}:{:02}:{:02}Z", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}

#[derive(Parser)]
#[command(name = "chesswm", version, about = "Xadrez no Lichess (Board API) integrado ao seu window manager")]
struct Cli {
    /// Arquivo de configuração (padrão: ~/.config/chesswm/config.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum ColorArg {
    Random,
    White,
    Black,
}

impl ColorArg {
    fn as_str(self) -> &'static str {
        match self {
            ColorArg::Random => "random",
            ColorArg::White => "white",
            ColorArg::Black => "black",
        }
    }
}

#[derive(Args)]
struct TimeArgs {
    /// Tempo inicial em minutos
    #[arg(default_value_t = 10.0)]
    minutes: f32,
    /// Incremento em segundos
    #[arg(default_value_t = 0)]
    increment: u32,
    /// Cor das suas peças
    #[arg(long, value_enum, default_value_t = ColorArg::Random)]
    color: ColorArg,
    /// Variante (standard, chess960, ...)
    #[arg(long, default_value = "standard")]
    variant: String,
}

#[derive(Subcommand)]
enum Command {
    /// Inicia o daemon: conexão com o Lichess, janela do tabuleiro, sons e IPC
    Daemon {
        /// Não abre janelas (só status/sons/CLI)
        #[arg(long)]
        headless: bool,
    },
    /// Abre/fecha o tabuleiro (a partida continua com ele fechado)
    Toggle,
    /// Abre o tabuleiro
    Show,
    /// Fecha o tabuleiro
    Hide,
    /// Imprime o status da partida para barras (i3blocks, polybar, waybar…)
    Status {
        /// Formato de saída
        #[arg(long, short, value_enum, default_value_t = status::Mode::Plain)]
        mode: status::Mode,
        /// Continua rodando e imprime uma linha a cada mudança (modo persistente)
        #[arg(long, short)]
        follow: bool,
    },
    /// Filtro para o i3status: `status_command i3status | chesswm i3status`
    I3status {
        /// Coloca o bloco do xadrez no fim da barra
        #[arg(long)]
        end: bool,
    },
    /// Procura um adversário no lobby (o Board API só aceita rápidas/clássicas)
    Seek {
        #[command(flatten)]
        time: TimeArgs,
        /// Partida ranqueada
        #[arg(long)]
        rated: bool,
        /// Partida por correspondência com N dias por lance
        #[arg(long)]
        days: Option<u32>,
    },
    /// Cancela a busca por adversário
    CancelSeek,
    /// Joga contra o Stockfish do Lichess
    Ai {
        #[command(flatten)]
        time: TimeArgs,
        /// Nível do Stockfish (1-8)
        #[arg(long, short, default_value_t = 3)]
        level: u8,
    },
    /// Desafia um usuário
    Challenge {
        user: String,
        #[command(flatten)]
        time: TimeArgs,
        #[arg(long)]
        rated: bool,
    },
    /// Aceita um desafio recebido (sem id: o mais recente)
    Accept { id: Option<String> },
    /// Recusa um desafio recebido (sem id: o mais recente)
    Decline { id: Option<String> },
    /// Faz um lance em UCI (e2e4) ou SAN (Nf3)
    Move { mv: String },
    /// Desiste da partida
    Resign,
    /// Aborta a partida (antes do segundo lance)
    Abort,
    /// Propõe/aceita empate (--decline recusa)
    Draw {
        #[arg(long)]
        decline: bool,
    },
    /// Pede/aceita voltar o lance (--decline recusa)
    Takeback {
        #[arg(long)]
        decline: bool,
    },
    /// Reivindica a vitória quando o oponente abandona
    ClaimVictory,
    /// Lista as partidas em andamento
    Games,
    /// Seleciona qual partida é exibida
    Switch { id: String },
    /// Encerra o daemon
    Quit,
    /// Toca os sons de aviso
    TestSound,
    /// Mostra onde fica a configuração (--init cria um arquivo de exemplo)
    Config {
        #[arg(long)]
        init: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chesswm: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn send(cmd: Cmd) -> Result<()> {
    let reply = ipc::request(&cmd)?;
    if reply.ok {
        if let Some(m) = reply.message.filter(|m| m != "ok") {
            println!("{m}");
        }
        Ok(())
    } else {
        bail!(reply.message.unwrap_or_else(|| "erro".into()))
    }
}

fn run(cli: Cli) -> Result<()> {
    let cfg = Config::load(cli.config.as_deref())?;
    match cli.command {
        Command::Daemon { headless } => run_daemon(cfg, headless),
        Command::Toggle => send(Cmd::Toggle),
        Command::Show => send(Cmd::Show),
        Command::Hide => send(Cmd::Hide),
        Command::Status { mode, follow } => status::run(&cfg.status, mode, follow),
        Command::I3status { end } => status::i3status_wrapper(&cfg.status, !end),
        Command::Seek { time, rated, days } => send(Cmd::Seek {
            time: time.minutes,
            increment: time.increment,
            rated,
            color: time.color.as_str().into(),
            variant: time.variant,
            days,
        }),
        Command::CancelSeek => send(Cmd::CancelSeek),
        Command::Ai { time, level } => send(Cmd::Ai {
            level,
            time: time.minutes,
            increment: time.increment,
            color: time.color.as_str().into(),
            variant: time.variant,
        }),
        Command::Challenge { user, time, rated } => send(Cmd::Challenge {
            user,
            time: time.minutes,
            increment: time.increment,
            rated,
            color: time.color.as_str().into(),
            variant: time.variant,
        }),
        Command::Accept { id } => send(Cmd::Accept { id }),
        Command::Decline { id } => send(Cmd::Decline { id }),
        Command::Move { mv } => send(Cmd::Move { mv }),
        Command::Resign => send(Cmd::Resign),
        Command::Abort => send(Cmd::Abort),
        Command::Draw { decline } => send(Cmd::Draw { accept: !decline }),
        Command::Takeback { decline } => send(Cmd::Takeback { accept: !decline }),
        Command::ClaimVictory => send(Cmd::ClaimVictory),
        Command::Games => {
            let snap = ipc::status()?;
            if snap.games.is_empty() {
                println!("nenhuma partida em andamento");
            }
            let active = snap.game.as_ref().map(|g| g.id.clone());
            for g in snap.games {
                let mark = if Some(&g.id) == active.as_ref() { "*" } else { " " };
                let turn = if g.my_turn { "sua vez" } else { "vez do oponente" };
                println!("{mark} {}  vs {:<20} {:<14} {turn}", g.id, g.opponent, g.speed);
            }
            Ok(())
        }
        Command::Switch { id } => send(Cmd::Switch { id }),
        Command::Quit => send(Cmd::Quit),
        Command::TestSound => {
            daemon::test_sounds(&cfg);
            Ok(())
        }
        Command::Config { init } => {
            let path = cli.config.unwrap_or_else(config::default_path);
            if init {
                if path.exists() {
                    bail!("{} já existe", path.display());
                }
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, config::EXAMPLE_CONFIG)?;
                println!("configuração criada em {}", path.display());
            } else {
                println!("{}", path.display());
                if !path.exists() {
                    println!("(não existe; use `chesswm config --init` para criar um exemplo)");
                }
            }
            Ok(())
        }
    }
}

fn run_daemon(cfg: Config, headless: bool) -> Result<()> {
    if ipc::daemon_running() {
        bail!("o daemon já está rodando");
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;

    let event_loop = if headless {
        None
    } else {
        match winit::event_loop::EventLoop::<UserEvent>::with_user_event().build() {
            Ok(el) => Some(el),
            Err(e) => {
                log!("sem interface gráfica ({e}); rodando sem janela");
                None
            }
        }
    };

    match event_loop {
        Some(event_loop) => {
            let proxy = event_loop.create_proxy();
            let shared = Shared::start(cfg.clone(), &rt, Some(proxy.clone()));
            let _hotkeys = hotkeys::setup(&cfg.hotkeys, proxy);
            let mut app = gui::App::new(shared);
            event_loop.run_app(&mut app)?;
        }
        None => {
            let _shared = Shared::start(cfg, &rt, None);
            rt.block_on(std::future::pending::<()>());
        }
    }
    rt.shutdown_timeout(std::time::Duration::from_millis(300));
    let _ = std::fs::remove_file(ipc::socket_path());
    Ok(())
}
