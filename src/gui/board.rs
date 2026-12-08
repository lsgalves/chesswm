// SPDX-License-Identifier: GPL-2.0-or-later
//! Board interaction state (selection, drag & drop, premoves, promotion,
//! drawn shapes) and piece animations, modelled after chessground.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use shakmaty::variant::VariantPosition;
use shakmaty::{CastlingMode, Color, File, Move, Piece, Position, Rank, Role, Square};

use crate::chess;
use crate::config::{AutoQueen, BoardConfig};
use crate::state::GameSnapshot;

/// Screen geometry of the board.
#[derive(Debug, Clone, Copy)]
pub struct Geom {
    pub x: f32,
    pub y: f32,
    pub sq: f32,
    pub orientation: Color,
}

impl Geom {
    pub fn size(&self) -> f32 {
        self.sq * 8.0
    }

    /// Visual (column, row) of a square, row 0 at the top.
    pub fn visual(&self, sq: Square) -> (i32, i32) {
        let (f, r) = (sq.file() as i32, sq.rank() as i32);
        match self.orientation {
            Color::White => (f, 7 - r),
            Color::Black => (7 - f, r),
        }
    }

    pub fn square_from_visual(&self, col: i32, row: i32) -> Option<Square> {
        if !(0..8).contains(&col) || !(0..8).contains(&row) {
            return None;
        }
        let (f, r) = match self.orientation {
            Color::White => (col, 7 - row),
            Color::Black => (7 - col, row),
        };
        Some(Square::from_coords(File::new(f as u32), Rank::new(r as u32)))
    }

    pub fn origin(&self, sq: Square) -> (f32, f32) {
        let (c, r) = self.visual(sq);
        (self.x + c as f32 * self.sq, self.y + r as f32 * self.sq)
    }

    pub fn center(&self, sq: Square) -> (f32, f32) {
        let (x, y) = self.origin(sq);
        (x + self.sq / 2.0, y + self.sq / 2.0)
    }

    pub fn cell_at(&self, px: f32, py: f32) -> (i32, i32) {
        (((px - self.x) / self.sq).floor() as i32, ((py - self.y) / self.sq).floor() as i32)
    }

    pub fn square_at(&self, px: f32, py: f32) -> Option<Square> {
        let (c, r) = self.cell_at(px, py);
        self.square_from_visual(c, r)
    }
}

/// chessground's easing (cubic in-out).
pub fn ease(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        (t - 1.0) * (2.0 * t - 2.0) * (2.0 * t - 2.0) + 1.0
    }
}

pub struct Anim {
    pub start: Instant,
    pub duration: Duration,
    /// Destination square → visual offset (in squares) of where the piece came from.
    pub moving: HashMap<Square, (f32, f32)>,
    /// Pieces that disappeared (captured), drawn half transparent during the animation.
    pub fading: Vec<(Square, Piece)>,
}

impl Anim {
    pub fn progress(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32().max(0.001);
        t.clamp(0.0, 1.0)
    }

    pub fn done(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }

    /// Current pixel offset of the piece on `sq`.
    pub fn offset(&self, sq: Square, now: Instant, square_size: f32) -> Option<(f32, f32)> {
        let (dx, dy) = *self.moving.get(&sq)?;
        let k = 1.0 - ease(self.progress(now));
        Some((dx * k * square_size, dy * k * square_size))
    }
}

/// Same algorithm as chessground's `computePlan`.
fn plan(prev: &[Option<Piece>; 64], next: &[Option<Piece>; 64], geom: &Geom, duration: Duration) -> Option<Anim> {
    let mut missing: Vec<(Square, Piece)> = Vec::new();
    let mut news: Vec<(Square, Piece)> = Vec::new();
    for i in 0..64 {
        let sq = Square::new(i as u32);
        match (next[i], prev[i]) {
            (Some(c), Some(p)) if c != p => {
                missing.push((sq, p));
                news.push((sq, c));
            }
            (Some(c), None) => news.push((sq, c)),
            (None, Some(p)) => missing.push((sq, p)),
            _ => {}
        }
    }
    let mut moving = HashMap::new();
    let mut used: Vec<Square> = Vec::new();
    for (nsq, piece) in &news {
        let (nc, nr) = geom.visual(*nsq);
        let closest = missing
            .iter()
            .filter(|(msq, p)| p == piece && !used.contains(msq))
            .min_by_key(|(msq, _)| {
                let (mc, mr) = geom.visual(*msq);
                (mc - nc).pow(2) + (mr - nr).pow(2)
            });
        if let Some((msq, _)) = closest {
            let (mc, mr) = geom.visual(*msq);
            moving.insert(*nsq, ((mc - nc) as f32, (mr - nr) as f32));
            used.push(*msq);
        }
    }
    let fading: Vec<(Square, Piece)> = missing.into_iter().filter(|(sq, _)| !used.contains(sq)).collect();
    if moving.is_empty() && fading.is_empty() {
        return None;
    }
    Some(Anim { start: Instant::now(), duration, moving, fading })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brush {
    Green,
    Red,
    Blue,
    Yellow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub orig: Square,
    pub dest: Option<Square>,
    pub brush: Brush,
}

pub struct Drag {
    pub from: Square,
    pub piece: Piece,
    pub start: (f32, f32),
    pub pos: (f32, f32),
    pub started: bool,
    pub was_selected: bool,
}

pub struct Promotion {
    pub to: Square,
    pub color: Color,
    pub moves: Vec<Move>,
}

pub const PROMOTION_ROLES: [Role; 4] = [Role::Queen, Role::Knight, Role::Rook, Role::Bishop];

impl Promotion {
    /// Visual cells (col, row) of the choices, from the promotion square towards the center.
    pub fn cells(&self, geom: &Geom) -> Vec<(i32, i32, Role)> {
        let (c, r) = geom.visual(self.to);
        let dir = if r <= 3 { 1 } else { -1 };
        PROMOTION_ROLES.iter().enumerate().map(|(i, role)| (c, r + dir * i as i32, *role)).collect()
    }
}

pub struct BoardView {
    pub game_id: Option<String>,
    pub pos: VariantPosition,
    pub pieces: [Option<Piece>; 64],
    mode: CastlingMode,
    pub orientation: Color,
    pub my_color: Option<Color>,
    pub playable: bool,
    confirmed_moves: usize,
    pub last_move: Option<(Option<Square>, Square)>,
    pub check: Option<Square>,
    pub selected: Option<Square>,
    pub dests: Vec<(Square, Move)>,
    pub premove_dests: Vec<Square>,
    pub premove: Option<(Square, Square)>,
    pub drag: Option<Drag>,
    pub promotion: Option<Promotion>,
    pub shapes: Vec<Shape>,
    pub drawing: Option<Shape>,
    pub anim: Option<Anim>,
    /// Move played locally, shown until the daemon reports it as pending/confirmed.
    local_move: Option<(String, usize, Instant)>,
}

impl BoardView {
    pub fn new() -> BoardView {
        let pos = chess::initial_position("standard", "startpos");
        BoardView {
            game_id: None,
            pieces: chess::pieces_of(&pos),
            pos,
            mode: CastlingMode::Standard,
            orientation: Color::White,
            my_color: None,
            playable: false,
            confirmed_moves: 0,
            last_move: None,
            check: None,
            selected: None,
            dests: Vec::new(),
            premove_dests: Vec::new(),
            premove: None,
            drag: None,
            promotion: None,
            shapes: Vec::new(),
            drawing: None,
            anim: None,
            local_move: None,
        }
    }

    pub fn is_my_turn(&self) -> bool {
        self.playable && self.my_color == Some(self.pos.turn())
    }

    pub fn piece_at(&self, sq: Square) -> Option<Piece> {
        self.pieces[sq as usize]
    }

    /// Updates the board from the daemon state. Returns a premove to send, if
    /// one became playable.
    pub fn sync(&mut self, game: Option<&GameSnapshot>, cfg: &BoardConfig, geom: &Geom) -> Option<String> {
        let Some(g) = game else {
            if self.game_id.is_some() {
                let orientation = self.orientation;
                *self = BoardView::new();
                self.orientation = orientation;
            }
            return None;
        };
        let new_game = self.game_id.as_deref() != Some(g.id.as_str());
        if new_game {
            self.game_id = Some(g.id.clone());
            self.orientation = g.my_color.to_color();
            self.clear_interaction();
            self.premove = None;
            self.shapes.clear();
            self.anim = None;
            self.local_move = None;
        }
        let mut all = g.moves.clone();
        if let Some(p) = &g.pending {
            all.push(p.clone());
            self.local_move = None;
        } else if let Some((uci, idx, at)) = &self.local_move {
            if g.moves.len() == *idx && at.elapsed() < Duration::from_millis(1500) && !g.is_over() {
                all.push(uci.clone());
            } else {
                self.local_move = None;
            }
        }
        let replay = chess::replay(&g.variant, &g.initial_fen, &all);
        let pieces = chess::pieces_of(&replay.pos);
        if !new_game && pieces != self.pieces && cfg.animation_ms > 0 {
            let geom = Geom { orientation: self.orientation, ..*geom };
            self.anim = plan(&self.pieces, &pieces, &geom, Duration::from_millis(cfg.animation_ms));
        }
        self.pieces = pieces;
        self.pos = replay.pos;
        self.mode = chess::variant_of(&g.variant).1;
        self.my_color = Some(g.my_color.to_color());
        self.playable = !g.is_over();
        self.confirmed_moves = g.moves.len();
        self.last_move = all.last().and_then(|u| uci_squares(u));
        self.update_check();

        if !self.playable {
            self.clear_interaction();
            self.premove = None;
            return None;
        }
        // Keep the selection if it is still one of our pieces.
        if let Some(sel) = self.selected {
            if self.piece_at(sel).map(|p| Some(p.color) == self.my_color).unwrap_or(false) {
                self.compute_dests(sel, cfg);
            } else {
                self.clear_interaction();
            }
        }
        if self.is_my_turn() {
            if let Some((from, to)) = self.premove.take() {
                let candidates = self.candidates(from, to);
                let m = candidates
                    .iter()
                    .find(|m| m.promotion() == Some(Role::Queen))
                    .or_else(|| candidates.first())
                    .cloned();
                if let Some(m) = m {
                    return Some(self.apply_local(&m, true, cfg, geom));
                }
            }
        }
        None
    }

    fn update_check(&mut self) {
        self.check = if self.pos.is_check() { self.pos.board().king_of(self.pos.turn()) } else { None };
    }

    fn clear_interaction(&mut self) {
        self.selected = None;
        self.dests.clear();
        self.premove_dests.clear();
        self.drag = None;
        self.promotion = None;
    }

    fn can_select(&self, sq: Square, cfg: &BoardConfig) -> bool {
        let Some(me) = self.my_color else { return false };
        self.playable
            && self.piece_at(sq).map(|p| p.color == me).unwrap_or(false)
            && (self.is_my_turn() || cfg.premoves)
    }

    fn compute_dests(&mut self, sq: Square, cfg: &BoardConfig) {
        self.dests.clear();
        self.premove_dests.clear();
        if self.is_my_turn() {
            self.dests = chess::legal_moves_from(&self.pos, sq);
        } else if cfg.premoves {
            if let Some(me) = self.my_color {
                self.premove_dests = chess::premove_dests(&self.pos, sq, me);
            }
        }
    }

    fn select(&mut self, sq: Square, cfg: &BoardConfig) {
        self.selected = Some(sq);
        self.compute_dests(sq, cfg);
    }

    pub fn deselect(&mut self) {
        self.selected = None;
        self.dests.clear();
        self.premove_dests.clear();
    }

    pub fn is_dest(&self, sq: Square) -> bool {
        self.dests.iter().any(|(d, _)| *d == sq)
    }

    fn candidates(&self, from: Square, to: Square) -> Vec<Move> {
        let mut out: Vec<Move> = Vec::new();
        for (d, m) in chess::legal_moves_from(&self.pos, from) {
            if d == to && !out.contains(&m) {
                out.push(m);
            }
        }
        out
    }

    /// Plays from → to if legal. May open the promotion chooser.
    fn play(&mut self, from: Square, to: Square, animate: bool, cfg: &BoardConfig, geom: &Geom) -> Option<String> {
        let candidates = self.candidates(from, to);
        if candidates.is_empty() {
            self.deselect();
            return None;
        }
        if candidates.len() > 1 {
            if cfg.auto_queen == AutoQueen::Always {
                if let Some(q) = candidates.iter().find(|m| m.promotion() == Some(Role::Queen)).cloned() {
                    return Some(self.apply_local(&q, animate, cfg, geom));
                }
            }
            let color = self.pos.turn();
            self.deselect();
            self.promotion = Some(Promotion { to, color, moves: candidates });
            return None;
        }
        let m = candidates[0].clone();
        Some(self.apply_local(&m, animate, cfg, geom))
    }

    fn apply_local(&mut self, m: &Move, animate: bool, cfg: &BoardConfig, geom: &Geom) -> String {
        let uci = chess::to_uci(m, self.mode);
        let prev = self.pieces;
        self.pos.play_unchecked(m);
        self.pieces = chess::pieces_of(&self.pos);
        if animate && cfg.animation_ms > 0 {
            let geom = Geom { orientation: self.orientation, ..*geom };
            self.anim = plan(&prev, &self.pieces, &geom, Duration::from_millis(cfg.animation_ms));
        } else {
            self.anim = None;
        }
        self.last_move = uci_squares(&uci);
        self.update_check();
        self.deselect();
        self.promotion = None;
        self.local_move = Some((uci.clone(), self.confirmed_moves, Instant::now()));
        uci
    }

    // -- mouse ---------------------------------------------------------------

    pub fn mouse_down(&mut self, x: f32, y: f32, cfg: &BoardConfig, geom: &Geom) -> Option<String> {
        self.shapes.clear();
        if let Some(promo) = self.promotion.take() {
            let (c, r) = geom.cell_at(x, y);
            let chosen = promo.cells(geom).into_iter().find(|(pc, pr, _)| *pc == c && *pr == r).map(|(_, _, role)| role);
            if let Some(role) = chosen {
                if let Some(m) = promo.moves.iter().find(|m| m.promotion() == Some(role)).cloned() {
                    return Some(self.apply_local(&m, false, cfg, geom));
                }
            }
            return None;
        }
        let Some(sq) = geom.square_at(x, y) else {
            self.deselect();
            return None;
        };
        if let Some(sel) = self.selected {
            if sel != sq {
                if self.is_dest(sq) {
                    return self.play(sel, sq, true, cfg, geom);
                }
                if self.premove_dests.contains(&sq) {
                    self.premove = Some((sel, sq));
                    self.deselect();
                    return None;
                }
            }
        }
        if self.can_select(sq, cfg) {
            let was_selected = self.selected == Some(sq);
            self.select(sq, cfg);
            let piece = self.piece_at(sq).expect("piece");
            self.drag = Some(Drag { from: sq, piece, start: (x, y), pos: (x, y), started: false, was_selected });
        } else {
            self.deselect();
            self.premove = None;
        }
        None
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, geom: &Geom) {
        if let Some(d) = self.drag.as_mut() {
            d.pos = (x, y);
            let (dx, dy) = (x - d.start.0, y - d.start.1);
            if !d.started && dx * dx + dy * dy > 16.0 {
                d.started = true;
            }
        }
        if let Some(shape) = self.drawing.as_mut() {
            let sq = geom.square_at(x, y);
            shape.dest = sq.filter(|s| *s != shape.orig);
        }
    }

    pub fn mouse_up(&mut self, x: f32, y: f32, cfg: &BoardConfig, geom: &Geom) -> Option<String> {
        let drag = self.drag.take()?;
        let dest = geom.square_at(x, y);
        if drag.started {
            if let Some(to) = dest.filter(|d| *d != drag.from) {
                if self.is_dest(to) {
                    return self.play(drag.from, to, false, cfg, geom);
                }
                if self.premove_dests.contains(&to) {
                    self.premove = Some((drag.from, to));
                }
                self.deselect();
                return None;
            }
        }
        if drag.was_selected && (dest == Some(drag.from) || dest.is_none()) {
            self.deselect();
        }
        None
    }

    pub fn right_down(&mut self, x: f32, y: f32, brush: Brush, geom: &Geom) {
        self.clear_interaction();
        self.premove = None;
        self.drawing = geom.square_at(x, y).map(|orig| Shape { orig, dest: None, brush });
    }

    pub fn right_up(&mut self) {
        let Some(shape) = self.drawing.take() else { return };
        if let Some(i) = self.shapes.iter().position(|s| s.orig == shape.orig && s.dest == shape.dest) {
            let same_brush = self.shapes[i].brush == shape.brush;
            self.shapes.remove(i);
            if same_brush {
                return;
            }
        }
        self.shapes.push(shape);
    }

    pub fn cancel(&mut self) -> bool {
        let had = self.selected.is_some() || self.promotion.is_some() || self.premove.is_some() || self.drag.is_some();
        self.clear_interaction();
        self.premove = None;
        had
    }

    pub fn tick(&mut self, now: Instant) {
        if self.anim.as_ref().map(|a| a.done(now)).unwrap_or(false) {
            self.anim = None;
        }
    }
}

fn uci_squares(uci: &str) -> Option<(Option<Square>, Square)> {
    if uci.len() < 4 {
        return None;
    }
    let to: Square = uci.get(2..4)?.parse().ok()?;
    let from: Option<Square> = uci.get(0..2).and_then(|s| s.parse().ok());
    Some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom() -> Geom {
        Geom { x: 0.0, y: 0.0, sq: 10.0, orientation: Color::White }
    }

    #[test]
    fn geometry_roundtrip() {
        let g = geom();
        assert_eq!(g.square_at(5.0, 75.0), Some(Square::A1));
        assert_eq!(g.square_at(75.0, 5.0), Some(Square::H8));
        let b = Geom { orientation: Color::Black, ..g };
        assert_eq!(b.square_at(5.0, 75.0), Some(Square::H8));
        assert_eq!(b.origin(Square::A1), (70.0, 0.0));
    }

    #[test]
    fn plans_a_simple_move() {
        let before = chess::initial_position("standard", "startpos");
        let after = chess::replay("standard", "startpos", &["e2e4".to_string()]).pos;
        let anim = plan(&chess::pieces_of(&before), &chess::pieces_of(&after), &geom(), Duration::from_millis(200)).unwrap();
        assert_eq!(anim.moving.get(&Square::E4), Some(&(0.0, 2.0)));
        assert!(anim.fading.is_empty());
    }

    #[test]
    fn click_click_move_and_promotion_chooser() {
        let cfg = BoardConfig::default();
        let g = geom();
        let mut v = BoardView::new();
        v.my_color = Some(Color::White);
        v.playable = true;
        // e2 then e4
        let (x, y) = g.center(Square::E2);
        assert!(v.mouse_down(x, y, &cfg, &g).is_none());
        v.mouse_up(x, y, &cfg, &g);
        let (x, y) = g.center(Square::E4);
        assert_eq!(v.mouse_down(x, y, &cfg, &g).as_deref(), Some("e2e4"));
        assert!(v.anim.is_some());

        let mut v = BoardView::new();
        v.pos = chess::initial_position("standard", "8/P7/8/8/8/8/8/k6K w - - 0 1");
        v.pieces = chess::pieces_of(&v.pos);
        v.my_color = Some(Color::White);
        v.playable = true;
        let (x, y) = g.center(Square::A7);
        v.mouse_down(x, y, &cfg, &g);
        v.mouse_up(x, y, &cfg, &g);
        let (x, y) = g.center(Square::A8);
        assert!(v.mouse_down(x, y, &cfg, &g).is_none());
        assert!(v.promotion.is_some());
        // Knight is the second choice, one square below a8.
        let (x, y) = g.center(Square::A7);
        assert_eq!(v.mouse_down(x, y, &cfg, &g).as_deref(), Some("a7a8n"));
    }
}
