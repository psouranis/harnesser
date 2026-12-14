use harnesser_core::util::atomic_write;
use harnesser_core::Result;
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
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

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
};

pub const ALL: &[Theme] = &[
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
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    root.insert("theme".to_string(), Value::String(name.to_string()));
    let mut bytes =
        serde_json::to_vec_pretty(&Value::Object(root.into_iter().collect::<Map<_, _>>()))?;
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
    fn loads_and_saves_theme() {
        let temp = std::env::temp_dir().join(format!("harnesser-theme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        assert_eq!(load(&temp).name, "status");
        save(&temp, "catppuccin").unwrap();
        assert_eq!(load(&temp).name, "catppuccin");
        let _ = fs::remove_dir_all(&temp);
    }
}
