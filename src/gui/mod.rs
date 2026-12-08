// SPDX-License-Identifier: GPL-2.0-or-later
//! The board window (winit + softbuffer + tiny-skia), drawn like the Lichess
//! board: brown theme, cburnett pieces, chessground highlights and animations.

mod board;
mod draw;
mod pieces;
mod text;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use resvg::tiny_skia::Pixmap;
use shakmaty::{Color, Piece, Position, Role, Square};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId, WindowLevel};

use crate::chess;
use crate::config::BoardConfig;
use crate::daemon::{Shared, UserEvent};
use crate::ipc::Cmd;
use crate::state::{format_clock, now_ms, GameSnapshot, Side, Snapshot};
use board::{BoardView, Brush, Geom, Promotion};
use draw::{rgba, Rgba};
use pieces::PieceSet;
use text::{Align, Fonts, Weight};

// Lichess "brown" board and dark theme colors.
const LIGHT_SQ: Rgba = Rgba::hex(0xf0d9b5);
const DARK_SQ: Rgba = Rgba::hex(0xb58863);
const COORD_ON_LIGHT: Rgba = Rgba::hex(0x946f51);
const COORD_ON_DARK: Rgba = Rgba::hex(0xf0d9b5);
const BG: Rgba = Rgba::hex(0x161512);
const BOX: Rgba = Rgba::hex(0x262421);
const ZEBRA: Rgba = Rgba::hex(0x302e2c);
const LINE: Rgba = Rgba::hex(0x3a3835);
const FONT: Rgba = Rgba::hex(0xbababa);
const FONT_DIM: Rgba = Rgba::hex(0x8b8987);
const FONT_CLEAR: Rgba = Rgba::hex(0xe3e3e3);
const PRIMARY: Rgba = Rgba::hex(0x3692e7);
const GOOD: Rgba = Rgba::hex(0x629924);
const BAD: Rgba = Rgba::hex(0xcc3333);
const TITLE: Rgba = Rgba::hex(0xd59020);
const CLOCK_RUNNING: Rgba = Rgba::hex(0x384722);
const CLOCK_EMERG: Rgba = Rgba::hex(0x792c2a);
const CLOCK_EMERG_IDLE: Rgba = Rgba::hex(0x4a2a26);
const ACTIVE_MOVE: Rgba = Rgba::hex(0x2b455c);
const BUTTON: Rgba = Rgba::hex(0x3a3835);
const BUTTON_HOVER: Rgba = Rgba::hex(0x4d4a46);

/// Seek presets (minutes, increment). The Board API only allows rapid and
/// slower games in the lobby.
const SEEK_PRESETS: [(f32, u32); 6] = [(10.0, 0), (10.0, 5), (15.0, 10), (20.0, 0), (30.0, 0), (30.0, 20)];

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Cmd(Cmd),
    Flip,
    ResignAsk,
    Dismiss,
    ToggleRated,
    Hide,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    Normal,
    Good,
    Bad,
    Primary,
    Disabled,
}

struct Button {
    rect: (f32, f32, f32, f32),
    action: Action,
}

struct Layout {
    board: (f32, f32, f32),
    panel: (f32, f32, f32, f32),
}

struct Win {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _context: softbuffer::Context<Rc<Window>>,
    frame: Option<Pixmap>,
}

pub struct App {
    shared: Arc<Shared>,
    cfg: BoardConfig,
    win: Option<Win>,
    snap: Snapshot,
    view: BoardView,
    fonts: Fonts,
    pieces: Option<PieceSet>,
    mono: Option<(u32, Vec<Pixmap>)>,
    layout: Option<Layout>,
    buttons: Vec<Button>,
    cursor: (f32, f32),
    mods: ModifiersState,
    cursor_icon: CursorIcon,
    hover_key: (Option<Square>, Option<usize>),
    resign_confirm: Option<Instant>,
    dismissed: Option<String>,
    seek_rated: bool,
    moves_scroll: usize,
    last_moves_len: usize,
    last_frame: Instant,
    last_signature: String,
}

impl App {
    pub fn new(shared: Arc<Shared>) -> App {
        let cfg = shared.cfg.board.clone();
        App {
            shared,
            cfg,
            win: None,
            snap: Snapshot::default(),
            view: BoardView::new(),
            fonts: Fonts::new(),
            pieces: None,
            mono: None,
            layout: None,
            buttons: Vec::new(),
            cursor: (-1.0, -1.0),
            mods: ModifiersState::empty(),
            cursor_icon: CursorIcon::Default,
            hover_key: (None, None),
            resign_confirm: None,
            dismissed: None,
            seek_rated: true,
            moves_scroll: 0,
            last_moves_len: 0,
            last_frame: Instant::now(),
            last_signature: String::new(),
        }
    }

    fn game(&self) -> Option<&GameSnapshot> {
        self.snap.game.as_ref().filter(|g| Some(&g.id) != self.dismissed.as_ref())
    }

    fn geom(&self) -> Geom {
        let (x, y, sq) = self.layout.as_ref().map(|l| l.board).unwrap_or((0.0, 0.0, 60.0));
        Geom { x, y, sq, orientation: self.view.orientation }
    }

    fn request_redraw(&self) {
        if let Some(w) = &self.win {
            w.window.request_redraw();
        }
    }

    fn title(&self) -> String {
        match self.game() {
            Some(g) => format!("chesswm · {} vs {}", g.white.display_name(), g.black.display_name()),
            None => "chesswm".into(),
        }
    }

    fn on_state(&mut self) {
        self.snap = self.shared.snapshot();
        let game = self.game().cloned();
        let geom = self.geom();
        if let Some(uci) = self.view.sync(game.as_ref(), &self.cfg, &geom) {
            self.shared.spawn_cmd(Cmd::Move { mv: uci });
        }
        let len = game.as_ref().map(|g| g.san.len()).unwrap_or(0);
        if len != self.last_moves_len {
            self.moves_scroll = 0;
            self.last_moves_len = len;
        }
        if let Some(w) = &self.win {
            w.window.set_title(&self.title());
        }
        self.request_redraw();
    }

    // -- window lifecycle -----------------------------------------------------

    fn show(&mut self, el: &ActiveEventLoop) {
        if let Some(w) = &self.win {
            w.window.focus_window();
            return;
        }
        let monitor = el.primary_monitor().or_else(|| el.available_monitors().next());
        let (mpos, msize, scale) = match &monitor {
            Some(m) => (m.position(), m.size(), m.scale_factor()),
            None => (PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080), 1.0),
        };
        let (mw, mh) = (msize.width as f64, msize.height as f64);
        let mut board = match self.cfg.size {
            Some(s) => s as f64 * scale,
            None => mh * 0.72,
        };
        board = board.min(mh * 0.92).min(mw * 0.62).max(200.0);
        let sq = (board / 8.0).floor();
        board = sq * 8.0;
        let pad = (sq * 0.3).round();
        let panel = (board * 0.45).clamp(230.0 * scale, 460.0 * scale);
        let w = (board + panel + pad * 3.0).round();
        let h = (board + pad * 2.0).round();
        let x = mpos.x + ((mw - w) / 2.0).max(0.0) as i32;
        let y = mpos.y + ((mh - h) / 2.0).max(0.0) as i32;

        let mut attrs = Window::default_attributes()
            .with_title(self.title())
            .with_inner_size(PhysicalSize::new(w as u32, h as u32))
            .with_min_inner_size(PhysicalSize::new(420, 280))
            .with_position(PhysicalPosition::new(x, y))
            .with_resizable(true)
            .with_window_level(if self.cfg.always_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::{WindowAttributesExtX11, WindowType};
            // A dialog window: i3/sway and most WMs float it instead of tiling.
            attrs = WindowAttributesExtX11::with_name(attrs, "chesswm", "chesswm");
            attrs = attrs.with_x11_window_type(vec![WindowType::Dialog]);
            attrs = WindowAttributesExtWayland::with_name(attrs, "chesswm", "chesswm");
        }
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                crate::log!("não foi possível abrir a janela: {e}");
                return;
            }
        };
        let context = match softbuffer::Context::new(window.clone()) {
            Ok(c) => c,
            Err(e) => {
                crate::log!("softbuffer: {e}");
                return;
            }
        };
        let surface = match softbuffer::Surface::new(&context, window.clone()) {
            Ok(s) => s,
            Err(e) => {
                crate::log!("softbuffer: {e}");
                return;
            }
        };
        window.focus_window();
        self.win = Some(Win { window, surface, _context: context, frame: None });
        self.cursor_icon = CursorIcon::Default;
        self.shared.set_board_visible(true);
        self.on_state();
    }

    fn hide(&mut self) {
        self.view.drag = None;
        self.view.drawing = None;
        if self.win.take().is_some() {
            self.shared.set_board_visible(false);
        }
        self.layout = None;
    }

    // -- input ------------------------------------------------------------------

    fn in_board(&self, x: f32, y: f32) -> bool {
        let g = self.geom();
        x >= g.x && y >= g.y && x < g.x + g.size() && y < g.y + g.size()
    }

    fn button_at(&self, x: f32, y: f32) -> Option<usize> {
        self.buttons.iter().position(|b| {
            let (bx, by, bw, bh) = b.rect;
            x >= bx && y >= by && x < bx + bw && y < by + bh
        })
    }

    fn run_action(&mut self, action: Action) {
        match action {
            Action::Cmd(Cmd::Resign) => {
                self.resign_confirm = None;
                self.shared.spawn_cmd(Cmd::Resign);
            }
            Action::Cmd(cmd) => {
                if matches!(cmd, Cmd::Switch { .. }) {
                    self.dismissed = None;
                }
                self.shared.spawn_cmd(cmd);
            }
            Action::Flip => self.view.orientation = !self.view.orientation,
            Action::ResignAsk => self.resign_confirm = Some(Instant::now()),
            Action::Dismiss => {
                self.dismissed = self.snap.game.as_ref().map(|g| g.id.clone());
                self.on_state();
            }
            Action::ToggleRated => self.seek_rated = !self.seek_rated,
            Action::Hide => self.hide(),
        }
    }

    fn update_hover(&mut self) {
        let (x, y) = self.cursor;
        let sq = if self.in_board(x, y) { self.geom().square_at(x, y) } else { None };
        let key = (sq, self.button_at(x, y));
        let dragging = self.view.drag.as_ref().map(|d| d.started).unwrap_or(false) || self.view.drawing.is_some();
        if key != self.hover_key || dragging {
            self.hover_key = key;
            self.request_redraw();
        }
        let icon = if self.view.drag.as_ref().map(|d| d.started).unwrap_or(false) {
            CursorIcon::Grabbing
        } else if key.1.is_some()
            || self.view.promotion.is_some()
            || sq.map(|s| self.view.is_dest(s) || self.movable_at(s)).unwrap_or(false)
        {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };
        if icon != self.cursor_icon {
            self.cursor_icon = icon;
            if let Some(w) = &self.win {
                w.window.set_cursor(icon);
            }
        }
    }

    fn movable_at(&self, sq: Square) -> bool {
        self.view.playable
            && self.view.piece_at(sq).map(|p| Some(p.color) == self.view.my_color).unwrap_or(false)
            && (self.view.is_my_turn() || self.cfg.premoves)
    }

    fn brush(&self) -> Brush {
        let a = self.mods.shift_key() || self.mods.control_key();
        let b = self.mods.alt_key() || self.mods.super_key();
        match (a, b) {
            (false, false) => Brush::Green,
            (true, false) => Brush::Red,
            (false, true) => Brush::Blue,
            (true, true) => Brush::Yellow,
        }
    }

    fn mouse_input(&mut self, state: ElementState, button: MouseButton) {
        let (x, y) = self.cursor;
        let geom = self.geom();
        match (button, state) {
            (MouseButton::Left, ElementState::Pressed) => {
                if self.view.promotion.is_some() || self.in_board(x, y) {
                    if let Some(uci) = self.view.mouse_down(x, y, &self.cfg, &geom) {
                        self.shared.spawn_cmd(Cmd::Move { mv: uci });
                    }
                } else if let Some(i) = self.button_at(x, y) {
                    let action = self.buttons[i].action.clone();
                    self.run_action(action);
                } else {
                    self.view.deselect();
                }
            }
            (MouseButton::Left, ElementState::Released) => {
                if let Some(uci) = self.view.mouse_up(x, y, &self.cfg, &geom) {
                    self.shared.spawn_cmd(Cmd::Move { mv: uci });
                }
            }
            (MouseButton::Right, ElementState::Pressed) => {
                if self.in_board(x, y) {
                    let brush = self.brush();
                    self.view.right_down(x, y, brush, &geom);
                }
            }
            (MouseButton::Right, ElementState::Released) => self.view.right_up(),
            _ => {}
        }
        self.update_hover();
        self.request_redraw();
    }

    // -- painting ---------------------------------------------------------------

    fn compute_layout(w: f32, h: f32) -> Layout {
        let pad = (w.min(h) * 0.03).round().max(6.0);
        let panel_for = |b: f32| (b * 0.45).clamp(200.0, 460.0);
        let mut board = h - 2.0 * pad;
        if board + panel_for(board) + 3.0 * pad > w {
            board = ((w - 3.0 * pad) / 1.45).min(h - 2.0 * pad);
        }
        let sq = (board / 8.0).floor().max(8.0);
        let board = sq * 8.0;
        let panel_w = panel_for(board).min((w - 3.0 * pad - board).max(120.0));
        let total = board + pad + panel_w;
        let x0 = ((w - total) / 2.0).floor().max(pad);
        let y0 = ((h - board) / 2.0).floor().max(0.0);
        Layout { board: (x0, y0, sq), panel: (x0 + board + pad, y0, panel_w, board) }
    }

    fn redraw(&mut self) {
        let Some(win) = self.win.as_mut() else { return };
        let size = win.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else { return };
        if let Err(e) = win.surface.resize(nw, nh) {
            crate::log!("softbuffer resize: {e}");
            return;
        }
        let mut frame = match win.frame.take() {
            Some(f) if f.width() == w && f.height() == h => f,
            _ => match Pixmap::new(w, h) {
                Some(p) => p,
                None => return,
            },
        };
        self.paint(&mut frame);
        if let Some(win) = self.win.as_mut() {
            match win.surface.buffer_mut() {
                Ok(mut buf) => {
                    draw::blit(&frame, &mut buf);
                    if let Err(e) = buf.present() {
                        crate::log!("softbuffer present: {e}");
                    }
                }
                Err(e) => crate::log!("softbuffer: {e}"),
            }
            win.frame = Some(frame);
        }
        self.last_frame = Instant::now();
    }

    /// Text that changes over time (clocks, countdowns); a change triggers a redraw.
    fn signature(&self) -> String {
        let now = now_ms();
        let mut s = String::new();
        if let Some(g) = self.game() {
            for side in [Side::White, Side::Black] {
                if let Some(t) = g.time_left(side, now) {
                    s.push_str(&format_clock(t, true));
                }
            }
            if let Some(d) = g.opponent_gone_deadline {
                s.push_str(&(d.saturating_sub(now) / 1000).to_string());
            }
        }
        s.push(if self.resign_active() { 'R' } else { '-' });
        s.push(if self.snap.message.is_some() { 'M' } else { '-' });
        s
    }

    fn resign_active(&self) -> bool {
        self.resign_confirm.map(|t| t.elapsed() < Duration::from_secs(3)).unwrap_or(false)
    }

    fn paint(&mut self, pm: &mut Pixmap) {
        let (w, h) = (pm.width() as f32, pm.height() as f32);
        let layout = Self::compute_layout(w, h);
        let sq = layout.board.2;
        if self.pieces.as_ref().map(|p| p.size != sq as u32).unwrap_or(true) {
            self.pieces = Some(PieceSet::new(sq as u32));
        }
        let small = (sq * 0.28).round().max(6.0) as u32;
        if self.mono.as_ref().map(|(s, _)| *s != small).unwrap_or(true) {
            self.mono = Some((small, mono_pieces(small)));
        }
        self.layout = Some(layout);
        self.buttons.clear();
        self.last_signature = self.signature();

        pm.fill(BG.sk());
        let now = Instant::now();
        self.view.tick(now);
        self.paint_board(pm, now);
        let panel = self.layout.as_ref().map(|l| l.panel).unwrap_or_default();
        match self.game().cloned() {
            Some(g) => self.paint_game_panel(pm, panel, &g),
            None => self.paint_idle_panel(pm, panel),
        }
    }

    fn paint_board(&self, pm: &mut Pixmap, now: Instant) {
        let geom = self.geom();
        let s = geom.sq;
        let v = &self.view;
        let pieces = self.pieces.as_ref().expect("pieces");
        let (cx, cy) = self.cursor;

        // Squares.
        for row in 0..8 {
            for col in 0..8 {
                let c = if (row + col) % 2 == 0 { LIGHT_SQ } else { DARK_SQ };
                draw::rect(pm, geom.x + col as f32 * s, geom.y + row as f32 * s, s, s, c);
            }
        }
        let sq_rect = |sq: Square| geom.origin(sq);

        if self.cfg.highlight_last_move {
            if let Some((from, to)) = v.last_move {
                for sq in from.into_iter().chain(std::iter::once(to)) {
                    let (x, y) = sq_rect(sq);
                    draw::rect(pm, x, y, s, s, rgba(155, 199, 0, 0.41));
                }
            }
        }
        if let Some(sel) = v.selected {
            let (x, y) = sq_rect(sel);
            draw::rect(pm, x, y, s, s, rgba(20, 85, 30, 0.5));
        }
        if let Some((a, b)) = v.premove {
            for sq in [a, b] {
                let (x, y) = sq_rect(sq);
                draw::rect(pm, x, y, s, s, rgba(20, 30, 85, 0.5));
            }
        }
        if self.cfg.highlight_check {
            if let Some(k) = v.check {
                let (x, y) = sq_rect(k);
                draw::radial_square(
                    pm,
                    x,
                    y,
                    s,
                    &[
                        (0.0, rgba(255, 0, 0, 1.0)),
                        (0.25, rgba(231, 0, 0, 1.0)),
                        (0.89, rgba(169, 0, 0, 0.0)),
                        (1.0, rgba(158, 0, 0, 0.0)),
                    ],
                );
            }
        }

        // Move destinations (legal and premove).
        let hover_sq = if self.in_board(cx, cy) { geom.square_at(cx, cy) } else { None };
        if self.cfg.show_legal_moves {
            let mut done: Vec<Square> = Vec::new();
            for (d, _) in &v.dests {
                if done.contains(d) {
                    continue;
                }
                done.push(*d);
                let (x, y) = sq_rect(*d);
                if hover_sq == Some(*d) {
                    draw::rect(pm, x, y, s, s, rgba(20, 85, 30, 0.3));
                } else if v.piece_at(*d).is_some() {
                    draw::radial_square(pm, x, y, s, &[(0.0, rgba(0, 0, 0, 0.0)), (0.79, rgba(0, 0, 0, 0.0)), (0.8, rgba(20, 85, 0, 0.3))]);
                } else {
                    draw::radial_square(pm, x, y, s, &[(0.0, rgba(20, 85, 30, 0.5)), (0.19, rgba(20, 85, 30, 0.5)), (0.2, rgba(0, 0, 0, 0.0))]);
                }
            }
            for d in &v.premove_dests {
                let (x, y) = sq_rect(*d);
                if hover_sq == Some(*d) {
                    draw::rect(pm, x, y, s, s, rgba(20, 30, 85, 0.2));
                } else if v.piece_at(*d).is_some() {
                    draw::radial_square(pm, x, y, s, &[(0.0, rgba(0, 0, 0, 0.0)), (0.79, rgba(0, 0, 0, 0.0)), (0.8, rgba(20, 30, 85, 0.2))]);
                } else {
                    draw::radial_square(pm, x, y, s, &[(0.0, rgba(20, 30, 85, 0.5)), (0.19, rgba(20, 30, 85, 0.5)), (0.2, rgba(0, 0, 0, 0.0))]);
                }
            }
        }

        // Coordinates: ranks on the right edge (top), files on the bottom edge (left).
        if self.cfg.coordinates {
            let px = (s * 0.155).max(8.0);
            for row in 0..8 {
                let sq = geom.square_from_visual(7, row).expect("square");
                let c = if (row + 7) % 2 == 0 { COORD_ON_LIGHT } else { COORD_ON_DARK };
                let label = sq.rank().char().to_string();
                let tw = self.fonts.width(&label, px, Weight::Bold);
                let x = geom.x + 8.0 * s - tw - s * 0.04;
                let y = geom.y + row as f32 * s + px * 0.95 + s * 0.02;
                self.fonts.draw(pm, &label, x.round(), y.round(), px, c, Weight::Bold);
            }
            for col in 0..8 {
                let sq = geom.square_from_visual(col, 7).expect("square");
                let c = if (col + 7) % 2 == 0 { COORD_ON_LIGHT } else { COORD_ON_DARK };
                let label = sq.file().char().to_string();
                let x = geom.x + col as f32 * s + s * 0.05;
                let y = geom.y + 8.0 * s - s * 0.06;
                self.fonts.draw(pm, &label, x.round(), y.round(), px, c, Weight::Bold);
            }
        }

        // Pieces: fading (captured) below, then static, then animated ones on top.
        if let Some(anim) = &v.anim {
            for (sq, p) in &anim.fading {
                let (x, y) = sq_rect(*sq);
                draw::image(pm, pieces.get(*p), x, y, 0.5);
            }
        }
        let drag_from = v.drag.as_ref().filter(|d| d.started).map(|d| d.from);
        let mut animated = Vec::new();
        for i in 0..64 {
            let sq = Square::new(i);
            let Some(p) = v.pieces[i as usize] else { continue };
            if Some(sq) == drag_from {
                let (x, y) = sq_rect(sq);
                draw::image(pm, pieces.get(p), x, y, 0.3);
                continue;
            }
            match v.anim.as_ref().and_then(|a| a.offset(sq, now, s)) {
                Some(off) => animated.push((sq, p, off)),
                None => {
                    let (x, y) = sq_rect(sq);
                    draw::image(pm, pieces.get(p), x, y, 1.0);
                }
            }
        }
        for (sq, p, (dx, dy)) in animated {
            let (x, y) = sq_rect(sq);
            draw::image(pm, pieces.get(p), x + dx, y + dy, 1.0);
        }

        // User shapes (arrows and circles), 60% opacity like chessground.
        let brush_color = |b: Brush| match b {
            Brush::Green => Rgba::hex(0x15781b),
            Brush::Red => Rgba::hex(0x882020),
            Brush::Blue => Rgba::hex(0x003088),
            Brush::Yellow => Rgba::hex(0xe68f00),
        };
        for shape in v.shapes.iter().chain(v.drawing.iter()) {
            let c = brush_color(shape.brush).alpha(0.6);
            let (ox, oy) = geom.center(shape.orig);
            match shape.dest {
                Some(dest) => {
                    let (dx, dy) = geom.center(dest);
                    draw::arrow(pm, (ox, oy), (dx, dy), s * 10.0 / 64.0, c);
                }
                None => {
                    let width = s * 4.0 / 64.0;
                    draw::ring(pm, ox, oy, s / 2.0 - width / 2.0, width, c);
                }
            }
        }

        // Dragged piece follows the cursor.
        if let Some(d) = v.drag.as_ref().filter(|d| d.started) {
            draw::image(pm, pieces.get(d.piece), d.pos.0 - s / 2.0, d.pos.1 - s / 2.0, 1.0);
        }

        if let Some(promo) = &v.promotion {
            self.paint_promotion(pm, &geom, promo, pieces);
        }
    }

    fn paint_promotion(&self, pm: &mut Pixmap, geom: &Geom, promo: &Promotion, pieces: &PieceSet) {
        let s = geom.sq;
        draw::rect(pm, geom.x, geom.y, geom.size(), geom.size(), rgba(250, 250, 250, 0.7));
        let (hc, hr) = geom.cell_at(self.cursor.0, self.cursor.1);
        for (col, row, role) in promo.cells(geom) {
            let (x, y) = (geom.x + col as f32 * s, geom.y + row as f32 * s);
            let hovered = col == hc && row == hr;
            let piece = pieces.get(Piece { color: promo.color, role });
            if hovered {
                draw::radial_square(pm, x, y, s, &[(0.0, Rgba::hex(0xb0b0b0)), (1.0, Rgba::hex(0xd64f00))]);
                draw::image(pm, piece, x, y, 1.0);
            } else {
                draw::circle(pm, x + s / 2.0, y + s / 2.0, s / 2.0, Rgba::hex(0x909090));
                draw::circle(pm, x + s / 2.0, y + s / 2.0, s / 2.0 - s * 0.06, Rgba::hex(0xb0b0b0));
                draw::image_scaled(pm, piece, x, y, s, 0.8);
            }
        }
    }

    // -- side panel -------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn button(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), label: &str, action: Action, style: Style, px: f32) {
        let (x, y, w, h) = rect;
        let (cx, cy) = self.cursor;
        let hovered = style != Style::Disabled && cx >= x && cy >= y && cx < x + w && cy < y + h;
        let (bg, fg) = match (style, hovered) {
            (Style::Disabled, _) => (BOX, FONT_DIM),
            (Style::Normal, false) => (BUTTON, FONT),
            (Style::Normal, true) => (BUTTON_HOVER, FONT_CLEAR),
            (Style::Good, false) => (Rgba::hex(0x4a6e1d), FONT_CLEAR),
            (Style::Good, true) => (GOOD, Rgba::hex(0xffffff)),
            (Style::Bad, false) => (Rgba::hex(0x8f2a2a), FONT_CLEAR),
            (Style::Bad, true) => (BAD, Rgba::hex(0xffffff)),
            (Style::Primary, false) => (Rgba::hex(0x2c6fb0), FONT_CLEAR),
            (Style::Primary, true) => (PRIMARY, Rgba::hex(0xffffff)),
        };
        draw::round_rect(pm, x, y, w, h, (h * 0.12).max(2.0), bg);
        self.fonts.draw_in(pm, label, (x + 4.0, y, w - 8.0, h), px, fg, Weight::Bold, Align::Center);
        if style != Style::Disabled {
            self.buttons.push(Button { rect, action });
        }
    }

    fn paint_clock(&self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot, side: Side) {
        let (x, y, w, h) = rect;
        let now = now_ms();
        let time = g.time_left(side, now);
        let running = g.clock_running && !g.is_over() && g.turn == side;
        let emerg_ms = g.clock_initial.map(|i| (i / 8).clamp(10_000, 60_000)).unwrap_or(0);
        let emerg = time.map(|t| t < emerg_ms).unwrap_or(false);
        let bg = match (running, emerg) {
            (true, true) => CLOCK_EMERG,
            (false, true) => CLOCK_EMERG_IDLE,
            (true, false) => CLOCK_RUNNING,
            (false, false) => BOX,
        };
        draw::round_rect(pm, x, y, w, h, h * 0.08, bg);
        let text = match time {
            Some(t) => format_clock(t, true),
            None => "∞".into(),
        };
        let px = (h * 0.62).min(w * 0.3);
        let color = if running { Rgba::hex(0xffffff) } else { FONT };
        self.fonts.draw_in(pm, &text, (x + h * 0.25, y, w - h * 0.5, h), px, color, Weight::Regular, Align::Right);
    }

    fn paint_user(&self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot, side: Side) {
        let (x, y, w, h) = rect;
        let sq = self.geom().sq;
        let p = g.player(side);
        let px = (sq * 0.22).min(h * 0.55);
        let mut cx = x + sq * 0.12;
        let baseline = (y + h / 2.0 + px * 0.357).round();
        // Presence dot: green unless the opponent left.
        let gone = side != g.my_color && g.opponent_gone_deadline.is_some();
        if p.ai_level.is_none() {
            let r = px * 0.22;
            let c = if gone { FONT_DIM } else { GOOD };
            draw::circle(pm, cx + r, y + h / 2.0, r, c);
            cx += r * 2.0 + px * 0.4;
        }
        if let Some(t) = p.title.as_deref().filter(|t| !t.is_empty()) {
            let tc = if t == "BOT" { Rgba::hex(0xcd76e0) } else { TITLE };
            self.fonts.draw(pm, t, cx, baseline, px, tc, Weight::Bold);
            cx += self.fonts.width(t, px, Weight::Bold) + px * 0.3;
        }
        let name = if p.ai_level.is_some() { p.display_name() } else { p.name.clone() };
        let name = self.fonts.fit(&name, px, Weight::Bold, (x + w - cx - sq * 0.8).max(20.0));
        let name_color = if side == g.my_color { FONT_CLEAR } else { FONT };
        self.fonts.draw(pm, &name, cx, baseline, px, name_color, Weight::Bold);
        cx += self.fonts.width(&name, px, Weight::Bold) + px * 0.4;
        let rating = p.rating_text();
        if !rating.is_empty() {
            self.fonts.draw(pm, &rating, cx, baseline, px * 0.9, FONT_DIM, Weight::Regular);
            cx += self.fonts.width(&rating, px * 0.9, Weight::Regular) + px * 0.5;
        }
        // Material difference (pieces this side is ahead by).
        let (diff, score) = chess::material_diff(&self.view.pos);
        let idx = if side == Side::White { 0 } else { 1 };
        if let Some((size, mono)) = &self.mono {
            let size = *size as f32;
            let iy = y + (h - size) / 2.0;
            let mut last: Option<Role> = None;
            for role in &diff[idx] {
                if cx + size > x + w {
                    break;
                }
                if last.is_some() && last != Some(*role) {
                    cx += size * 0.35;
                }
                draw::image(pm, &mono[*role as usize - 1], cx, iy, 1.0);
                cx += size * 0.55;
                last = Some(*role);
            }
            let side_score = if idx == 0 { score } else { -score };
            if side_score > 0 {
                cx += size * 0.5;
                self.fonts.draw(pm, &format!("+{side_score}"), cx, baseline, px * 0.85, FONT_DIM, Weight::Regular);
            }
        }
    }

    fn paint_game_panel(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot) {
        let (x, y, w, h) = rect;
        let u = self.geom().sq;
        let clock_h = (u * 0.85).round();
        let user_h = (u * 0.5).round();
        let ctrl_h = (u * 0.62).round();
        let clock_w = w.min(u * 3.4);
        let top = Side::from_color(!self.view.orientation);
        let bottom = top.opposite();

        self.paint_clock(pm, (x, y, clock_w, clock_h), g, top);
        self.paint_user(pm, (x, y + clock_h, w, user_h), g, top);
        let box_y = y + clock_h + user_h;
        let box_h = (h - 2.0 * (clock_h + user_h) - ctrl_h).max(u);
        draw::rect(pm, x, box_y, w, box_h + ctrl_h, BOX);

        // Prompts/result at the bottom of the moves box.
        let prompt_h = self.paint_prompts(pm, (x, box_y, w, box_h), g);
        self.paint_moves(pm, (x, box_y, w, box_h - prompt_h), g);

        // Controls.
        let cy = box_y + box_h;
        draw::rect(pm, x, cy, w, 1.0, LINE);
        self.paint_controls(pm, (x, cy + 1.0, w, ctrl_h - 1.0), g);

        self.paint_user(pm, (x, y + h - clock_h - user_h, w, user_h), g, bottom);
        self.paint_clock(pm, (x, y + h - clock_h, clock_w, clock_h), g, bottom);
    }

    fn paint_moves(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot) {
        let (x, y, w, h) = rect;
        if h <= 4.0 {
            return;
        }
        let u = self.geom().sq;
        let row_h = (u * 0.42).round().max(14.0);
        let px = (u * 0.2).max(10.0);
        let num_w = (u * 0.62).round();
        let col_w = ((w - num_w) / 2.0).floor();
        let replay_pos = chess::initial_position(&g.variant, &g.initial_fen);
        let initial_turn = replay_pos.turn();
        let initial_full = replay_pos.fullmoves().get();
        let mut rows: Vec<(u32, [Option<usize>; 2])> = Vec::new();
        for i in 0..g.san.len() {
            let (n, white) = chess::move_number(initial_turn, initial_full, i);
            let slot = if white { 0 } else { 1 };
            match rows.last_mut() {
                Some((rn, cells)) if *rn == n && cells[slot].is_none() && (slot == 1) => cells[slot] = Some(i),
                _ => {
                    let mut cells = [None, None];
                    cells[slot] = Some(i);
                    rows.push((n, cells));
                }
            }
        }
        let visible = (h / row_h).floor().max(1.0) as usize;
        let max_scroll = rows.len().saturating_sub(visible);
        self.moves_scroll = self.moves_scroll.min(max_scroll);
        let start = rows.len().saturating_sub(visible + self.moves_scroll);
        let last = g.san.len().checked_sub(1);
        if rows.is_empty() {
            let msg = if g.is_over() { "" } else if g.is_my_turn() { "Sua vez de jogar" } else { "Aguardando o oponente" };
            self.fonts.draw_in(pm, msg, (x, y, w, row_h * 1.5), px, FONT_DIM, Weight::Regular, Align::Center);
        }
        for (k, (n, cells)) in rows.iter().enumerate().skip(start).take(visible) {
            let ry = y + (k - start) as f32 * row_h;
            draw::rect(pm, x, ry, num_w, row_h, ZEBRA);
            self.fonts.draw_in(pm, &n.to_string(), (x, ry, num_w, row_h), px * 0.9, FONT_DIM, Weight::Regular, Align::Center);
            for (slot, cell) in cells.iter().enumerate() {
                let cx = x + num_w + slot as f32 * col_w;
                match cell {
                    Some(i) => {
                        let active = Some(*i) == last;
                        if active {
                            draw::rect(pm, cx, ry, col_w, row_h, ACTIVE_MOVE);
                        }
                        let (color, weight) = if active { (FONT_CLEAR, Weight::Bold) } else { (FONT, Weight::Regular) };
                        self.fonts.draw_in(pm, &g.san[*i], (cx + u * 0.15, ry, col_w - u * 0.15, row_h), px, color, weight, Align::Left);
                    }
                    None if slot == 0 => {
                        self.fonts.draw_in(pm, "…", (cx + u * 0.15, ry, col_w, row_h), px, FONT_DIM, Weight::Regular, Align::Left);
                    }
                    None => {}
                }
            }
        }
    }

    /// Draws the result / offers / messages at the bottom of the moves box and
    /// returns the height used.
    fn paint_prompts(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot) -> f32 {
        let (x, y, w, h) = rect;
        let u = self.geom().sq;
        let px = (u * 0.19).max(10.0);
        let line_h = (u * 0.4).round();
        let btn_h = (u * 0.42).round();
        let gap = (u * 0.1).round();
        let mut items: Vec<Prompt> = Vec::new();
        let now = now_ms();
        if g.is_over() {
            items.push(Prompt::Result);
        } else {
            let opp_draw = if g.my_color == Side::White { g.bdraw } else { g.wdraw };
            let opp_takeback = if g.my_color == Side::White { g.btakeback } else { g.wtakeback };
            if opp_draw {
                items.push(Prompt::Offer("O oponente propõe empate", Cmd::Draw { accept: true }, Cmd::Draw { accept: false }));
            }
            if opp_takeback {
                items.push(Prompt::Offer(
                    "O oponente pede para voltar o lance",
                    Cmd::Takeback { accept: true },
                    Cmd::Takeback { accept: false },
                ));
            }
            if let Some(deadline) = g.opponent_gone_deadline {
                items.push(Prompt::Gone(deadline));
            }
        }
        let message = self.snap.message.clone();
        if let Some(m) = &message {
            items.push(Prompt::Message(m.clone()));
        }
        // Measure.
        let height: f32 = items
            .iter()
            .map(|p| match p {
                Prompt::Result => line_h * 2.6,
                Prompt::Offer(..) => line_h + btn_h + gap,
                Prompt::Gone(d) => {
                    if *d > now {
                        line_h * 2.0
                    } else {
                        line_h + btn_h + gap
                    }
                }
                Prompt::Message(_) => line_h,
            } + gap)
            .sum();
        let height = height.min(h);
        if items.is_empty() {
            return 0.0;
        }
        let mut cy = y + h - height;
        draw::rect(pm, x, cy, w, 1.0, LINE);
        cy += gap;
        let inner = (x + u * 0.15, w - u * 0.3);
        for item in items {
            match item {
                Prompt::Result => {
                    self.fonts.draw_in(pm, g.result(), (x, cy, w, line_h * 1.2), px * 1.5, FONT_CLEAR, Weight::Bold, Align::Center);
                    cy += line_h * 1.2;
                    let reason = g.end_reason();
                    let winner = match g.winner {
                        Some(Side::White) => " • Brancas vencem",
                        Some(Side::Black) => " • Pretas vencem",
                        None => "",
                    };
                    self.fonts.draw_in(pm, &format!("{reason}{winner}"), (x, cy, w, line_h), px, FONT, Weight::Regular, Align::Center);
                    cy += line_h * 1.4;
                }
                Prompt::Offer(text, yes, no) => {
                    self.fonts.draw_in(pm, text, (inner.0, cy, inner.1, line_h), px, FONT_CLEAR, Weight::Regular, Align::Center);
                    cy += line_h;
                    let bw = (inner.1 - gap) / 2.0;
                    self.button(pm, (inner.0, cy, bw, btn_h), "Aceitar", Action::Cmd(yes), Style::Good, px);
                    self.button(pm, (inner.0 + bw + gap, cy, bw, btn_h), "Recusar", Action::Cmd(no), Style::Bad, px);
                    cy += btn_h + gap;
                }
                Prompt::Gone(deadline) => {
                    self.fonts.draw_in(pm, "O oponente saiu da partida", (inner.0, cy, inner.1, line_h), px, FONT_CLEAR, Weight::Regular, Align::Center);
                    cy += line_h;
                    if deadline > now {
                        let secs = (deadline - now).div_ceil(1000);
                        let text = format!("Você poderá reivindicar a vitória em {secs}s");
                        self.fonts.draw_in(pm, &text, (inner.0, cy, inner.1, line_h), px * 0.9, FONT_DIM, Weight::Regular, Align::Center);
                        cy += line_h;
                    } else {
                        self.button(pm, (inner.0, cy, inner.1, btn_h), "Reivindicar vitória", Action::Cmd(Cmd::ClaimVictory), Style::Good, px);
                        cy += btn_h + gap;
                    }
                }
                Prompt::Message(m) => {
                    self.fonts.draw_in(pm, &m, (inner.0, cy, inner.1, line_h), px * 0.9, Rgba::hex(0xe6b450), Weight::Regular, Align::Center);
                    cy += line_h;
                }
            }
            cy += gap;
        }
        height
    }

    fn paint_controls(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32), g: &GameSnapshot) {
        let (x, y, w, h) = rect;
        let u = self.geom().sq;
        let px = (u * 0.17).max(10.0);
        let gap = (u * 0.08).round().max(3.0);
        let bh = (h - 2.0 * gap).max(10.0);
        let by = y + gap;
        let mut buttons: Vec<(&str, Action, Style)> = Vec::new();
        if g.is_over() {
            buttons.push(("Nova partida", Action::Dismiss, Style::Primary));
        } else if g.moves.len() < 2 {
            buttons.push(("Abortar", Action::Cmd(Cmd::Abort), Style::Normal));
        } else {
            let my_takeback = if g.my_color == Side::White { g.wtakeback } else { g.btakeback };
            let my_draw = if g.my_color == Side::White { g.wdraw } else { g.bdraw };
            buttons.push((
                if my_takeback { "Pedido enviado" } else { "Voltar" },
                Action::Cmd(Cmd::Takeback { accept: true }),
                if my_takeback { Style::Disabled } else { Style::Normal },
            ));
            buttons.push((
                if my_draw { "Proposto" } else { "Empate" },
                Action::Cmd(Cmd::Draw { accept: true }),
                if my_draw { Style::Disabled } else { Style::Normal },
            ));
            if self.resign_active() {
                buttons.push(("Confirmar?", Action::Cmd(Cmd::Resign), Style::Bad));
            } else {
                buttons.push(("Desistir", Action::ResignAsk, Style::Normal));
            }
        }
        buttons.push(("Virar", Action::Flip, Style::Normal));
        let n = buttons.len() as f32;
        let bw = ((w - gap * (n + 1.0)) / n).floor();
        for (i, (label, action, style)) in buttons.into_iter().enumerate() {
            let bx = x + gap + i as f32 * (bw + gap);
            self.button(pm, (bx, by, bw, bh), label, action, style, px);
        }
    }

    fn section_title(&self, pm: &mut Pixmap, text: &str, x: f32, y: f32, w: f32, h: f32) {
        let px = (h * 0.5).max(10.0);
        self.fonts.draw_in(pm, text, (x, y, w, h), px, FONT_DIM, Weight::Bold, Align::Left);
    }

    fn paint_idle_panel(&mut self, pm: &mut Pixmap, rect: (f32, f32, f32, f32)) {
        let (x, y, w, h) = rect;
        draw::rect(pm, x, y, w, h, BOX);
        let u = self.geom().sq;
        let pad = (u * 0.2).round();
        let (ix, iw) = (x + pad, w - 2.0 * pad);
        let row_h = (u * 0.45).round();
        let btn_h = (u * 0.48).round();
        let gap = (u * 0.1).round().max(3.0);
        let px = (u * 0.19).max(10.0);
        let mut cy = y + pad;

        self.fonts.draw_in(pm, "chesswm", (ix, cy, iw, row_h * 1.2), px * 1.6, FONT_CLEAR, Weight::Bold, Align::Left);
        cy += row_h * 1.3;
        let (status, color, dot) = match (&self.snap.error, &self.snap.username, self.snap.online) {
            (Some(e), _, _) => (e.clone(), BAD, BAD),
            (None, Some(u), true) => (format!("{u} · conectado ao Lichess"), FONT, GOOD),
            (None, Some(u), false) => (format!("{u} · reconectando…"), FONT_DIM, FONT_DIM),
            (None, None, _) => ("conectando ao Lichess…".to_string(), FONT_DIM, FONT_DIM),
        };
        let r = px * 0.22;
        draw::circle(pm, ix + r, cy + row_h / 2.0, r, dot);
        let tx = ix + r * 2.0 + px * 0.4;
        self.fonts.draw_in(pm, &status, (tx, cy, iw - (tx - ix), row_h), px * 0.9, color, Weight::Regular, Align::Left);
        cy += row_h + gap;

        // Incoming / outgoing challenges.
        let challenges = self.snap.challenges.clone();
        if !challenges.is_empty() {
            self.section_title(pm, "DESAFIOS", ix, cy, iw, row_h);
            cy += row_h;
            for c in challenges.iter().rev().take(3) {
                let rated = if c.rated { "ranqueada" } else { "casual" };
                let rating = c.rating.map(|r| format!(" ({r})")).unwrap_or_default();
                let line = if c.incoming {
                    format!("{}{} · {} · {}", c.user, rating, c.time_control, rated)
                } else {
                    format!("Aguardando {} · {}", c.user, c.time_control)
                };
                self.fonts.draw_in(pm, &line, (ix, cy, iw, row_h), px, FONT, Weight::Regular, Align::Left);
                cy += row_h;
                let bw = (iw - gap) / 2.0;
                if c.incoming {
                    self.button(pm, (ix, cy, bw, btn_h), "Aceitar", Action::Cmd(Cmd::Accept { id: Some(c.id.clone()) }), Style::Good, px);
                    self.button(pm, (ix + bw + gap, cy, bw, btn_h), "Recusar", Action::Cmd(Cmd::Decline { id: Some(c.id.clone()) }), Style::Bad, px);
                    cy += btn_h + gap;
                }
            }
            cy += gap;
        }

        // Lobby seeks.
        self.section_title(pm, "PROCURAR ADVERSÁRIO", ix, cy, iw, row_h);
        cy += row_h;
        if self.snap.seeking {
            self.fonts.draw_in(pm, "Procurando adversário…", (ix, cy, iw, row_h), px, FONT_CLEAR, Weight::Regular, Align::Left);
            cy += row_h;
            self.button(pm, (ix, cy, iw, btn_h), "Cancelar busca", Action::Cmd(Cmd::CancelSeek), Style::Bad, px);
            cy += btn_h + gap * 2.0;
        } else {
            let cols = 3.0;
            let bw = ((iw - gap * (cols - 1.0)) / cols).floor();
            for (i, (time, inc)) in SEEK_PRESETS.iter().enumerate() {
                let (c, r) = ((i % 3) as f32, (i / 3) as f32);
                let rect = (ix + c * (bw + gap), cy + r * (btn_h + gap), bw, btn_h);
                let cmd = Cmd::Seek {
                    time: *time,
                    increment: *inc,
                    rated: self.seek_rated,
                    color: "random".into(),
                    variant: "standard".into(),
                    days: None,
                };
                self.button(pm, rect, &format!("{time}+{inc}"), Action::Cmd(cmd), Style::Normal, px * 1.05);
            }
            cy += 2.0 * (btn_h + gap);
            let label = if self.seek_rated { "Partida ranqueada: sim" } else { "Partida ranqueada: não" };
            self.button(pm, (ix, cy, iw, btn_h * 0.85), label, Action::ToggleRated, Style::Normal, px * 0.9);
            cy += btn_h * 0.85 + gap * 2.0;
        }

        // Stockfish.
        if cy + row_h + btn_h < y + h - row_h {
            self.section_title(pm, "COMPUTADOR (10+0)", ix, cy, iw, row_h);
            cy += row_h;
            let cols = 8.0;
            let small_gap = (gap * 0.6).round();
            let bw = ((iw - small_gap * (cols - 1.0)) / cols).floor();
            for level in 1..=8u8 {
                let rect = (ix + (level - 1) as f32 * (bw + small_gap), cy, bw, btn_h);
                let cmd = Cmd::Ai { level, time: 10.0, increment: 0, color: "random".into(), variant: "standard".into() };
                self.button(pm, rect, &level.to_string(), Action::Cmd(cmd), Style::Normal, px);
            }
            cy += btn_h + gap * 2.0;
        }

        // Other ongoing games (e.g. correspondence).
        let games = self.snap.games.clone();
        if !games.is_empty() && cy + row_h * 2.0 < y + h - row_h {
            self.section_title(pm, "PARTIDAS EM ANDAMENTO", ix, cy, iw, row_h);
            cy += row_h;
            for gs in games.iter() {
                if cy + btn_h > y + h - row_h {
                    break;
                }
                let turn = if gs.my_turn { " · sua vez" } else { "" };
                let label = format!("vs {} ({}){turn}", gs.opponent, gs.speed);
                let style = if gs.my_turn { Style::Primary } else { Style::Normal };
                self.button(pm, (ix, cy, iw, btn_h), &label, Action::Cmd(Cmd::Switch { id: gs.id.clone() }), style, px * 0.95);
                cy += btn_h + gap;
            }
        }

        if let Some(m) = self.snap.message.clone() {
            self.fonts.draw_in(pm, &m, (ix, y + h - row_h * 2.0, iw, row_h), px * 0.9, Rgba::hex(0xe6b450), Weight::Regular, Align::Left);
        }
        let hint = "Esc fecha · F vira · botão direito: setas";
        self.fonts.draw_in(pm, hint, (ix, y + h - row_h, iw, row_h * 0.8), px * 0.8, FONT_DIM, Weight::Regular, Align::Left);
    }
}

enum Prompt {
    Result,
    Offer(&'static str, Cmd, Cmd),
    Gone(u64),
    Message(String),
}

/// Single-color piece silhouettes (like Lichess' material diff icons).
fn mono_pieces(size: u32) -> Vec<Pixmap> {
    let set = PieceSet::new(size);
    let tint = FONT_DIM;
    [Role::Pawn, Role::Knight, Role::Bishop, Role::Rook, Role::Queen, Role::King]
        .iter()
        .map(|role| {
            let mut pm = set.get(Piece { color: Color::Black, role: *role }).clone();
            for px in pm.data_mut().chunks_exact_mut(4) {
                let a = px[3] as u32;
                px[0] = (tint.0 as u32 * a / 255) as u8;
                px[1] = (tint.1 as u32 * a / 255) as u8;
                px[2] = (tint.2 as u32 * a / 255) as u8;
            }
            pm
        })
        .collect()
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, _el: &ActiveEventLoop) {}

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::StateChanged => self.on_state(),
            UserEvent::Show => self.show(el),
            UserEvent::Hide => self.hide(),
            UserEvent::Toggle => {
                if self.win.is_some() {
                    self.hide();
                } else {
                    self.show(el);
                }
            }
            UserEvent::Quit => {
                self.hide();
                el.exit();
            }
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            // Closing the window only hides the board: the game goes on.
            WindowEvent::CloseRequested => self.hide(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.request_redraw(),
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = (position.x as f32, position.y as f32);
                let geom = self.geom();
                self.view.mouse_move(self.cursor.0, self.cursor.1, &geom);
                self.update_hover();
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = (-1.0, -1.0);
                self.update_hover();
            }
            WindowEvent::MouseInput { state, button, .. } => self.mouse_input(state, button),
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 20.0) as f32,
                };
                if dy > 0.0 {
                    self.moves_scroll += dy.ceil() as usize;
                } else if dy < 0.0 {
                    self.moves_scroll = self.moves_scroll.saturating_sub((-dy).ceil() as usize);
                }
                self.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => {
                        if !self.view.cancel() {
                            self.run_action(Action::Hide);
                        }
                    }
                    Key::Character(c) if c.eq_ignore_ascii_case("f") => self.run_action(Action::Flip),
                    _ => {}
                }
                self.request_redraw();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(win) = &self.win else {
            el.set_control_flow(ControlFlow::Wait);
            return;
        };
        let now = Instant::now();
        if self.view.anim.is_some() {
            let next = self.last_frame + Duration::from_millis(14);
            if now >= next {
                win.window.request_redraw();
                el.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(14)));
            } else {
                el.set_control_flow(ControlFlow::WaitUntil(next));
            }
            return;
        }
        if self.signature() != self.last_signature {
            win.window.request_redraw();
        }
        let ticking = self.game().map(|g| !g.is_over()).unwrap_or(false) || self.resign_confirm.is_some();
        if self.resign_confirm.is_some() && !self.resign_active() {
            self.resign_confirm = None;
        }
        if ticking || self.snap.message.is_some() {
            el.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(100)));
        } else {
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}
