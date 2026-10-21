# hanami

A Raycast-style launcher for the [Omarchy](https://github.com/basecamp/omarchy) shell (Quickshell), with a little anime flavour: a scenery band behind the search bar, a chibi Ganyu who reacts as you type, and petals drifting while it is open.

![hanami](docs/screenshot.png)

## Features

- **Recents** – what you opened last, on top of the empty query; `Ctrl+1…6` opens one directly.
- **Ctrl+K actions** – a per-row action panel (open, copy name or path, reveal, uninstall, remove from Recent…), plus launcher settings such as the backdrop and the petals.
- **Preview** – files, chats and clipboard entries show a preview next to the list.
- **Clipboard history** as its own menu.
- **Window switching** – open windows that match the query come first; Enter jumps to the running one.
- **Inline answers** – a query ending in `?` (or Tab) asks Claude and the answer renders in the card; maths is calculated in place.
- **File search** from a resident Rust index of `$HOME` (a few ms per query; no process per keystroke). A leading `/` searches files only.
- **Scenery band** – a calm strip of a landscape painting behind the search bar, picked to match the wallpaper's palette and fading into the card.
- **Ganyu reactions** – idle, thinking and happy poses with a short speech bubble.
- **Ambient petals** on their own layer, in the theme's colour; toggle in Ctrl+K.

The card follows the Omarchy theme: colours from the theme, card colour and alpha from `~/.config/omarchy/shell.toml` `[menu]`, and the compositor's blur behind it.

## Layout

| Path | What |
|---|---|
| `plugins/thomas.launcher/` | The Quickshell plugin (QML, JS, shaders, manifest). The folder keeps the plugin id `thomas.launcher` for now; it can be renamed later together with the id in `manifest.json` and `shell.json`. |
| `plugins/thomas-motion/` | Shared motion tokens and card motion the launcher imports as `../thomas-motion`. |
| `helper/` | `launcher-helper`, the Rust side: the resident file index (`serve`), backdrop ranking and petal tint (`rank`), band cropping (`crop`) and the art download (`fetch-art`). |
| `scripts/sync-from-live.sh` | Copies the installed plugins back into the repo (see Development). |

## Install

Needs Omarchy (its Quickshell shell), Rust, and ImageMagick (`magick`, only for `fetch-art`).

```sh
git clone https://github.com/tms-h/hanami ~/src/hanami
cd ~/src/hanami

# 1. the plugins
cp -r plugins/thomas.launcher plugins/thomas-motion ~/.config/omarchy/plugins/
#    (or symlink them if you want to hack on the repo directly)

# 2. the helper (installs ~/.local/bin/launcher-helper)
cargo install --path helper --root ~/.local

# 3. the art (not in this repo, see below)
launcher-helper fetch-art ~/.config/omarchy/plugins/thomas.launcher
```

4. Enable the plugin: add `{ "id": "thomas.launcher" }` to `"plugins"` in `~/.config/omarchy/shell.json`.
5. Bind a key. With Omarchy's Lua config (`~/.config/hypr/bindings.lua`):

```lua
hl.unbind("SUPER + SPACE")
o.bind("SUPER + SPACE", "Launcher", hl.dsp.global("thomas:launcher"))
```

6. Optional: give the launcher layer the same blur as your other popups in `~/.config/hypr/looknfeel.lua`:

```lua
hl.layer_rule({ match = { namespace = "^thomas-launcher$" }, blur = true, ignore_alpha = 0.05 })
hl.layer_rule({ match = { namespace = "^thomas-launcher(-petals)?$" }, no_anim = true, animation = "none" })
```

Then `omarchy restart shell`.

## Art and credits

The pictures are other people's work, so they are **not** in this repository. `launcher-helper fetch-art <plugin-dir>` downloads them from Danbooru by post id (about one request a second) and rebuilds the exact files the launcher loads:

| File | Source | Artist |
|---|---|---|
| `ganyu.png` | [#5167421](https://danbooru.donmai.us/posts/5167421), background cut out | minoa_(lastswallow) |
| `ganyu_think.png` | [#5392244](https://danbooru.donmai.us/posts/5392244), cut out and placed | minoa_(lastswallow) |
| `ganyu_happy.png` | [#5424805](https://danbooru.donmai.us/posts/5424805), left figure cut out and placed | minoa_(lastswallow) |
| `backdrops/10951510.jpg` Sunset hills | [#10951510](https://danbooru.donmai.us/posts/10951510) | aenamiart |
| `backdrops/10970684.jpg` Aurora moon | [#10970684](https://danbooru.donmai.us/posts/10970684) | aenamiart |
| `backdrops/10950403.jpg` Green aurora | [#10950403](https://danbooru.donmai.us/posts/10950403) | aenamiart |
| `backdrops/10951583.jpg` Valley sunset | [#10951583](https://danbooru.donmai.us/posts/10951583) | aenamiart |
| `backdrops/10951730.jpg` | [#10951730](https://danbooru.donmai.us/posts/10951730) | aenamiart |
| `backdrops/10970614.jpg` | [#10970614](https://danbooru.donmai.us/posts/10970614) | aenamiart |
| `backdrops/10769998.jpg` Snow night | [#10769998](https://danbooru.donmai.us/posts/10769998) | aenamiart |
| `backdrops/6736894.jpg` | [#6736894](https://danbooru.donmai.us/posts/6736894) | aenamiart |

Titles and post links for the bands are also in `plugins/thomas.launcher/backdrops/backdrops.json`. Without the art the launcher still works: no band, no Ganyu.

## Development

The installed plugin (`~/.config/omarchy/plugins/thomas.launcher`, kept in my dotfiles) is the working copy; `scripts/sync-from-live.sh` copies it into this repo, minus art, backups and state, before each commit.

## Origin and licence

`plugins/thomas.launcher` started as a clone of Omarchy's own menu plugin (`omarchy.menu`) and grew from there. MIT licensed, with Omarchy's MIT notice kept for the parts derived from it; see [LICENSE](LICENSE).
