// SPDX-License-Identifier: GPL-2.0-or-later
//! The "cburnett" piece set (the Lichess default), rasterized with resvg.

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;
use shakmaty::{Color, Piece, Role};

macro_rules! svg {
    ($name:literal) => {
        include_bytes!(concat!("../../assets/pieces/cburnett/", $name, ".svg")) as &[u8]
    };
}

const SVGS: [(Color, Role, &[u8]); 12] = [
    (Color::White, Role::King, svg!("wK")),
    (Color::White, Role::Queen, svg!("wQ")),
    (Color::White, Role::Rook, svg!("wR")),
    (Color::White, Role::Bishop, svg!("wB")),
    (Color::White, Role::Knight, svg!("wN")),
    (Color::White, Role::Pawn, svg!("wP")),
    (Color::Black, Role::King, svg!("bK")),
    (Color::Black, Role::Queen, svg!("bQ")),
    (Color::Black, Role::Rook, svg!("bR")),
    (Color::Black, Role::Bishop, svg!("bB")),
    (Color::Black, Role::Knight, svg!("bN")),
    (Color::Black, Role::Pawn, svg!("bP")),
];

pub struct PieceSet {
    pub size: u32,
    pixmaps: Vec<Pixmap>,
}

impl PieceSet {
    pub fn new(size: u32) -> PieceSet {
        let size = size.max(1);
        let pixmaps = SVGS.iter().map(|(_, _, data)| rasterize(data, size)).collect();
        PieceSet { size, pixmaps }
    }

    pub fn get(&self, piece: Piece) -> &Pixmap {
        let i = SVGS.iter().position(|(c, r, _)| *c == piece.color && *r == piece.role).unwrap_or(0);
        &self.pixmaps[i]
    }
}

fn rasterize(svg: &[u8], size: u32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).expect("tamanho de peça inválido");
    match usvg::Tree::from_data(svg, &usvg::Options::default()) {
        Ok(tree) => {
            let s = size as f32 / tree.size().width();
            resvg::render(&tree, Transform::from_scale(s, s), &mut pm.as_mut());
        }
        Err(e) => crate::log!("erro ao carregar peça: {e}"),
    }
    pm
}
