// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The terminal's colours: Windows Terminal's default scheme (Campbell) for the 16 named ones,
//! xterm's 6×6×6 cube and grey ramp for the rest of the 256, and what a program set itself.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// Campbell: black, red, green, yellow, blue, magenta, cyan, white, then their bright versions.
const ANSI: [Rgb; 16] = [
    Rgb {
        r: 0x0C,
        g: 0x0C,
        b: 0x0C,
    },
    Rgb {
        r: 0xC5,
        g: 0x0F,
        b: 0x1F,
    },
    Rgb {
        r: 0x13,
        g: 0xA1,
        b: 0x0E,
    },
    Rgb {
        r: 0xC1,
        g: 0x9C,
        b: 0x00,
    },
    Rgb {
        r: 0x00,
        g: 0x37,
        b: 0xDA,
    },
    Rgb {
        r: 0x88,
        g: 0x17,
        b: 0x98,
    },
    Rgb {
        r: 0x3A,
        g: 0x96,
        b: 0xDD,
    },
    Rgb {
        r: 0xCC,
        g: 0xCC,
        b: 0xCC,
    },
    Rgb {
        r: 0x76,
        g: 0x76,
        b: 0x76,
    },
    Rgb {
        r: 0xE7,
        g: 0x48,
        b: 0x56,
    },
    Rgb {
        r: 0x16,
        g: 0xC6,
        b: 0x0C,
    },
    Rgb {
        r: 0xF9,
        g: 0xF1,
        b: 0xA5,
    },
    Rgb {
        r: 0x3B,
        g: 0x78,
        b: 0xFF,
    },
    Rgb {
        r: 0xB4,
        g: 0x00,
        b: 0x9E,
    },
    Rgb {
        r: 0x61,
        g: 0xD6,
        b: 0xD6,
    },
    Rgb {
        r: 0xF2,
        g: 0xF2,
        b: 0xF2,
    },
];

/// The panel's own background and text.
pub(crate) const BACKGROUND: Rgb = Rgb {
    r: 0x0C,
    g: 0x0C,
    b: 0x0C,
};
pub(crate) const FOREGROUND: Rgb = Rgb {
    r: 0xCC,
    g: 0xCC,
    b: 0xCC,
};
/// Selected text's background.
pub(crate) const SELECTION: Rgb = Rgb {
    r: 0x26,
    g: 0x4F,
    b: 0x78,
};

/// Colour `index` of the 256 (0–15 named, 16–231 the cube, 232–255 greys).
pub(crate) fn indexed(index: u8) -> Rgb {
    match index {
        0..=15 => ANSI[index as usize],
        16..=231 => {
            let i = index - 16;
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb {
                r: step(i / 36),
                g: step((i / 6) % 6),
                b: step(i % 6),
            }
        }
        _ => {
            let v = 8 + (index - 232) * 10;
            Rgb { r: v, g: v, b: v }
        }
    }
}

/// A named colour where the program set none.
fn named(color: NamedColor) -> Rgb {
    match color {
        NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => FOREGROUND,
        NamedColor::Background => BACKGROUND,
        NamedColor::DimForeground => Rgb {
            r: 0x99,
            g: 0x99,
            b: 0x99,
        },
        other => {
            let i = other as usize;
            if i < 16 {
                ANSI[i]
            } else if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) {
                let base = ANSI[i - NamedColor::DimBlack as usize];
                dim(base)
            } else {
                FOREGROUND
            }
        }
    }
}

/// Two thirds as bright, for faint text.
pub(crate) const fn dim(c: Rgb) -> Rgb {
    Rgb {
        r: (c.r as u16 * 2 / 3) as u8,
        g: (c.g as u16 * 2 / 3) as u8,
        b: (c.b as u16 * 2 / 3) as u8,
    }
}

/// `color` as drawn: what the program set for it, else the scheme's. `bold` text in one of the
/// eight normal colours is drawn in its bright version, as most terminals do.
pub(crate) fn resolve(color: Color, colors: &Colors, bold: bool) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => {
            let i = if bold && i < 8 { i + 8 } else { i };
            colors[i as usize].unwrap_or_else(|| indexed(i))
        }
        Color::Named(n) => {
            let n = if bold && (n as usize) < 8 {
                n.to_bright()
            } else {
                n
            };
            colors[n].unwrap_or_else(|| named(n))
        }
    }
}

/// `rgb` as drawn.
pub(crate) fn color(rgb: Rgb) -> gpui::Hsla {
    crate::theme::terminal_color(rgb.r, rgb.g, rgb.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_256_colours() {
        assert_eq!(indexed(1), ANSI[1]);
        assert_eq!(indexed(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            indexed(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(indexed(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            indexed(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }

    #[test]
    fn bold_brightens_the_eight_normal_colours() {
        let colors = Colors::default();
        assert_eq!(
            resolve(Color::Named(NamedColor::Red), &colors, true),
            ANSI[9]
        );
        assert_eq!(resolve(Color::Indexed(2), &colors, true), ANSI[10]);
        assert_eq!(
            resolve(Color::Named(NamedColor::Foreground), &colors, false),
            FOREGROUND
        );
    }
}
