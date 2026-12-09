# chesswm

Play chess on [Lichess](https://lichess.org) through the **Board API** without leaving
your window manager. A shortcut opens and closes the board; while it is closed the game
keeps going, a sound plays when your opponent moves, and your status bar (i3status,
i3blocks, polybar, swaybar, waybar…) shows the clocks, the last move and whose turn it is.

![The chesswm board open in the middle of the screen, floating over two terminals in i3, with the game also shown in a status bar block](docs/screenshots/desktop.png)

- The board looks like Lichess: brown theme, *cburnett* pieces, inner coordinates,
  last-move and check highlights, legal-move dots, premoves, promotion picker,
  right-click arrows and circles, and the same piece animation as chessground
  (200 ms, *cubic in-out*).
- The window opens **floating above the others, centered**, without taking the whole
  screen (it is a *dialog* window, which i3 floats by default).
- Closing the window (shortcut, `Esc`, `$mod+Shift+q`…) only hides the board. The
  connection to Lichess lives in the daemon.
- Synthesized sounds (move, capture, notification, low time), or your own files.
- You can also play from the terminal: `chesswm move Nf3`.

The board interface and the default status bar texts are in Portuguese (for example,
`sua vez` means "your turn"). The status texts can be changed in the configuration; see
[Status bars](#status-bars).

## Screenshots

![Animation: a knight is dragged and captures on h7, the opponent's reply is animated, the queen gives check and the king is highlighted in red](docs/screenshots/animation.gif)

| Right-click arrows | Legal moves of the selected piece |
|---|---|
| ![A game in progress with two green analysis arrows, the clocks and the move list](docs/screenshots/arrows.png) | ![A selected knight showing its destination dots and capture rings](docs/screenshots/legal-moves.png) |

![The home panel with no game running: an incoming challenge with Accept/Decline buttons, opponent search buttons and the Stockfish levels](docs/screenshots/home.png)

## Installation

Requires an X11 server (Wayland works, but without chesswm's own global shortcut). For
sounds, one of these players: `pw-play`, `paplay`, `aplay` or `ffplay`.

**Prebuilt binary:** download the archive for your architecture (x86_64 or aarch64, glibc
2.35 or newer) from the [releases page](https://github.com/lsgalves/chesswm/releases),
extract it and put `chesswm` somewhere in your `PATH`, such as `~/.local/bin`.

**From crates.io** (requires Rust ≥ 1.82):

```sh
cargo install chesswm --locked
```

To install from a clone of this repository, use `cargo install --path . --locked`.

`--locked` is required: without it, `cargo install` ignores `Cargo.lock` and pulls the
newest versions of the dependencies, which need Rust ≥ 1.85 (edition 2024).

## Configuration

1. Create a Lichess personal access token with the `board:play`, `challenge:read` and
   `challenge:write` scopes. This link opens the token page with all three already
   selected:
   <https://lichess.org/account/oauth/token/create?scopes[]=board:play&scopes[]=challenge:read&scopes[]=challenge:write&description=chesswm>

   | Scope | What it is for |
   |---|---|
   | `board:play` | Playing: following the game, making moves, offering/accepting draws, takebacks, resigning, aborting and seeking an opponent |
   | `challenge:read` | Receiving the challenges other players send you |
   | `challenge:write` | Creating challenges (to a user or to Stockfish) and accepting/declining the ones you receive |

   With `board:play` alone you can play games started on the website and seek an
   opponent, but challenges and games against Stockfish will not work.
2. Create the example file and put your token in it:

   ```sh
   chesswm config --init        # creates ~/.config/chesswm/config.toml
   ```

   ```toml
   token = "lip_..."
   # or, to keep the token out of a plain-text file:
   # token_command = "pass show lichess/token"
   ```

   The `LICHESS_TOKEN` environment variable also works and takes priority.

Every option is documented in [`config.example.toml`](config.example.toml).

## i3

```
# ~/.config/i3/config
exec --no-startup-id chesswm daemon

# open/close the board
bindsym $mod+Ctrl+c exec --no-startup-id chesswm toggle

# optional: the window already declares itself a (floating) dialog; this only makes sure it is centered
for_window [class="chesswm"] floating enable, move position center
```

On sway, use `for_window [app_id="chesswm"] floating enable` and the same `bindsym`.

The daemon also registers its own global shortcut (`[hotkeys] toggle`, default
`super+ctrl+c`), which is useful in window managers without configurable shortcuts. If
you already use the `bindsym` above, set `toggle = ""` to avoid a conflict.

## Status bars

The chesswm block shows the clocks, the last move and whose turn it is, for example
`♔ 04:12  ♚ 03:55  12… Nf6  sua vez`. It turns green on your turn and red when your
time is low. With no game running it shows `♞`, and it disappears from the bar when the
daemon is not running.

![The chesswm block in the i3 bar, next to the i3status blocks, at three moments: your turn (green), the opponent's turn, and low time (red)](docs/screenshots/status-bar.png)

Every bar needs the daemon running (`chesswm daemon`) and a font with the chess symbols
(♔ ♚ ♞), such as DejaVu Sans or Noto Sans Symbols 2. Open the section for your bar:

<details>
<summary><b>i3status</b> (i3bar, on i3)</summary>

i3status cannot run external commands, so chesswm sits between i3status and i3bar as a
filter and adds the chess block to its output.

1. In `~/.config/i3/config`, change the `status_command` in the `bar` block:

   ```
   bar {
       status_command i3status | chesswm i3status
   }
   ```

2. i3status has to output the i3bar format. If you do not have your own configuration
   file yet, copy the system default:

   ```sh
   mkdir -p ~/.config/i3status
   cp /etc/i3status.conf ~/.config/i3status/config
   ```

   Add the `output_format` line to the `general` block in
   `~/.config/i3status/config`:

   ```
   general {
       output_format = "i3bar"
       colors = true
       interval = 5
   }
   ```

3. Reload i3 with `$mod+Shift+r`.

The block appears before the i3status blocks. To put it at the end, use
`chesswm i3status --end`. In this mode clicking the block does nothing: open the board
with the shortcut.

</details>

<details>
<summary><b>i3blocks</b></summary>

1. Add the block to `~/.config/i3blocks/config`. If the file does not exist, start from
   the example shipped with the package
   (`cp /etc/i3blocks.conf ~/.config/i3blocks/config`):

   ```ini
   [chesswm]
   command=chesswm status --follow --mode i3blocks
   interval=persist
   format=json
   ```

   `interval=persist` keeps the command running (the clocks change every second) and
   `format=json` applies the colors. The order of the blocks in the file is their order
   in the bar.

2. Use i3blocks as the `status_command` in the `bar` block (`~/.config/i3/config` on
   i3, `~/.config/sway/config` on sway):

   ```
   bar {
       status_command i3blocks
   }
   ```

3. Reload with `$mod+Shift+r` (i3) or `$mod+Shift+c` (sway).

Left-clicking the block opens/closes the board.

</details>

<details>
<summary><b>polybar</b></summary>

1. Create the module in `~/.config/polybar/config.ini`:

   ```ini
   [module/chesswm]
   type = custom/script
   exec = chesswm status --follow --mode polybar
   tail = true
   click-left = chesswm toggle
   ```

   With `tail = true`, polybar updates the module on every line chesswm prints. The
   colors are already in the output (`%{F#9bc700}…%{F-}`).

2. Add `chesswm` to your bar's module list. If the chess symbols show up as boxes, add a
   font that has them: polybar falls back to the next fonts in the list for characters
   the first one lacks.

   ```ini
   [bar/main]
   ; add chesswm to the modules you already have
   modules-right = chesswm date
   font-0 = monospace:size=10;2
   font-1 = DejaVu Sans:size=10;2
   ```

3. Restart polybar (with the script you use to launch it, or with
   `polybar-msg cmd restart` if `enable-ipc = true`).

Left-clicking the module opens/closes the board.

</details>

<details>
<summary><b>swaybar</b> (sway)</summary>

swaybar speaks the same protocol as i3bar, so it works with the i3status filter or with
i3blocks.

1. In `~/.config/sway/config`, pick one of the `status_command` lines in the `bar`
   block:

   ```
   bar {
       # with i3status: needs output_format = "i3bar" (see the i3status section)
       status_command i3status | chesswm i3status

       # or with i3blocks: use the block from the i3blocks section (clicking it opens/closes the board)
       # status_command i3blocks
   }
   ```

2. chesswm's own global shortcut only works on X11. On sway, start the daemon and create
   the shortcut in the sway configuration, and set `toggle = ""` under `[hotkeys]` in
   chesswm's `config.toml`:

   ```
   exec chesswm daemon
   bindsym $mod+Ctrl+c exec chesswm toggle
   for_window [app_id="chesswm"] floating enable, move position center
   ```

   The `for_window` rule makes the window open floating and centered, as on i3.

3. Reload sway with `$mod+Shift+c`.

</details>

<details>
<summary><b>waybar</b></summary>

1. In `~/.config/waybar/config`, define the module and add `"custom/chesswm"` to
   `modules-left`, `modules-center` or `modules-right`:

   ```json
   "custom/chesswm": {
       "exec": "chesswm status --follow --mode waybar",
       "return-type": "json",
       "on-click": "chesswm toggle",
       "exec-on-event": false
   }
   ```

   `exec-on-event: false` stops waybar from restarting the command on every click.

2. Colors go in `~/.config/waybar/style.css`, through the `my-turn`, `opponent-turn`,
   `low-time`, `finished`, `seeking`, `challenge`, `idle` and `error` classes:

   ```css
   #custom-chesswm.my-turn { color: #9bc700; }
   #custom-chesswm.low-time { color: #e5533d; }
   ```

3. Restart waybar. The tooltip shows the players, their ratings and the time control.

</details>

**Other bars:** `chesswm status` prints one line and exits; with `--follow` (`-f`) it
keeps running and prints a new line on every change. Pick the format with `--mode`
(`-m`): `plain` (plain text, for lemonbar, dzen, scripts), `i3blocks`, `polybar`,
`waybar` or `i3bar`.

The text is configurable under `[status]` in `config.toml` (fields `{my_time}`,
`{opp_time}`, `{last}`, `{turn}`, `{opponent}`…; the full list is in the example
configuration). For example, to show the turn in English:

```toml
[status]
my_turn_text = "your turn"
opponent_turn_text = "{opponent} to move"
```

## Playing

Games started on the website also show up in chesswm. The board opens by itself when a
new game starts (`open_on_game_start`). From the board panel or the command line:

```sh
chesswm seek 10 5 --rated      # seek an opponent (10+5)
chesswm cancel-seek
chesswm ai --level 4 10 0      # play Lichess's Stockfish
chesswm challenge someuser 15 10
chesswm accept | decline       # most recent incoming challenge
chesswm move e4                # SAN or UCI
chesswm draw | takeback | resign | abort | claim-victory
chesswm games | switch <id>    # several games (e.g. correspondence)
chesswm test-sound
chesswm quit
```

Through the Board API, Lichess only allows **rapid, classical and correspondence** games
in the lobby. Blitz only works in direct challenges and against the computer.

**On the board:** click or drag the pieces. While your opponent is thinking, selecting a
piece and a target square sets a premove (in blue). Right-click draws arrows/circles
(Shift/Ctrl = red, Alt = blue, both = yellow). `F` flips the board, `Esc` cancels the
selection or closes the window, and the mouse wheel scrolls the move list.

## How it works

`chesswm daemon` keeps the connection to Lichess (event stream + game stream, with
automatic reconnection), plays the sounds and manages the window (winit + softbuffer +
tiny-skia, no GPU). The CLI commands and the status bars talk to the daemon through a
Unix socket at `$XDG_RUNTIME_DIR/chesswm.sock`.

## License

Copyright (C) 2026 Leonardo Galves

chesswm is free software: you can redistribute it and/or modify it under the terms of
the GNU General Public License as published by the Free Software Foundation, either
version 2 of the License, or (at your option) any later version
(SPDX: `GPL-2.0-or-later`).

This program is distributed in the hope that it will be useful, but WITHOUT ANY
WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A
PARTICULAR PURPOSE. See the GNU General Public License for more details.

The full text of the GPL version 2 is in [`LICENSE`](LICENSE).

## Credits

- *cburnett* pieces: Colin M.L. Burnett, GPLv2+ (the same ones Lichess uses).
- Noto Sans font: Copyright 2022 The Noto Project Authors, SIL Open Font License 1.1
  (see [`assets/fonts/OFL.txt`](assets/fonts/OFL.txt)).
- Board colors and behavior follow [chessground](https://github.com/lichess-org/chessground)/Lichess.
