# vimforall

Click anything on your Wayland desktop with the keyboard.

Press a bind, a labeled grid appears over the screen, type a label, and the pointer goes there.
Then nudge with `hjkl` and click with `space`.

Works on compositors with `wlr-layer-shell` and `wlr-virtual-pointer` (niri, sway, Hyprland, river, ...).

## Install

```sh
cargo install --path .
```

## niri bind

```kdl
binds {
    Mod+F { spawn "vimforall"; }
    Mod+Shift+F { spawn "vimforall" "--instant"; }
}
```

## Keys

**Grid mode**

| Key | Action |
| --- | --- |
| label (e.g. `as`) | jump to that cell and enter refine mode |
| label with last letter uppercase (e.g. `aS`) | click immediately |
| `Backspace` | undo a typed letter |
| `Esc` | quit |

**Refine mode**

| Key | Action |
| --- | --- |
| `h` `j` `k` `l` | nudge pointer (quarter cell) |
| `H` `J` `K` `L` | nudge pointer (2px) |
| `Space` / `Enter` / `f` | left click |
| `r` | right click |
| `m` | middle click |
| `d` | double click |
| `Backspace` | back to grid |
| `Esc` | quit |

## Options

```
--instant        click as soon as a label is typed
--cell <PX>      target cell size in logical pixels (default 48)
--alphabet <S>   label characters (default asdfghjklqwertyuiopzxcvbnm)
```

## Roadmap

- hint mode: label real buttons/links via the accessibility tree (AT-SPI)
- scroll mode
- drag (press, move, release)
- multi-monitor selection
