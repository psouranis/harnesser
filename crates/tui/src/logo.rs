//! The harn surfer, holding the wave by a rein. The wave rises out of the
//! context bar below it. `docs/logo.svg` is the same picture in curves.

use crate::theme::{mix, Palette};
use crate::view::{ink, Pen};
use ratatui::style::{Color, Style};

/// One character is one pixel: `b` body, `s` board and rein, `1`-`5` wave.
/// Two rows of pixels share a line of text. The last row fills the upper half
/// of the line where the context bar starts.
const SURFER: [&str; 9] = [
    "...5555....",
    ".55444455..",
    "5544333445.",
    "5443...334.",
    "543..b..33.",
    "543.bbbss..",
    "543..b.....",
    "543.b.b....",
    "5433sssss..",
];

pub const WIDTH: usize = SURFER[0].len();

fn color(pixel: u8, p: &Palette) -> Option<Color> {
    match pixel {
        b'b' => Some(p.text),
        b's' => Some(p.focus),
        b'1'..=b'5' => Some(mix(p.seg[usize::from(pixel - b'1')], p.bg, 0.25)),
        _ => None,
    }
}

pub fn draw(pen: &mut Pen, x: usize, y: usize) {
    let p = pen.p;
    for (line, rows) in SURFER.chunks(2).enumerate() {
        for (column, top) in rows[0].bytes().enumerate() {
            let top = color(top, &p);
            let Some(below) = rows.get(1) else {
                if let Some(top) = top {
                    pen.tint(x + column, y + line, Style::new().bg(top));
                }
                continue;
            };
            let (text, style) = match (top, color(below.as_bytes()[column], &p)) {
                (Some(top), Some(bottom)) => ("▀", ink(top).bg(bottom)),
                (Some(top), None) => ("▀", ink(top)),
                (None, Some(bottom)) => ("▄", ink(bottom)),
                (None, None) => continue,
            };
            pen.put(x + column, y + line, text, style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_is_even() {
        assert!(SURFER.iter().all(|row| row.len() == WIDTH));
    }
}
