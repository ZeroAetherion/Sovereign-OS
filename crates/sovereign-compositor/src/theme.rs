// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Colours, sizes and the cursor picture. Sizes derive from the font, and
//! the font from the screen height, so nothing assumes a resolution.

use sovereign_gfx::Font;
use sovereign_gfx::color::{Color, argb, lerp, rgb};

/// Wallpaper gradient, top.
pub const WALL_TOP: Color = rgb(0x1c, 0x2b, 0x48);
/// Wallpaper gradient, bottom.
pub const WALL_BOTTOM: Color = rgb(0x0a, 0x10, 0x1c);
/// Bottom bar.
pub const BAR: Color = rgb(0x11, 0x16, 0x22);
/// The bar's top edge.
pub const BAR_EDGE: Color = rgb(0x2b, 0x34, 0x4a);
/// A bar button.
pub const BUTTON: Color = rgb(0x1d, 0x25, 0x37);
/// The focused window's bar button, and hovered menu items.
pub const BUTTON_ACTIVE: Color = rgb(0x2c, 0x39, 0x56);
/// Accent: focus marks and headings.
pub const ACCENT: Color = rgb(0x4f, 0x8c, 0xff);
/// Text on dark surfaces.
pub const TEXT: Color = rgb(0xe6, 0xea, 0xf2);
/// Secondary text on dark surfaces.
pub const TEXT_DIM: Color = rgb(0x93, 0x9e, 0xb4);
/// Title bar of the focused window.
pub const TITLE_FOCUSED: Color = rgb(0x2c, 0x39, 0x56);
/// Title bar of other windows.
pub const TITLE: Color = rgb(0x1b, 0x21, 0x2f);
/// Window border, unfocused.
pub const BORDER: Color = rgb(0x34, 0x3c, 0x4f);
/// Window body.
pub const WINDOW_BG: Color = rgb(0xf4, 0xf5, 0xf8);
/// Text in window bodies.
pub const WINDOW_TEXT: Color = rgb(0x1c, 0x21, 0x2b);
/// Secondary text in window bodies.
pub const WINDOW_DIM: Color = rgb(0x7a, 0x82, 0x93);
/// Launcher menu.
pub const MENU_BG: Color = rgb(0x17, 0x1e, 0x2d);
/// Quick Box glass: a light frost over the blurred backdrop...
pub const GLASS_FROST: Color = argb(0x1c, 0xff, 0xff, 0xff);
/// ...then a dark tint, so text stays readable over any wallpaper.
pub const GLASS_TINT: Color = argb(0xa8, 0x0e, 0x14, 0x22);
/// The glass's outline.
pub const GLASS_EDGE: Color = argb(0x78, 0x8a, 0xb4, 0xff);
/// The Quick Box text field.
pub const GLASS_FIELD: Color = argb(0x90, 0x05, 0x08, 0x10);
/// Quick Box: an added line of a diff.
pub const DIFF_ADD: Color = rgb(0x6f, 0xd6, 0x8a);
/// Quick Box: a removed line of a diff.
pub const DIFF_DEL: Color = rgb(0xff, 0x7a, 0x7a);
/// Quick Box: an action waiting for approval.
pub const WARN: Color = rgb(0xff, 0xc8, 0x57);
/// Quick Box: a failure.
pub const ERROR: Color = rgb(0xff, 0x8a, 0x80);
/// Drop shadow.
pub const SHADOW: Color = argb(0x58, 0, 0, 0);

/// The wallpaper colour of row `y` on a screen `height` rows tall.
pub const fn wallpaper(y: i32, height: i32) -> Color {
    let span = if height > 1 { height - 1 } else { 1 };
    let y = if y < 0 { 0 } else { y };
    lerp(WALL_TOP, WALL_BOTTOM, y as u32, span as u32)
}

/// Sizes for one screen.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// The UI font.
    pub font: &'static Font,
    /// Font cell width.
    pub fw: i32,
    /// Font cell height.
    pub fh: i32,
    /// Basic spacing (one cell width).
    pub pad: i32,
    /// Window title bar height.
    pub title_h: i32,
    /// Bottom bar height.
    pub bar_h: i32,
    /// Window border width.
    pub border: i32,
    /// Drop shadow offset.
    pub shadow: i32,
    /// Corner radius of buttons and menus.
    pub radius: i32,
    /// Cursor pixels per picture cell.
    pub cursor_scale: i32,
}

impl Metrics {
    /// Sizes for a `width` x `height` screen.
    pub fn for_screen(_width: u32, height: u32) -> Self {
        let font = Font::for_screen(height);
        let (fw, fh) = (font.width as i32, font.height as i32);
        Self {
            font,
            fw,
            fh,
            pad: fw,
            title_h: fh + fw,
            bar_h: fh + 2 * fw,
            border: 1,
            shadow: (fw / 2).max(3),
            radius: (fw / 2).max(3),
            cursor_scale: if height >= 2000 { 2 } else { 1 },
        }
    }
}

/// The arrow cursor: `X` outline, `.` fill, hotspot top-left.
pub const CURSOR: [&str; 17] = [
    "X",
    "XX",
    "X.X",
    "X..X",
    "X...X",
    "X....X",
    "X.....X",
    "X......X",
    "X.......X",
    "X........X",
    "X.....XXXXX",
    "X..X..X",
    "X.X X..X",
    "XX  X..X",
    "X    X..X",
    "     X..X",
    "      XX",
];
/// The resize cursors (hotspot in the middle): left-right,
pub const CURSOR_HORIZONTAL: [&str; 7] = [
    "   X       X   ",
    "  XX       XX  ",
    " X.XXXXXXXXX.X ",
    "X.............X",
    " X.XXXXXXXXX.X ",
    "  XX       XX  ",
    "   X       X   ",
];
/// up-down,
pub const CURSOR_VERTICAL: [&str; 15] = [
    "   X   ", "  X.X  ", " X...X ", "XXX.XXX", "  X.X  ", "  X.X  ", "  X.X  ", "  X.X  ", "  X.X  ", "  X.X  ",
    "  X.X  ", "XXX.XXX", " X...X ", "  X.X  ", "   X   ",
];
/// top-left to bottom-right,
pub const CURSOR_FALLING: [&str; 11] = [
    "XXXXX      ",
    "X...X      ",
    "X..X       ",
    "X.X.X      ",
    "XX X.X     ",
    "    X.X    ",
    "     X.X XX",
    "      X.X.X",
    "       X..X",
    "      X...X",
    "      XXXXX",
];
/// bottom-left to top-right.
pub const CURSOR_RISING: [&str; 11] = [
    "      XXXXX",
    "      X...X",
    "       X..X",
    "      X.X.X",
    "     X.X XX",
    "    X.X    ",
    "XX X.X     ",
    "X.X.X      ",
    "X..X       ",
    "X...X      ",
    "XXXXX      ",
];

/// Cursor picture width in cells.
pub const CURSOR_W: i32 = 11;

/// Cursor picture colours.
pub fn cursor_color(c: char) -> Option<Color> {
    match c {
        'X' => Some(rgb(0, 0, 0)),
        '.' => Some(rgb(0xff, 0xff, 0xff)),
        _ => None,
    }
}
