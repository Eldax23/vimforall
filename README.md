# vimforall

Click anything on your Wayland desktop with the keyboard.

Press a bind and small labels appear on everything that looks clickable: words, icons, buttons,
input boxes. Type a label and it clicks. If what you want isn't labeled, press `Tab` for a grid
that covers every spot on the screen.

Targets are found by grabbing a screenshot (wlr-screencopy) and detecting text and icon shapes,
so it works in every app (browsers, terminals, Electron, ...) with no accessibility setup.
Capture + detection takes ~35ms.

Works on compositors with `wlr-layer-shell`, `wlr-screencopy` and `wlr-virtual-pointer`
(niri, sway, Hyprland, river, ...).

## Install

```sh
cargo install --path .
```

## niri bind

```kdl
binds {
    Mod+F { spawn "vimforall"; }
    Mod+Shift+F { spawn "vimforall" "--grid"; }
    Mod+S { spawn "vimforall" "--scroll"; }
}
```

## Keys

**Hint mode** (default)

| Key | Action |
| --- | --- |
| label (e.g. `as`) | left click it |
| label with last letter uppercase (e.g. `aS`) | move there and enter refine mode |
| `Space` | use the current pointer position (refine, or scroll with `--scroll`) |
| `Tab` | switch to grid mode |
| `Backspace` | undo a typed letter |
| `Esc` | quit |

**Grid mode** (`Tab`, or `--grid`)

| Key | Action |
| --- | --- |
| label | jump to that cell and enter refine mode |
| label with last letter uppercase | click immediately |
| `Tab` | back to hints |

**Refine mode**

| Key | Action |
| --- | --- |
| `h` `j` `k` `l` | nudge pointer 12px |
| `H` `J` `K` `L` | nudge pointer 2px |
| `Space` / `Enter` / `f` | left click |
| `r` | right click |
| `m` | middle click |
| `d` | double click |
| `s` | scroll here |
| `Backspace` | back |
| `Esc` | quit |

**Scroll mode** (`--scroll`, or `s` in refine mode)

`--scroll` scrolls the main area right away (the middle of the screen, i.e. the page or
app you're looking at). To scroll something else, like a sidebar or a chat panel, press `p`
and pick it with a label (or `Space` for where the pointer is). `--scroll-pick` starts
with picking.

| Key | Action |
| --- | --- |
| `j` / `k` | scroll down / up (hold to repeat) |
| `J` / `K` | scroll 3x faster |
| `h` / `l` | scroll left / right |
| `d` / `u` | half page down / up |
| `gg` / `G` | top / bottom |
| `p` / `Backspace` | pick a different spot to scroll |
| `Esc` / `q` | quit |

The overlay lets the mouse through while you scroll, so you see the window move live.

## Options

```
--grid           start in grid mode
--scroll         scroll the main area (screen center) with the keyboard
--scroll-pick    like --scroll, but pick the spot to scroll first
--instant        always click as soon as a label is typed
--cell <PX>      grid cell size in logical pixels (default 48)
--alphabet <S>   label characters (default asdfghjklqwertyuiopzxcvbnm)
--dump <FILE>    save a PNG of the screen with detected targets outlined, then exit
```

Set `VIMFORALL_DEBUG=1` to print capture/detection timing.

## Roadmap

- use the accessibility tree (AT-SPI) where available for exact element bounds
- drag (press, move, release)
- multi-monitor selection
