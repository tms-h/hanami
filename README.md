# hanami

A Raycast-style launcher for the [Omarchy](https://github.com/basecamp/omarchy) shell (Quickshell), with a little anime flavour: a scenery band behind the search bar, a chibi Ganyu who reacts as you type, and petals drifting while it is open.

![hanami open on an empty search: the Green aurora band behind the search bar, Ganyu peeking over the card with a speech bubble, petals around it](https://github.com/tms-h/hanami/releases/download/readme-assets/hero.png)

Shown over the wallpaper of Omarchy's Everforest theme, with the art that `launcher-helper fetch-art` installs. The art is not in this repository; see [Art and credits](#art-and-credits).

## A quick tour

Type `/` to search files. The selected file gets a preview: here, JSON highlighted in the theme's colours.

![File search for /thomas.launcher/ with backdrops.json selected and its contents shown in the preview pane](https://github.com/tms-h/hanami/releases/download/readme-assets/preview.png)

`Ctrl+K` opens the actions for the selected row; the list behind it dims.

![The Ctrl+K panel for backdrops.json: open, show in folder, open with, open in editor, open terminal here, copy path, copy name, copy file, move to trash](https://github.com/tms-h/hanami/releases/download/readme-assets/actions.png)

Conversions, time zones and web searches each answer in one row. Enter copies the answer or runs the search.

![The search 100 aud in hkd answered in one row as HK$ 520.60, with the rate and its date](https://github.com/tms-h/hanami/releases/download/readme-assets/conv.png)

A question ending in `?`, or Tab, asks Claude, and the answer renders in the card.

![An answer in the card with a highlighted bash command; Ganyu in her happy pose says done](https://github.com/tms-h/hanami/releases/download/readme-assets/answered.png)

Ganyu reacts to what you do, and her speech bubble says what the launcher is doing.

![Ganyu's five moods with their speech bubbles: ready, typing, no results, thinking, answered](https://github.com/tms-h/hanami/releases/download/readme-assets/moods.png)

## Features

- **Recents** – what you opened last, on top of the empty query; `Ctrl+1…6` opens one directly.
- **Ctrl+K actions** – a per-row action panel (open, copy name or path, reveal, uninstall, remove from Recent…), plus launcher settings such as the backdrop and the petals.
- **Rich file previews** next to `/` results, made off the typing path by the helper and cached (rows around the cursor are prefetched, so arrowing is instant): code highlighted in the theme's colours, Markdown rendered, the first page of a PDF, a video frame with its length, folder contents, image size.
- **Clipboard history** as its own menu.
- **Claude on the clipboard** – `Ctrl+K` on a clipboard entry, or search “explain clipboard”: *Explain*, *Fix grammar*, *Translate to English*, *Summarise* or *Ask about it…*, answered in the card. Copied images get *Explain* (Claude reads the picture).
- **Quick web searches** – a keyword, a space, then the query: `g`, `yt`, `gh`, `aw` (Arch Wiki), `db` (Danbooru), `w`, `maps`, `crates`, `rs`, `aur` and more. Add your own in `~/.config/omarchy/extensions/launcher-searches.jsonc` (made on first run, built-ins listed inside; reuse a keyword to override, `"disabled": true` to hide).
- **Smart calculator** – maths, plus conversions parsed by the helper: currency (`100 aud in hkd`, rates cached daily, last cache offline), time zones (`9am perth in hong kong`, `time in tokyo`) and units (`5 km in mi`, `30c in f`). Enter copies the result.
- **Forgiving search** – abbreviations and dropped letters match in order (`sptfy` → Spotify, `vsc` → Visual Studio Code, `nvd` → Neovide), and one typo (two in longer words) is forgiven (`termnial` → Terminal). Ranking always goes exact → prefix → word starts/acronym → contains → letters in order → typo; frecency reorders inside a tier, never across one.
- **Nicknames** – `Ctrl+K → Set nickname…` on an app or menu row; typing exactly that nickname (`ff`) puts it first.
- **Window switching** – open windows that match the query come first; Enter jumps to the running one.
- **Inline answers** – a query ending in `?` (or Tab) asks Claude and the answer renders in the card; maths is calculated in place.
- **File search** from a resident Rust index of `$HOME` (a few ms per query; no process per keystroke). A leading `/` searches files only.
- **Scenery band** – a calm strip of a landscape painting behind the search bar, picked to match the wallpaper's palette and fading into the card. Whenever the band changes, `files-band.sh` publishes it (`~/.cache/thomas-launcher/current-band.jpg` plus the faded band in `~/.config/gtk-4.0/hanami-band.png`) so GNOME Files can draw the same band across the top of its window. One recipe for both: height = a quarter of the width, full strength down to 40%, then a smooth fade; the backdrop strips are cut at that 4:1 shape with their lower part baked soft (`launcher-helper fetch-art`), so no line in the picture marks where the band ends.
- **Ganyu reactions** – idle, thinking and happy poses with a short speech bubble.
- **Ambient petals**, drawn by one shader in the theme's colour and capped at 60 fps. `Ctrl+K → Petals` cycles between *around card* (default: a soft ring that fades out about 150 px from the card), *band* (only through the scenery band), *screen* (about 25 across the whole screen) and *off*.
- **Soft edges** – scrolling lists fade out at their top and bottom instead of being cut off.

The card follows the Omarchy theme: colours from the theme, card colour and alpha from `~/.config/omarchy/shell.toml` `[menu]`, and the compositor's real blur behind it (the same blur your windows and other popups get; there is no fake glass). Only the scenery band fades in a shader, into that blur.

## Layout

| Path | What |
|---|---|
| `plugins/thomas.launcher/` | The Quickshell plugin (QML, JS, shaders, manifest). The folder keeps the plugin id `thomas.launcher` for now; it can be renamed later together with the id in `manifest.json` and `shell.json`. |
| `plugins/thomas-motion/` | Shared motion tokens and card motion the launcher imports as `../thomas-motion`. |
| `helper/` | `launcher-helper`, the Rust side: the resident `serve` process (file index, conversions, file previews), backdrop ranking (`rank`), band cropping (`crop`) and the art download (`fetch-art`). |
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

Currency rates: [Rates By Exchange Rate API](https://www.exchangerate-api.com) (the free, no-key `open.er-api.com` endpoint).

## Art and credits

The character art and the scenery bands are other artists' work. They are not in this repository and not covered by its licence. The pictures in this README show that art, so they are other artists' work too. They are hosted on the [readme-assets release](https://github.com/tms-h/hanami/releases/tag/readme-assets), not in the source, and its licence does not cover them either.

![The three Ganyu poses (idle, thinking, happy) and the eight scenery bands with their titles](https://github.com/tms-h/hanami/releases/download/readme-assets/art.png)

`launcher-helper fetch-art <plugin-dir>` downloads the art from Danbooru by post id (about one request a second) and rebuilds the exact files the launcher loads:

| File | Source | Artist |
|---|---|---|
| `ganyu.png` | [#5167421](https://danbooru.donmai.us/posts/5167421), background cut out | minoa_(lastswallow) |
| `ganyu_think.png` | [#5392244](https://danbooru.donmai.us/posts/5392244), cut out and placed | minoa_(lastswallow) |
| `ganyu_happy.png` | [#5424805](https://danbooru.donmai.us/posts/5424805), left figure cut out and placed | minoa_(lastswallow) |
| `backdrops/10951510.jpg` Sunset hills | [#10951510](https://danbooru.donmai.us/posts/10951510) | aenamiart |
| `backdrops/10970684.jpg` Aurora moon | [#10970684](https://danbooru.donmai.us/posts/10970684) | aenamiart |
| `backdrops/10950403.jpg` Green aurora | [#10950403](https://danbooru.donmai.us/posts/10950403) | aenamiart |
| `backdrops/10951583.jpg` Valley sunset | [#10951583](https://danbooru.donmai.us/posts/10951583) | aenamiart |
| `backdrops/10951730.jpg` City sunset | [#10951730](https://danbooru.donmai.us/posts/10951730) | aenamiart |
| `backdrops/10970614.jpg` Night lake | [#10970614](https://danbooru.donmai.us/posts/10970614) | aenamiart |
| `backdrops/10769998.jpg` Snow night | [#10769998](https://danbooru.donmai.us/posts/10769998) | aenamiart |
| `backdrops/6736894.jpg` Power-line dusk | [#6736894](https://danbooru.donmai.us/posts/6736894) | aenamiart |

Titles and post links for the bands are also in `plugins/thomas.launcher/backdrops/backdrops.json`. Without the art the launcher still works: no band, no Ganyu.

The wallpaper in the screenshots is `1-tree-tops` from Omarchy's Everforest theme.

## Development

The installed plugin (`~/.config/omarchy/plugins/thomas.launcher`, kept in my dotfiles) is the working copy; `scripts/sync-from-live.sh` copies it into this repo, minus art, backups and state, before each commit.

## Origin and licence

`plugins/thomas.launcher` started as a clone of Omarchy's own menu plugin (`omarchy.menu`) and grew from there. MIT licensed, with Omarchy's MIT notice kept for the parts derived from it; see [LICENSE](LICENSE).
