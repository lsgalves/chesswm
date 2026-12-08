// SPDX-License-Identifier: GPL-2.0-or-later
//! Chess helpers on top of shakmaty: replaying the Lichess move list,
//! SAN, legal destinations and premove destinations.

use shakmaty::fen::Fen;
use shakmaty::san::SanPlus;
use shakmaty::uci::UciMove;
use shakmaty::variant::{Variant, VariantPosition};
use shakmaty::{CastlingMode, Color, Move, Piece, Position, Role, Square};

pub fn variant_of(key: &str) -> (Variant, CastlingMode) {
    match key {
        "chess960" => (Variant::Chess, CastlingMode::Chess960),
        "atomic" => (Variant::Atomic, CastlingMode::Standard),
        "antichess" => (Variant::Antichess, CastlingMode::Standard),
        "kingOfTheHill" => (Variant::KingOfTheHill, CastlingMode::Standard),
        "threeCheck" => (Variant::ThreeCheck, CastlingMode::Standard),
        "crazyhouse" => (Variant::Crazyhouse, CastlingMode::Standard),
        "racingKings" => (Variant::RacingKings, CastlingMode::Standard),
        "horde" => (Variant::Horde, CastlingMode::Standard),
        _ => (Variant::Chess, CastlingMode::Standard),
    }
}

pub fn initial_position(variant_key: &str, fen: &str) -> VariantPosition {
    let (variant, mode) = variant_of(variant_key);
    if fen.is_empty() || fen == "startpos" {
        return VariantPosition::new(variant);
    }
    let parsed = Fen::from_ascii(fen.as_bytes()).ok().and_then(|f| {
        // Lichess may send FENs whose castling rights only make sense in 960 mode.
        VariantPosition::from_setup(variant, f.0.clone(), mode)
            .or_else(|_| VariantPosition::from_setup(variant, f.0, CastlingMode::Chess960))
            .ok()
    });
    parsed.unwrap_or_else(|| VariantPosition::new(variant))
}

/// Parses a UCI move from Lichess and returns the legal move.
pub fn parse_uci(pos: &VariantPosition, uci: &str) -> Option<Move> {
    UciMove::from_ascii(uci.as_bytes()).ok()?.to_move(pos).ok()
}

pub fn to_uci(m: &Move, mode: CastlingMode) -> String {
    m.to_uci(mode).to_string()
}

pub struct Replay {
    pub pos: VariantPosition,
    pub san: Vec<String>,
    pub initial_turn: Color,
    pub initial_fullmove: u32,
}

pub fn replay(variant_key: &str, initial_fen: &str, moves: &[String]) -> Replay {
    let mut pos = initial_position(variant_key, initial_fen);
    let initial_turn = pos.turn();
    let initial_fullmove = pos.fullmoves().get();
    let mut san = Vec::with_capacity(moves.len());
    for uci in moves {
        let Some(m) = parse_uci(&pos, uci) else { break };
        san.push(SanPlus::from_move_and_play_unchecked(&mut pos, &m).to_string());
    }
    Replay { pos, san, initial_turn, initial_fullmove }
}

impl Replay {
    /// "12. Nf3" / "12… Nf6" for the move at `index` (0-based).
    pub fn move_label(&self, index: usize) -> Option<String> {
        let san = self.san.get(index)?;
        let (number, white) = move_number(self.initial_turn, self.initial_fullmove, index);
        Some(if white { format!("{number}. {san}") } else { format!("{number}… {san}") })
    }
}

/// Full move number of the ply at `index` and whether it is a white move.
pub fn move_number(initial_turn: Color, initial_fullmove: u32, index: usize) -> (u32, bool) {
    let offset = if initial_turn == Color::Black { 1 } else { 0 };
    let ply = index + offset;
    (initial_fullmove + (ply / 2) as u32, ply % 2 == 0)
}

/// Accepts UCI ("e2e4") or SAN ("Nf3", "O-O") and returns the UCI string to send.
pub fn resolve_move(pos: &VariantPosition, mode: CastlingMode, input: &str) -> Option<String> {
    let input = input.trim();
    if let Some(m) = parse_uci(pos, &input.to_ascii_lowercase()) {
        return Some(to_uci(&m, mode));
    }
    let san: shakmaty::san::San = input.parse().ok()?;
    let m = san.to_move(pos).ok()?;
    Some(to_uci(&m, mode))
}

/// Legal moves grouped by origin square. Castling moves are reachable both on
/// the king's target square and on the rook's square (like Lichess).
pub fn legal_moves_from(pos: &VariantPosition, from: Square) -> Vec<(Square, Move)> {
    let mut out = Vec::new();
    for m in pos.legal_moves() {
        if m.from() != Some(from) {
            continue;
        }
        if let Some(side) = m.castling_side() {
            let color = pos.turn();
            out.push((m.to(), m.clone()));
            let king_to = side.king_to(color);
            if king_to != m.to() && king_to != from {
                out.push((king_to, m.clone()));
            }
        } else {
            out.push((m.to(), m.clone()));
        }
    }
    out
}

/// Geometric premove destinations (same rules as chessground).
pub fn premove_dests(pos: &VariantPosition, from: Square, color: Color) -> Vec<Square> {
    let Some(piece) = pos.board().piece_at(from) else { return Vec::new() };
    if piece.color != color {
        return Vec::new();
    }
    let (fx, fy) = (from.file() as i32, from.rank() as i32);
    let mut out = Vec::new();
    let mut push = |x: i32, y: i32| {
        if (0..8).contains(&x) && (0..8).contains(&y) && (x, y) != (fx, fy) {
            out.push(Square::new((y * 8 + x) as u32));
        }
    };
    let dir = if color == Color::White { 1 } else { -1 };
    match piece.role {
        Role::Pawn => {
            push(fx, fy + dir);
            let start = if color == Color::White { 1 } else { 6 };
            if fy == start {
                push(fx, fy + 2 * dir);
            }
            push(fx - 1, fy + dir);
            push(fx + 1, fy + dir);
        }
        Role::Knight => {
            for (dx, dy) in [(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)] {
                push(fx + dx, fy + dy);
            }
        }
        Role::Bishop | Role::Rook | Role::Queen => {
            let diag = matches!(piece.role, Role::Bishop | Role::Queen);
            let straight = matches!(piece.role, Role::Rook | Role::Queen);
            for x in 0..8 {
                for y in 0..8 {
                    let (dx, dy) = ((x - fx).abs(), (y - fy).abs());
                    if (diag && dx == dy) || (straight && (dx == 0 || dy == 0)) {
                        push(x, y);
                    }
                }
            }
        }
        Role::King => {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    push(fx + dx, fy + dy);
                }
            }
            // Castling premoves: king on its back rank with castling rights.
            let back = if color == Color::White { 0 } else { 7 };
            if fy == back {
                let rights = pos.castles().castling_rights() & shakmaty::Bitboard::from_rank(from.rank());
                for rook in rights {
                    let rx = rook.file() as i32;
                    push(rx, back);
                    push(if rx > fx { 6 } else { 2 }, back);
                }
            }
        }
    }
    out
}

/// Board as an array indexed by square.
pub fn pieces_of(pos: &VariantPosition) -> [Option<Piece>; 64] {
    let mut arr = [None; 64];
    for (sq, p) in pos.board().iter() {
        arr[sq as usize] = Some(p);
    }
    arr
}

/// Material difference as Lichess shows it: for each side, the roles it has in
/// excess, plus the point score.
pub fn material_diff(pos: &VariantPosition) -> ([Vec<Role>; 2], i32) {
    let mut counts = [[0i32; 6]; 2];
    for (_, p) in pos.board().iter() {
        let c = if p.color == Color::White { 0 } else { 1 };
        counts[c][p.role as usize - 1] += 1;
    }
    let mut out: [Vec<Role>; 2] = [Vec::new(), Vec::new()];
    for role in [Role::Queen, Role::Rook, Role::Bishop, Role::Knight, Role::Pawn] {
        let i = role as usize - 1;
        let d = counts[0][i] - counts[1][i];
        for _ in 0..d.max(0) {
            out[0].push(role);
        }
        for _ in 0..(-d).max(0) {
            out[1].push(role);
        }
    }
    let value = |r: Role| match r {
        Role::Pawn => 1,
        Role::Knight | Role::Bishop => 3,
        Role::Rook => 5,
        Role::Queen => 9,
        Role::King => 0,
    };
    let score = out[0].iter().map(|r| value(*r)).sum::<i32>() - out[1].iter().map(|r| value(*r)).sum::<i32>();
    (out, score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn replay_and_san() {
        let r = replay("standard", "startpos", &mv(&["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "e1g1"]));
        assert_eq!(r.san.len(), 7);
        assert_eq!(r.san.last().unwrap(), "O-O");
        assert_eq!(r.move_label(6).unwrap(), "4. O-O");
        assert_eq!(r.move_label(5).unwrap(), "3… Nf6");
    }

    #[test]
    fn resolve_san_and_uci() {
        let pos = initial_position("standard", "startpos");
        assert_eq!(resolve_move(&pos, CastlingMode::Standard, "Nf3").unwrap(), "g1f3");
        assert_eq!(resolve_move(&pos, CastlingMode::Standard, "e2e4").unwrap(), "e2e4");
        assert!(resolve_move(&pos, CastlingMode::Standard, "e2e5").is_none());
    }

    #[test]
    fn castling_dests_include_king_target() {
        let r = replay("standard", "startpos", &mv(&["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6"]));
        let dests: Vec<Square> = legal_moves_from(&r.pos, Square::E1).into_iter().map(|(s, _)| s).collect();
        assert!(dests.contains(&Square::G1));
        assert!(dests.contains(&Square::H1));
    }

    #[test]
    fn premove_knight() {
        let pos = initial_position("standard", "startpos");
        let d = premove_dests(&pos, Square::G1, Color::White);
        assert_eq!(d.len(), 3);
    }

    #[test]
    fn material() {
        let r = replay("standard", "startpos", &mv(&["e2e4", "d7d5", "e4d5"]));
        let (diff, score) = material_diff(&r.pos);
        assert_eq!(diff[0], vec![Role::Pawn]);
        assert_eq!(score, 1);
    }
}
