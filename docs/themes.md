# Themes

The TUI has built-in color themes. OpenCode itself keeps its own theme; this
page is only for `harnesser`.

## Select

Press `t`. Moving through the list previews each theme; `Enter` keeps it. The
choice is saved to:

```json
~/.config/harnesser/config.json
```

```json
{
  "theme": "catppuccin"
}
```

## Built-ins

| Name | Label | Upstream / license |
|---|---|---|
| `bridle` | Bridle (default) | original |
| `status` | Status | original |
| `harnesser` | Harnesser | original |
| `catppuccin` | Catppuccin Mocha | [Catppuccin](https://github.com/catppuccin/catppuccin), MIT |
| `catppuccin-frappe` | Catppuccin Frappé | Catppuccin, MIT |
| `catppuccin-macchiato` | Catppuccin Macchiato | Catppuccin, MIT |
| `catppuccin-latte` | Catppuccin Latte | Catppuccin, MIT |
| `dracula` | Dracula | [Dracula](https://github.com/dracula/dracula-theme), MIT |
| `nord` | Nord | [Nord](https://www.nordtheme.com), MIT |
| `gruvbox` | Gruvbox Dark | [Gruvbox](https://github.com/morhetz/gruvbox), MIT |
| `tokyonight` | Tokyo Night | [Tokyo Night](https://github.com/folke/tokyonight.nvim), MIT |
| `rosepine` | Rosé Pine | [Rosé Pine](https://github.com/rose-pine/rose-pine-theme), MIT |
| `one-dark` | One Dark | [One Dark](https://github.com/atom/one-dark-syntax), MIT |
| `solarized` | Solarized Dark | [Solarized](https://github.com/altercation/solarized), MIT |
| `everforest` | Everforest Dark | [Everforest](https://github.com/sainnhe/everforest), MIT |
| `kanagawa` | Kanagawa | [Kanagawa](https://github.com/rebelot/kanagawa.nvim), MIT |

Only open-source themes are included. Palettes are adapted to the TUI's
semantic tokens; they are not byte-for-byte copies of upstream terminal
schemes. Text colors are adjusted until they reach WCAG AA contrast on every
background the TUI uses.
