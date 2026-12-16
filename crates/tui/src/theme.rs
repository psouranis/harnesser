use harnesser_core::util::atomic_write;
use harnesser_core::{Error, Result};
use ratatui::style::Color;
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub label: &'static str,
    pub bg: Color,
    pub panel: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub border: Color,
    pub danger: Color,
    pub warn: Color,
    pub green: Color,
    pub violet: Color,
    pub blue: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

pub const BRIDLE: Theme = Theme {
    name: "bridle",
    label: "Bridle",
    bg: rgb(0x0f1b1d),
    panel: rgb(0x23403f),
    text: rgb(0xece7db),
    muted: rgb(0x9bb1ad),
    accent: rgb(0xf4a259),
    border: rgb(0x2c4548),
    danger: rgb(0xf48b89),
    warn: rgb(0xf2c879),
    green: rgb(0x8fd0a8),
    violet: rgb(0xc9a2dd),
    blue: rgb(0x6db3dd),
};

pub const STATUS: Theme = Theme {
    name: "status",
    label: "Status",
    bg: rgb(0x05080c),
    panel: rgb(0x0c242c),
    text: rgb(0xe2e8f0),
    muted: rgb(0xa5b4c3),
    accent: rgb(0x22d3ee),
    border: rgb(0x2a3441),
    danger: rgb(0xf87171),
    warn: rgb(0xfbbf24),
    green: rgb(0x4ade80),
    violet: rgb(0xc084fc),
    blue: rgb(0x60a5fa),
};

pub const HARNESSER: Theme = Theme {
    name: "harnesser",
    label: "Harnesser",
    bg: rgb(0x0f172a),
    panel: rgb(0x1b2336),
    text: rgb(0xf8fafc),
    muted: rgb(0x94a3b8),
    accent: rgb(0x38bdf8),
    border: rgb(0x475569),
    danger: rgb(0xef4444),
    warn: rgb(0xfacc15),
    green: rgb(0x4ade80),
    violet: rgb(0xc084fc),
    blue: rgb(0x818cf8),
};

pub const CATPPUCCIN: Theme = Theme {
    name: "catppuccin",
    label: "Catppuccin Mocha",
    bg: rgb(0x1e1e2e),
    panel: rgb(0x313244),
    text: rgb(0xcdd6f4),
    muted: rgb(0xa6adc8),
    accent: rgb(0xb4befe),
    border: rgb(0x585b70),
    danger: rgb(0xf38ba8),
    warn: rgb(0xf9e2af),
    green: rgb(0xa6e3a1),
    violet: rgb(0xcba6f7),
    blue: rgb(0x89b4fa),
};

pub const CATPPUCCIN_FRAPPE: Theme = Theme {
    name: "catppuccin-frappe",
    label: "Catppuccin Frappé",
    bg: rgb(0x303446),
    panel: rgb(0x414559),
    text: rgb(0xc6d0f5),
    muted: rgb(0xa5adce),
    accent: rgb(0x99d1db),
    border: rgb(0x626880),
    danger: rgb(0xe78284),
    warn: rgb(0xe5c890),
    green: rgb(0xa6d189),
    violet: rgb(0xca9ee6),
    blue: rgb(0x8caaee),
};

pub const CATPPUCCIN_MACCHIATO: Theme = Theme {
    name: "catppuccin-macchiato",
    label: "Catppuccin Macchiato",
    bg: rgb(0x24273a),
    panel: rgb(0x363a4f),
    text: rgb(0xcad3f5),
    muted: rgb(0xa5adcb),
    accent: rgb(0x91d7e3),
    border: rgb(0x5b6078),
    danger: rgb(0xed8796),
    warn: rgb(0xeed49f),
    green: rgb(0xa6da95),
    violet: rgb(0xc6a0f6),
    blue: rgb(0x8aadf4),
};

pub const CATPPUCCIN_LATTE: Theme = Theme {
    name: "catppuccin-latte",
    label: "Catppuccin Latte",
    bg: rgb(0xeff1f5),
    panel: rgb(0xe6e9ef),
    text: rgb(0x4c4f69),
    muted: rgb(0x6c6f85),
    accent: rgb(0x1e66f5),
    border: rgb(0xbcc0cc),
    danger: rgb(0xc62828),
    warn: rgb(0x9a6700),
    green: rgb(0x40a02b),
    violet: rgb(0x8839ef),
    blue: rgb(0x1e66f5),
};

pub const DRACULA: Theme = Theme {
    name: "dracula",
    label: "Dracula",
    bg: rgb(0x282a36),
    panel: rgb(0x44475a),
    text: rgb(0xf8f8f2),
    muted: rgb(0x6272a4),
    accent: rgb(0xbd93f9),
    border: rgb(0x6272a4),
    danger: rgb(0xff5555),
    warn: rgb(0xf1fa8c),
    green: rgb(0x50fa7b),
    violet: rgb(0xff79c6),
    blue: rgb(0x8be9fd),
};

pub const NORD: Theme = Theme {
    name: "nord",
    label: "Nord",
    bg: rgb(0x2e3440),
    panel: rgb(0x3b4252),
    text: rgb(0xeceff4),
    muted: rgb(0x81a1c1),
    accent: rgb(0x88c0d0),
    border: rgb(0x4c566a),
    danger: rgb(0xbf616a),
    warn: rgb(0xebcb8b),
    green: rgb(0xa3be8c),
    violet: rgb(0xb48ead),
    blue: rgb(0x81a1c1),
};

pub const GRUVBOX: Theme = Theme {
    name: "gruvbox",
    label: "Gruvbox Dark",
    bg: rgb(0x282828),
    panel: rgb(0x3c3836),
    text: rgb(0xebdbb2),
    muted: rgb(0x928374),
    accent: rgb(0xfabd2f),
    border: rgb(0x504945),
    danger: rgb(0xfb4934),
    warn: rgb(0xfabd2f),
    green: rgb(0xb8bb26),
    violet: rgb(0xd3869b),
    blue: rgb(0x83a598),
};

pub const TOKYONIGHT: Theme = Theme {
    name: "tokyonight",
    label: "Tokyo Night",
    bg: rgb(0x1a1b26),
    panel: rgb(0x24283b),
    text: rgb(0xc0caf5),
    muted: rgb(0x565f89),
    accent: rgb(0x7aa2f7),
    border: rgb(0x414868),
    danger: rgb(0xf7768e),
    warn: rgb(0xe0af68),
    green: rgb(0x9ece6a),
    violet: rgb(0xbb9af7),
    blue: rgb(0x7dcfff),
};

pub const ROSEPINE: Theme = Theme {
    name: "rosepine",
    label: "Rosé Pine",
    bg: rgb(0x191724),
    panel: rgb(0x1f1d2e),
    text: rgb(0xe0def4),
    muted: rgb(0x6e6a86),
    accent: rgb(0x9ccfd8),
    border: rgb(0x403d52),
    danger: rgb(0xeb6f92),
    warn: rgb(0xf6c177),
    green: rgb(0x95b1ac),
    violet: rgb(0xc4a7e7),
    blue: rgb(0x3e8fb0),
};

pub const ONE_DARK: Theme = Theme {
    name: "one-dark",
    label: "One Dark",
    bg: rgb(0x282c34),
    panel: rgb(0x21252b),
    text: rgb(0xabb2bf),
    muted: rgb(0x5c6370),
    accent: rgb(0x61afef),
    border: rgb(0x3e4451),
    danger: rgb(0xe06c75),
    warn: rgb(0xe5c07b),
    green: rgb(0x98c379),
    violet: rgb(0xc678dd),
    blue: rgb(0x56b6c2),
};

pub const SOLARIZED: Theme = Theme {
    name: "solarized",
    label: "Solarized Dark",
    bg: rgb(0x002b36),
    panel: rgb(0x073642),
    text: rgb(0x839496),
    muted: rgb(0x586e75),
    accent: rgb(0x268bd2),
    border: rgb(0x586e75),
    danger: rgb(0xdc322f),
    warn: rgb(0xb58900),
    green: rgb(0x859900),
    violet: rgb(0x6c71c4),
    blue: rgb(0x2aa198),
};

pub const EVERFOREST: Theme = Theme {
    name: "everforest",
    label: "Everforest Dark",
    bg: rgb(0x2d353b),
    panel: rgb(0x343f44),
    text: rgb(0xd3c6aa),
    muted: rgb(0x859289),
    accent: rgb(0xe69875),
    border: rgb(0x475258),
    danger: rgb(0xe67e80),
    warn: rgb(0xdbbc7f),
    green: rgb(0xa7c080),
    violet: rgb(0xd699b6),
    blue: rgb(0x7fbbb3),
};

pub const KANAGAWA: Theme = Theme {
    name: "kanagawa",
    label: "Kanagawa",
    bg: rgb(0x1f1f28),
    panel: rgb(0x2a2a37),
    text: rgb(0xdcd7ba),
    muted: rgb(0x727169),
    accent: rgb(0x7fb4ca),
    border: rgb(0x54546d),
    danger: rgb(0xe82424),
    warn: rgb(0xe6c384),
    green: rgb(0x98bb6c),
    violet: rgb(0x957fb8),
    blue: rgb(0x7e9cd8),
};

pub const ALL: &[Theme] = &[
    BRIDLE,
    STATUS,
    HARNESSER,
    CATPPUCCIN,
    CATPPUCCIN_FRAPPE,
    CATPPUCCIN_MACCHIATO,
    CATPPUCCIN_LATTE,
    DRACULA,
    NORD,
    GRUVBOX,
    TOKYONIGHT,
    ROSEPINE,
    ONE_DARK,
    SOLARIZED,
    EVERFOREST,
    KANAGAWA,
];

/// The colors the UI draws with. Built from a theme's base colors, with text
/// roles pushed away from the background until they reach WCAG AA contrast on
/// every surface they are used on.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color,
    /// Detail panel and popups.
    pub surf: Color,
    /// Selected row.
    pub sel: Color,
    pub text: Color,
    pub muted: Color,
    /// Hairlines and empty bar space. Never text.
    pub faint: Color,
    pub focus: Color,
    pub danger: Color,
    pub warn: Color,
    pub allow: Color,
    /// Prompt parts: harness, instructions, MCP, skills, tools and other.
    pub seg: [Color; 5],
}

const READABLE: f64 = 4.5;

impl Palette {
    pub fn new(t: &Theme) -> Self {
        let dark = luminance(t.bg) < 0.5;
        let away = if dark { rgb(0xffffff) } else { rgb(0x000000) };
        let mut sel = t.panel;
        for _ in 0..20 {
            if contrast(sel, t.bg) >= if dark { 1.35 } else { 1.2 } {
                break;
            }
            sel = mix(sel, t.text, 0.06);
        }
        let read = |color: Color| {
            let mut color = color;
            for _ in 0..40 {
                if contrast(color, sel) >= READABLE && contrast(color, t.bg) >= READABLE {
                    break;
                }
                color = mix(color, away, 0.08);
            }
            color
        };
        let muted = read(t.muted);
        // Empty bar space must not pass for a segment.
        let mut faint = mix(t.bg, t.border, 0.55);
        while contrast(faint, t.bg) > 1.35 {
            faint = mix(faint, t.bg, 0.1);
        }
        Self {
            bg: t.bg,
            surf: mix(t.bg, sel, 0.35),
            sel,
            text: read(t.text),
            muted,
            faint,
            focus: read(t.accent),
            danger: read(t.danger),
            warn: read(t.warn),
            allow: read(t.green),
            seg: [muted, t.warn, t.violet, t.green, t.blue],
        }
    }
}

fn channels(color: Color) -> [f64; 3] {
    match color {
        Color::Rgb(r, g, b) => [f64::from(r), f64::from(g), f64::from(b)],
        _ => [0.0; 3],
    }
}

/// `amount` 0 keeps `from`, 1 gives `to`.
pub fn mix(from: Color, to: Color, amount: f64) -> Color {
    let (a, b) = (channels(from), channels(to));
    let blend = |i: usize| (a[i] + (b[i] - a[i]) * amount).round() as u8;
    Color::Rgb(blend(0), blend(1), blend(2))
}

fn luminance(color: Color) -> f64 {
    let [r, g, b] = channels(color).map(|channel| {
        let value = channel / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn find(name: &str) -> Option<&'static Theme> {
    ALL.iter().find(|theme| theme.name == name)
}

pub fn load(config_dir: &Path) -> &'static Theme {
    let path = config_dir.join("config.json");
    let Ok(text) = fs::read_to_string(path) else {
        return &ALL[0];
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return &ALL[0];
    };
    value
        .get("theme")
        .and_then(Value::as_str)
        .and_then(find)
        .unwrap_or(&ALL[0])
}

pub fn save(config_dir: &Path, name: &str) -> Result<()> {
    let path = config_dir.join("config.json");
    // The file also holds folder links, so a broken one is left alone.
    let mut root: Map<String, Value> = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|err| Error::json(format!("parse {}", path.display()), err))?,
        Err(_) => Map::new(),
    };
    root.insert("theme".to_string(), Value::String(name.to_string()));
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root))?;
    bytes.push(b'\n');
    atomic_write(&path, &bytes, 0o644)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_open_source_themes() {
        for name in [
            "catppuccin",
            "catppuccin-frappe",
            "catppuccin-macchiato",
            "catppuccin-latte",
            "dracula",
            "nord",
            "gruvbox",
            "tokyonight",
            "rosepine",
            "one-dark",
            "solarized",
            "everforest",
            "kanagawa",
        ] {
            assert!(find(name).is_some(), "missing {name}");
        }
    }

    #[test]
    fn text_is_readable_on_every_surface_of_every_theme() {
        for theme in ALL {
            let p = Palette::new(theme);
            for (role, color) in [
                ("text", p.text),
                ("muted", p.muted),
                ("focus", p.focus),
                ("danger", p.danger),
                ("warn", p.warn),
                ("allow", p.allow),
            ] {
                for (surface, back) in [("bg", p.bg), ("surf", p.surf), ("sel", p.sel)] {
                    let ratio = contrast(color, back);
                    assert!(
                        ratio >= 4.5,
                        "{} {role} on {surface}: {ratio:.2}",
                        theme.name
                    );
                }
            }
        }
    }

    #[test]
    fn loads_and_saves_theme() {
        let temp = std::env::temp_dir().join(format!("harnesser-theme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        assert_eq!(load(&temp).name, "bridle");
        save(&temp, "catppuccin").unwrap();
        assert_eq!(load(&temp).name, "catppuccin");
        let _ = fs::remove_dir_all(&temp);
    }
}
