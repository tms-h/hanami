import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland
import QtQuick
import QtQuick.Effects
import qs.Commons
// Qualified for Color: QtQuick also exports a Color, and in some load contexts it wins.
import qs.Commons as Commons
import qs.Ui
import "MenuModel.js" as MenuModel
import "Calc.js" as Calc
import "Markdown.js" as Markdown
import "FileSearch.js" as FileSearch
import "Recents.js" as Recents
import "../thomas-motion" as TM
import "../thomas-motion/Motion.js" as Motion
// Omarchy's services, so this copy can own an app library (see appLibrary below).
import "file:///usr/share/omarchy/shell/services" as OmarchyServices

Item {
  id: root

  // Injected by omarchy-shell when this plugin is summoned.
  property string omarchyPath: Quickshell.env("OMARCHY_PATH")
  property var shell: null
  property var manifest: null

  // Plugin lifecycle hooks. The host calls open(payloadJson) after
  // `omarchy-shell shell summon omarchy.menu ...` and close() when hidden.
  property string pendingInitialMenu: "root"

  function open(payloadJson) {
    var payload = ({})
    try { payload = JSON.parse(payloadJson || "{}") } catch (e) { payload = ({}) }

    if (payload.fontFamily) root.fontFamily = payload.fontFamily
    // Screen point of the trigger (the avatar sends one); the card blooms out
    // of it. Keyboard opens send none and bloom from the card's centre.
    root.openOrigin = (payload.origin && isFinite(payload.origin.x) && isFinite(payload.origin.y)) ? payload.origin : null

    if (payload.mode === "select" || payload.mode === "input") {
      root.openDmenu(payload)
    } else {
      root.openRoute(payload.initialMenu || payload.menu || "root")
    }
  }

  function close() {
    root.cancel()
  }

  // Closing without running anything hands the keyboard back to the window
  // that had it when the launcher opened. Otherwise Hyprland picks the most
  // recently focused window itself, and that can be one hidden in a
  // scratchpad (Spotify after SUPER+W): focusing it pops its special
  // workspace open, so a plain open-and-close of the launcher "opened Spotify".
  // A scratchpad that was not showing before the launcher opened is put away.
  property string focusBefore: ""
  property string specialBefore: ""
  Process {
    id: focusProbe
    command: ["bash", "-c", "hyprctl monitors -j | jq -r '.[] | select(.focused) | .specialWorkspace.name'"]
    stdout: StdioCollector { onStreamFinished: root.specialBefore = text.trim() }
  }
  function handBackFocus() {
    var script = 'sleep 0.05; sp=$(hyprctl monitors -j | jq -r \'.[] | select(.focused) | .specialWorkspace.name | sub("^special:"; "")\'); '
      + 'if [ -n "$sp" ] && [ "special:$sp" != "$1" ]; then hyprctl dispatch "hl.dsp.workspace.toggle_special(\\"$sp\\")" >/dev/null; fi; '
      + 'if [ -n "$2" ]; then hyprctl dispatch "hl.dsp.focus({ window = \\"address:$2\\" })" >/dev/null; fi'
    var addr = root.focusBefore.indexOf("0x") === 0 ? root.focusBefore : (root.focusBefore ? "0x" + root.focusBefore : "")
    root.execArgs(["bash", "-c", script, "launcher-focus", root.specialBefore, addr])
  }

  function refresh() {
    defaultMenuFile.reload()
    userMenuFile.reload()
    return "ok"
  }

  function ping() { return "ok" }

  // Test driver for a separate test copy of the shell (no real keyboard there):
  // feeds a key through the same handler the search box uses.
  function testKey(name, ctrl, text, shift) {
    var mods = (ctrl ? Qt.ControlModifier : Qt.NoModifier) | (shift ? Qt.ShiftModifier : Qt.NoModifier)
    var ev = { key: Qt["Key_" + name], modifiers: mods, text: text || "", accepted: false }
    keyCatcher.handleKey(ev)
    return ev.accepted ? "accepted" : "ignored"
  }
  function testType(text) { queryInput.text = text; return "ok" }
  // Fakes an inline answer's states for the test copy (no Claude call).
  function testAsk(state) {
    if (!root.answerOpen) {
      askTurns.clear()
      askTurns.append({ question: "how do I batch-resize pngs?", answer: "" })
      root.answerOpen = true
      root.filterText = ""
    }
    if (state === "done") askTurns.setProperty(askTurns.count - 1, "answer",
      "Use **magick mogrify** on the folder:\n\n```bash\nmagick mogrify -resize 50% *.png\n```\n\nIt overwrites in place, so copy the folder first.")
    root.askState = state
    root.askStatus = state === "running" ? "Thinking…" : state === "done" ? "Done" : "Error: test"
    return "ok"
  }

  property string fontFamily: Style.font.menuFamily
  // JSONC menu definitions. The shell parses both at startup and merges
  // the user file on top of the defaults, so the keybind → IPC → visible
  // path doesn't have to shell out to bash + jq on every open.
  property string defaultMenuPath: omarchyPath + "/default/omarchy/omarchy-menu.jsonc"
  property string userMenuPath: Quickshell.env("HOME") + "/.config/omarchy/extensions/omarchy-menu.jsonc"
  property var defaultMenuItems: []
  property var userMenuItems: []
  property bool opened: false
  property var openOrigin: null
  property string mode: "menu"
  readonly property bool dmenuActive: mode === "select" || mode === "input"
  property string dmenuPrompt: ""
  property var dmenuOptions: []
  property string selectionFile: ""
  property string doneFile: ""
  property int dmenuWidth: 300
  property int dmenuMaxHeight: 0
  property bool requestActive: false
  property bool rowsLoaded: false
  property string activeMenu: "root"
  property string filterText: ""
  property int selectedIndex: 0
  property bool cursorActive: false
  property int requestSerial: 0
  property int applySerial: 0
  property var items: ({})
  property var itemOrder: []
  onItemsChanged: MenuModel.invalidate()
  onItemOrderChanged: MenuModel.invalidate()
  onWhenResultsChanged: MenuModel.invalidate()
  property var navStack: []
  property var providersLoaded: ({})
  property var providerQueue: []
  property int providerRevision: 0

  // Shared application engine (entries, hidden filters, icons, launch,
  // removal), owned by the shell and also used by the standalone launcher.
  // Copied menus get a null shell.appLibrary from omarchy-shell, which left the
  // Apps list empty, so fall back to a private instance of the same library.
  // Built only when needed: an unused private copy still ran every desktop-entry
  // rescan (a bash scan of each .desktop file plus a find over ~9000 icons),
  // doubling the ~1.8 s of CPU each ~/.claude.json save cost (2026-10-28).
  readonly property var appLibrary: root.shell && root.shell.appLibrary ? root.shell.appLibrary : ownAppLibrary.item
  Loader {
    id: ownAppLibrary
    active: !(root.shell && root.shell.appLibrary)
    sourceComponent: Component { OmarchyServices.AppLibrary {} }
  }
  property bool deleteConfirmOpen: false
  property var deleteTarget: null
  onOpenedChanged: if (opened) {
    // Who had the keyboard before the launcher took it (see handBackFocus).
    root.focusBefore = Hyprland.activeToplevel && Hyprland.activeToplevel.address ? String(Hyprland.activeToplevel.address) : ""
    root.previewCache = ({})
    root.prefetched = ({})
    // Bring the helper's file index up to date, so files made since the last
    // open are found: it applies the changes its folder watches saw, or walks
    // $HOME again (and re-answers the current search) when it cannot.
    if (fileHelper.running) fileHelper.write("reindex\n")
    focusProbe.running = true
    if (root.clipStale) {
      if (root.activeMenu === "clipboard") root.catchUpClips()
      else clipCatchUp.restart()
    }
  } else {
    if (!root.dmenuActive && root.applySerial !== root.requestSerial) root.handBackFocus()
    root.actionsOpen = false
    root.askAboutContext = null
    deleteConfirmOpen = false
    deleteTarget = null
    // Spotlight-style memory: the next open shows this again, pre-selected.
    if (!root.dmenuActive) {
      root.restoreAnswer = root.answerOpen && askTurns.count > 0
      // Only an abandoned search comes back; after opening something the
      // next open starts empty, on the Recent list.
      root.lastQuery = root.answerOpen || root.applySerial === root.requestSerial ? "" : root.filterText
    }
    // Preview infos are only good for one open (reset on the next); free them now.
    root.previewCache = ({})
    root.prefetched = ({})
    root.saveState()
  }
  // Bound to the central [menu] section in shell.toml via Color.qml.
  // Each color already includes its alpha companion (composed in the
  // singleton), so consumers can drop them straight into a Rectangle.
  // [menu] darken in shell.toml darkens the card, shared with thomas.switcher.
  readonly property real cardDarken: Number(Commons.Color.shellValues["menu.darken"] || 1)
  property color background: Qt.rgba(Commons.Color.menu.background.r * cardDarken, Commons.Color.menu.background.g * cardDarken, Commons.Color.menu.background.b * cardDarken, Commons.Color.menu.background.a)
  property color foreground: Commons.Color.menu.text
  property color border: Commons.Color.menu.border
  // No border, like tiled windows (Hyprland border_size is 0); the corner
  // radius already follows Hyprland's rounding via Style.cornerRadius.
  property var borderSpec: Border.none()
  property color scrim: Commons.Color.menu.scrim
  property color selectedBackground: Commons.Color.menu.selectedBackground
  // Every highlight (the selected row, the current Ctrl+K action, selected
  // text) is one recipe: the theme accent as a see-through tint, so it reads
  // lighter than the card and never as a dark box.
  readonly property color highlightFill: Qt.rgba(root.selectedText.r, root.selectedText.g, root.selectedText.b, 0.2)
  readonly property color textHighlight: Qt.rgba(root.selectedText.r, root.selectedText.g, root.selectedText.b, 0.38)
  // Icon tiles take the theme palette; the glyph on them is the card colour.
  readonly property var tilePalette: [root.themePalette.blue, root.themePalette.green, root.themePalette.yellow,
    root.themePalette.magenta, root.themePalette.cyan, root.themePalette.orange, root.themePalette.red].filter(function(c) { return !!c })
  readonly property color tileInk: Qt.rgba(root.background.r, root.background.g, root.background.b, 1)
  function tileColor(key) {
    if (root.tilePalette.length === 0) return Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.6)
    var h = 0
    for (var i = 0; i < key.length; i++) h = (h * 31 + key.charCodeAt(i)) % 9973
    return root.tilePalette[h % root.tilePalette.length]
  }
  property color selectedText: Commons.Color.menu.selectedText
  property color selectedBorder: Commons.Color.menu.selectedBorder
  property var selectedBorderSpec: Border.surfaceSpec("menu", "selected-border", selectedBorder, 0)
  readonly property real rowReservedBorderLeft: Border.left(selectedBorderSpec)
  readonly property real rowReservedBorderRight: Border.right(selectedBorderSpec)
  readonly property int cornerRadius: Style.cornerRadius
  property int contentMargin: Style.spacing.panelPadding
  property int headerHeight: Math.max(Style.space(44), Style.font.display + Style.spacing.controlPaddingY * 2)
  property int contentSpacing: Style.spacing.md
  // Spotlight-style: one compact line per row, detail sits right-aligned on
  // the same line, so every row is the same height.
  property int baseRowHeight: Math.max(Style.space(38), Style.font.title + Style.spacing.lg * 2)
  property int detailRowHeight: baseRowHeight
  property int footerHeight: Style.space(26)
  // Instant answers (calc / ask Claude) get a taller hero row.
  property int heroRowHeight: Math.max(Style.space(56), Style.font.display + Style.spacing.lg * 2)
  // Never taller than this many rows; the rest scrolls.
  property int maxVisibleRows: 10
  // How much of the first hidden row stays visible at the fold — enough to
  // read as a cut-off row rather than a bottom border.
  property int rowPeek: Math.round(baseRowHeight * 0.55)
  property int rowSpacing: Style.spacing.xs
  property int dividerHeight: Style.space(17)
  // Named sections get a small caption instead of a bare hairline.
  readonly property var sectionCaptions: ({ recent: "Recent", windows: "Open windows" })
  function sectionHeight(section) {
    return root.sectionCaptions[section] ? Style.space(22) : root.dividerHeight
  }
  property bool searchDivider: false
  property int layoutSerial: 0
  // thomas.launcher: a Spotlight/Raycast-style bar. Wide search field on top,
  // compact rows that size to their content, Ganyu peeking over the top edge.
  readonly property bool showArt: !root.dmenuActive
  readonly property int listWidth: root.dmenuActive ? Style.space(Math.max(root.dmenuWidth, 420)) : Style.space(root.previewOn ? 920 : 640)
  // ganyu.png's width/height (background cut out; Danbooru #5167421 by minoa_(lastswallow)). kita.png is kept, unused.
  readonly property real artAspect: 531 / 722
  readonly property int artWidth: Style.space(108)
  readonly property int searchFontSize: Math.round(Style.font.display * 0.9)
  // How much of her shows above the card (head and shoulders).
  readonly property int artPeek: Math.round(root.artWidth / root.artAspect * 0.58)
  // Scenery band behind the search bar. The set lives in backdrops/ (Aenami
  // pieces, each cropped to its calmest strip of sky by launcher-helper). By default
  // the band is the best palette match for the current wallpaper and theme,
  // re-ranked whenever either changes; Ctrl+K → Change backdrop picks one by hand.
  readonly property string pluginDir: decodeURIComponent(String(Qt.resolvedUrl(".")).replace(/^file:\/\//, "").replace(/\/$/, ""))
  property var backdrops: []
  // launcher-helper (Rust, hanami/helper): backdrop ranking,
  // petal texture, and the resident file index behind file search.
  // Where Claude runs for inline answers and resumed chats: $HOME/Work when it
  // exists, else $HOME (the same place the ask and resume commands agree on).
  readonly property string agentCd: 'cd "$HOME/Work" 2>/dev/null || cd "$HOME"; '
  readonly property string helperPath: Quickshell.env("THOMAS_LAUNCHER_HELPER") || (Quickshell.env("HOME") + "/.local/bin/launcher-helper")
  // Ambient petals while the launcher is open (Ctrl+K cycles, saved):
  //   "card"   a soft ring around the card, fading out ~150 px from it
  //   "band"   drifting through the scenery band only
  //   "screen" a few across the whole screen
  //   "off"
  property string petalMode: "card"
  readonly property var petalModes: ["card", "band", "screen", "off"]
  readonly property var petalModeNames: ({ card: "around card", band: "band", screen: "screen", off: "off" })
  readonly property color petalColor: root.themePalette.bright_magenta || root.themePalette.magenta || root.foreground
  // One clock for every petal shader, ticking at 60 Hz only while petals show,
  // so the petals cost at most 60 frames a second however fast the monitor is.
  property real petalTime: 0
  readonly property bool petalsShowing: root.petalMode !== "off" && root.showArt && (root.opened || card.opacity > 0.01)
  Timer {
    id: petalClock
    interval: 16
    repeat: true
    running: root.petalsShowing
    onTriggered: root.petalTime += interval / 1000
  }
  readonly property string rankCachePath: Quickshell.env("HOME") + "/.cache/thomas-launcher/rank.json"
  FileView {
    path: root.rankCachePath
    printErrors: false
    onLoaded: root.applyRank(text())
  }
  function applyRank(raw) {
    try {
      var r = JSON.parse(raw)
      if (r.ranked && r.ranked.length > 0) root.backdropAuto = r.ranked[0].id
    } catch (e) { }
  }
  property string backdropChoice: ""      // "" = match the wallpaper
  property string backdropAuto: ""
  readonly property var backdrop: {
    var want = root.backdropChoice || root.backdropAuto
    for (var i = 0; i < root.backdrops.length; i++) if (root.backdrops[i].id === want) return root.backdrops[i]
    return root.backdrops.length > 0 ? root.backdrops[0] : null
  }
  readonly property url bandSource: root.backdrop ? Qt.resolvedUrl("backdrops/" + root.backdrop.file) : ""
  // Publish the band for GNOME Files (files-band.sh: ~/.cache/thomas-launcher/current-band.jpg
  // plus the faded strip hanami-files.css draws). Debounced, so cycling Ctrl+K runs it once.
  // A test copy only publishes into its own XDG_CONFIG_HOME, never the live files.
  onBandSourceChanged: if (String(root.bandSource) !== "") bandPublishTimer.restart()
  Timer {
    id: bandPublishTimer
    interval: 600
    onTriggered: {
      if (root.isTestCopy && !Quickshell.env("XDG_CONFIG_HOME")) return
      if (bandPublish.running) { bandPublishTimer.restart(); return }
      bandPublish.command = ["setpriv", "--pdeathsig", "KILL", root.pluginDir + "/files-band.sh",
        decodeURIComponent(String(root.bandSource).replace(/^file:\/\//, ""))]
      bandPublish.running = true
    }
  }
  Process { id: bandPublish }
  function cycleBackdrop() {
    if (root.backdrops.length === 0) return
    var at = 0
    for (var i = 0; i < root.backdrops.length; i++) if (root.backdrop && root.backdrops[i].id === root.backdrop.id) at = i
    root.backdropChoice = root.backdrops[(at + 1) % root.backdrops.length].id
    root.saveState()
  }
  function backdropLabel() {
    if (!root.backdrop) return ""
    var n = 0
    for (var i = 0; i < root.backdrops.length; i++) if (root.backdrops[i].id === root.backdrop.id) n = i + 1
    return root.backdrop.title + "  " + n + "/" + root.backdrops.length
  }
  FileView {
    path: root.pluginDir + "/backdrops/backdrops.json"
    printErrors: false
    onLoaded: {
      try { root.backdrops = JSON.parse(text()) || [] } catch (e) { root.backdrops = [] }
    }
  }
  // Re-rank when the wallpaper link or the theme changes (one event watcher,
  // no polling). Theme switches touch many files, so wait for them to settle.
  Process {
    running: true
    // pdeathsig: the watcher dies with the shell instead of outliving a restart.
    command: ["setpriv", "--pdeathsig", "KILL", "inotifywait", "-m", "-q", "-e", "create,moved_to,close_write", "--format", "%f",
      Quickshell.env("HOME") + "/.local/state/omarchy/current", Quickshell.env("HOME") + "/.local/state/omarchy/current/theme"]
    stdout: SplitParser { onRead: function(name) { if (/^(background|theme|theme\.name|colors\.toml)$/.test(name)) backdropRankTimer.restart() } }
  }
  Timer { id: backdropRankTimer; interval: 1500; onTriggered: { backdropRank.collected = ""; backdropRank.running = true } }
  // At shell start the cached ranking is used at once; re-rank later, off the startup path.
  Timer { running: true; interval: 30000; onTriggered: backdropRankTimer.restart() }
  Process {
    id: backdropRank
    property string collected: ""
    command: ["nice", "-n", "19", root.helperPath, "rank", "--cache", root.rankCachePath,
      Quickshell.env("HOME") + "/.local/state/omarchy/current/background",
      Quickshell.env("HOME") + "/.local/state/omarchy/current/theme/colors.toml",
      root.pluginDir + "/backdrops"]
    stdout: SplitParser { onRead: function(data) { backdropRank.collected += data } }
    onExited: root.applyRank(backdropRank.collected)
  }
  // The one band recipe, shared with files-band.sh (GNOME Files) and the
  // helper's backdrop strips (helper/src/backdrops.rs BAND): height = width x
  // bandK, full strength down to bandFadeFrom, then a smoothstep fade to 0.
  // The strips are cut at this same 4:1 shape with their lower part baked soft.
  readonly property real bandK: 0.25
  readonly property real bandFadeFrom: 0.4
  readonly property real bandOpacity: 0.62
  readonly property bool showBand: !root.dmenuActive

  // Ganyu reacts to what the launcher is doing. Poses: calm (idle, typing),
  // glasses (Claude thinking), smile (answered); "none" (nothing matched or an
  // error) reuses calm with a tilt and dimmed colour, since the set has no
  // fourth face.
  readonly property string mood: root.answerOpen
    ? (root.askState === "running" ? "thinking" : root.askState === "error" ? "none"
      : root.askState === "done" ? "answered" : "idle")
    : root.noMatches ? "none" : root.filterText.trim().length > 0 ? "typing" : "idle"
  readonly property string artPose: root.mood === "thinking" ? "glasses" : root.mood === "answered" ? "smile" : "calm"
  property bool noMatches: false
  property string prevAskState: ""
  onAskStateChanged: {
    // Petals and sparkles only when an answer really finishes, not when an
    // earlier chat is reopened.
    if (root.prevAskState === "running" && root.askState === "done") sparkles.fire()
    root.prevAskState = root.askState
  }
  onMoodChanged: {
    moodBubble.pop()
    if (root.mood === "answered") artPopAnim.restart()
  }
  onFilterTextChanged: if (root.opened && !root.answerOpen && root.filterText) artNodAnim.restart()
  // Only matches that are just the Ask/Web fallback count as "nothing found".
  // Waits a beat so async file results don't flash the sad face.
  function rowsAreFallback() {
    var q = root.filterText.trim()
    if (!q || (root.filesOnly(q) && !q.slice(1).trim())) return false
    for (var i = 0; i < displayModel.count; i++) {
      var k = displayModel.get(i).kind
      if (k !== "ask" && k !== "web") return false
    }
    return true
  }
  function updateNoMatches() {
    if (root.rowsAreFallback()) noMatchTimer.restart()
    else { noMatchTimer.stop(); root.noMatches = false }
  }
  Timer { id: noMatchTimer; interval: 250; onTriggered: root.noMatches = root.rowsAreFallback() }
  property int cardWidth: Math.min(root.listWidth, panel.width - Style.gapsOut * 2)
  // The card widens for the file preview as one flowing resize, not a jump.
  // Only while the launcher is up: a dmenu request or a close must not animate.
  Behavior on cardWidth { enabled: root.opened && !root.dmenuActive; NumberAnimation { duration: Motion.space; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow } }
  property int visibleRowsHeight: root.dmenuActive ? dmenuRowListHeight(layoutSerial, displayModel.count, filterText)
    : Math.max(root.previewOn ? Math.min(root.previewMinHeight, root.availableRowsHeight()) : 0, rowListHeight(layoutSerial, displayModel.count, filterText, searchDivider))
  readonly property bool showFooter: root.mode !== "input"
  property int cardHeight: Math.min(
    contentMargin * 2 + headerHeight
      + (root.answerOpen ? contentSpacing + answerView.height
        : mode === "input" ? 0 : contentSpacing + visibleRowsHeight)
      + (showFooter ? contentSpacing + footerHeight : 0),
    panel.height - Style.gapsOut * 2)

  function finishRequest(selection) {
    if (!root.requestActive || !root.doneFile) {
      root.opened = false
      return
    }

    var activeSelectionFile = root.selectionFile
    var activeDoneFile = root.doneFile
    root.requestActive = false
    root.selectionFile = ""
    root.doneFile = ""

    if (selection === null || selection === undefined) {
      resultProc.command = ["bash", "-c", ": > " + Util.shellQuote(activeDoneFile)]
    } else {
      resultProc.command = ["bash", "-c", "printf '%s\\n' " + Util.shellQuote(selection) + " > " + Util.shellQuote(activeSelectionFile) + "; : > " + Util.shellQuote(activeDoneFile)]
    }
    resultProc.running = true
  }

  function runAction(action) {
    var command = String(action || "")
    if (!command) return

    root.execShell(command)
  }

  // Everything that leaves the launcher goes through these two, so a test copy
  // of the shell (THOMAS_LAUNCHER_DRYRUN=1) logs instead of touching the desktop.
  readonly property bool dryRun: Quickshell.env("THOMAS_LAUNCHER_DRYRUN") === "1"
  readonly property bool isTestCopy: root.dryRun || Quickshell.env("THOMAS_MOTION_PROBE") === "1"
  function execShell(command) {
    if (root.dryRun) { console.warn("DRYRUN sh", command); return }
    Util.execDetached(command)
  }
  function execArgs(argv) {
    if (root.dryRun) { console.warn("DRYRUN argv", JSON.stringify(argv)); return }
    Util.execArgv(argv)
  }

  // Menu rows only surface their detail while a search is narrowing them;
  // dmenu rows carry caller-supplied subtext that must always be visible.
  function rowHeightForDetail(detail, kind) {
    if (kind === "calc" || kind === "ask") return root.heroRowHeight
    return root.baseRowHeight
  }

  // Height the card can devote to rows: capped at maxVisibleRows, and never
  // running off the bottom of the screen below the fixed top edge.
  function availableRowsHeight() {
    var available = panel.height - panel.effectiveCardTop - Style.gapsOut - root.contentMargin * 2
      - root.headerHeight - root.contentSpacing * 2 - root.footerHeight
    var cap = root.baseRowHeight * root.maxVisibleRows + root.rowSpacing * (root.maxVisibleRows - 1)
    return Math.min(available, cap)
  }

  // When every row fits, the list gets its full height. When they don't,
  // the card must end mid-row: a clipped row is what tells the eye there is
  // more below the fold, so never come out even on a row boundary.
  function foldedListHeight(totals, available) {
    var count = totals.length
    if (count === 0) return root.baseRowHeight
    if (totals[count - 1] <= available) return totals[count - 1]

    var peek = root.rowPeek
    var full = 0
    while (full < count && totals[full] <= available) full++
    while (full > 1 && totals[full - 1] + root.rowSpacing + peek > available) full--
    if (full < 1) return Math.max(available, root.baseRowHeight)

    return totals[full - 1] + root.rowSpacing + peek
  }

  function rowListHeight(_serial, _count, _filter, _divider) {
    if (displayModel.count === 0) return root.baseRowHeight * 2

    var totals = []
    var total = 0
    var previousSection = ""

    for (var i = 0; i < displayModel.count; i++) {
      var row = displayModel.get(i)
      if (i > 0) total += root.rowSpacing
      if (row.section && row.section !== previousSection) total += root.sectionHeight(row.section)
      total += root.rowHeightForDetail(row.detail, row.kind)
      previousSection = row.section
      totals.push(total)
    }

    return foldedListHeight(totals, availableRowsHeight())
  }

  function dmenuRowListHeight(_serial, _count, _filter) {
    if (root.mode === "input") return 0
    if (displayModel.count === 0) return root.baseRowHeight

    var available = availableRowsHeight()
    if (root.dmenuMaxHeight > 0) available = Math.min(available, Style.space(root.dmenuMaxHeight))

    var totals = []
    var total = 0
    for (var i = 0; i < displayModel.count; i++) {
      if (i > 0) total += root.rowSpacing
      total += root.rowHeightForDetail(displayModel.get(i).detail, displayModel.get(i).kind)
      totals.push(total)
    }

    return foldedListHeight(totals, available)
  }

  function item(id) {
    return root.items[id] || null
  }

  // ------------------------------------------------------------------
  // JSONC → normalized item array. Mirrors the bash bin's jq pipeline so
  // the on-disk authoring format stays untouched.
  // ------------------------------------------------------------------

  function stripJsonc(raw) {
    return MenuModel.stripJsonc(raw)
  }

  function normalizeAliases(value) {
    return MenuModel.normalizeAliases(value)
  }

  function normalizeItem(id, raw) {
    return MenuModel.normalizeItem(id, raw)
  }

  function parseMenuJsonc(raw) {
    return MenuModel.parseMenuJsonc(raw)
  }

  // Merge defaults + user extension. Later entries override earlier ones
  // on a per-key basis (so the user can tweak label/icon/action without
  // re-declaring the whole row).
  function rebuildItemsFromSources() {
    var mergedMenu = MenuModel.mergeMenuSources(root.defaultMenuItems, root.userMenuItems)
    root.providerRevision += 1
    root.providersLoaded = ({})
    root.providerQueue = []
    root.items = mergedMenu.items
    root.itemOrder = mergedMenu.itemOrder
    root.addClipboardItem()
    root.rowsLoaded = true
    root.evaluateGuards()
    if (root.opened) {
      root.rebuildDisplay()
      if (!root.dmenuActive) {
        if (root.filterText.trim()) root.loadProvidersForSearch()
        else root.loadProviderForMenu(root.activeMenu)
      }
    }
  }

  // Each known provider is a tiny bash one-liner that enumerates a list and
  // emits one tab-delimited row per item: `label\tvalue\tcurrent`. The shell
  // turns those into menu items children of `menuId`. A `volatile` provider
  // re-runs every time its submenu is entered, so a font installed since the
  // shell started shows up without restarting it.
  readonly property var providers: ({
    "fonts": {
      script: "current=$(omarchy-font-current 2>/dev/null); omarchy-font-list 2>/dev/null | while read -r f; do [[ -z $f ]] && continue; printf '%s\\t%s\\t%s\\n' \"$f\" \"$f\" \"$current\"; done",
      icon: "",
      volatile: true,
      actionFor: function(value) { return "omarchy-font-set " + Util.shellQuote(value) }
    },
    "power-profiles": {
      script: "current=$(powerprofilesctl get 2>/dev/null); omarchy-powerprofiles-list 2>/dev/null | while read -r p; do [[ -z $p ]] && continue; printf '%s\\t%s\\t%s\\n' \"$p\" \"$p\" \"$current\"; done",
      icon: "\udb81\udc0b",
      actionFor: function(value) { return "omarchy-powerprofiles-set autodetect " + Util.shellQuote(value) }
    },
    // Claude skills: label is the frontmatter name, value the SKILL.md path,
    // and the 4th column carries the description as the row's subtitle.
    "skills": {
      script: "for f in \"$HOME\"/.claude/skills/*/SKILL.md; do [[ -f $f ]] && awk -v f=\"$f\" 'NR==1&&$0!=\"---\"{exit} NR>1&&$0==\"---\"{exit} /^name:/{sub(/^name:[ \\t]*/,\"\");n=$0} /^description:/{sub(/^description:[ \\t]*/,\"\");d=$0} END{if(n==\"\")n=f; gsub(/\\t/,\" \",d); printf \"%s\\t%s\\t\\t%s\\n\",n,f,d}' \"$f\"; done",
      icon: "\udb81\udea9",
      volatile: true,
      actionFor: function(value) { return "omarchy-launch-editor " + Util.shellQuote(value) }
    }
  })

  function slugify(value) {
    return MenuModel.slugify(value)
  }

  // The apps provider is QML-native: rows come from the shared AppLibrary
  // (DesktopEntries) instead of a bash enumeration, so they carry image
  // icons, launch feedback, and uninstall support like the launcher.
  function mergeAppRows() {
    if (!root.appLibrary) return

    var rows = root.appLibrary.sortedEntries("")
    var appRows = []
    for (var j = 0; j < rows.length; j++) {
      var entry = rows[j].entry
      var appId = String(entry.id || "")
      if (!appId) continue
      var subtext = root.appLibrary.entrySubtext(entry)
      var aliases = subtext ? [subtext] : []
      try {
        if (entry.keywords && typeof entry.keywords.join === "function") aliases = aliases.concat(entry.keywords)
      } catch (e) { }
      appRows.push({
        id: "apps." + appId,
        parent: "apps",
        kind: "app",
        icon: "",
        appIcon: String(entry.icon || ""),
        appId: appId,
        label: root.appLibrary.entryName(entry),
        title: "",
        target: "",
        description: subtext,
        action: "",
        provider: "",
        aliases: aliases,
        when: "",
        checked: "",
        order: 0
      })
    }

    var merged = MenuModel.mergeAppRows(root.items, root.itemOrder, appRows)
    root.items = merged.items
    root.itemOrder = merged.itemOrder
    if (root.opened) root.rebuildDisplay()
  }

  function startProviderForMenu(id) {
    var entry = root.item(id)
    if (!entry || !entry.provider || root.providersLoaded[id]) return
    if (entry.provider === "apps") {
      root.providersLoaded[id] = true
      root.mergeAppRows()
      return
    }
    var spec = root.providers[entry.provider]
    if (!spec) return

    root.providersLoaded[id] = true
    providerProc.menuId = id
    providerProc.providerKey = entry.provider
    providerProc.revision = root.providerRevision
    providerProc.collected = ""
    providerProc.command = ["bash", "-lc", spec.script]
    providerProc.running = true
  }

  function mergeProviderRows(rows, menuId, providerKey) {
    var spec = root.providers[providerKey]
    if (!spec) return
    var lines = String(rows || "").split("\n")
    var providerRows = []
    var takenIds = ({})
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i].trim()
      if (!line) continue
      var parts = line.split("\t")
      var label = parts[0] || ""
      var value = parts[1] || parts[0] || ""
      var current = parts[2] || ""
      var subtitle = parts[3] || ""
      if (!label) continue
      // Distinct values can slugify alike — Fira Code and Fira-Code both give
      // fira-code — and a repeated id is dropped, which would silently lose a
      // row from the list. Nudge it until it is the row's own.
      var rowId = menuId + "." + root.slugify(value)
      while (takenIds[rowId]) rowId += "-"
      takenIds[rowId] = true

      providerRows.push({
        id: rowId,
        parent: menuId,
        kind: "action",
        icon: (value === current) ? "✓" : (spec.icon || ""),
        label: label,
        title: "",
        target: "",
        description: subtitle,
        action: spec.actionFor(value),
        provider: "",
        aliases: [],
        when: "",
        checked: "",
        order: 0
      })
    }
    var merged = MenuModel.swapProviderRows(root.items, root.itemOrder, menuId, providerRows)
    root.items = merged.items
    root.itemOrder = merged.itemOrder
    if (root.opened) root.rebuildDisplay()
  }

  function startNextProvider() {
    if (providerProc.running) return

    while (root.providerQueue.length > 0) {
      var id = root.providerQueue.shift()
      var entry = root.item(id)
      if (!entry || !entry.provider || root.providersLoaded[id]) continue

      root.startProviderForMenu(id)
      return
    }
  }

  // Entering a submenu is the one moment a volatile list is worth paying for
  // again: it may have been reshaped by the last pick from it. Search doesn't
  // invalidate, or every keystroke would restart the same enumeration.
  function invalidateVolatileProvider(id) {
    var entry = root.item(id)
    var spec = entry && entry.provider ? root.providers[entry.provider] : null
    if (spec && spec.volatile) root.providersLoaded[id] = false
  }

  function loadProviderForMenu(id) {
    var entry = root.item(id)
    if (!entry || !entry.provider || root.providersLoaded[id]) return

    // Native providers don't touch providerProc, so they never need to queue.
    if (entry.provider === "apps") {
      root.startProviderForMenu(id)
      return
    }

    if (providerProc.running) {
      if (root.providerQueue.indexOf(id) < 0) root.providerQueue = root.providerQueue.concat([id])
      return
    }

    root.startProviderForMenu(id)
  }

  function loadProvidersForSearch() {
    var active = root.item(root.activeMenu) ? root.activeMenu : "root"

    for (var i = 0; i < root.itemOrder.length; i++) {
      var entry = root.item(root.itemOrder[i])
      if (!entry || !entry.provider || root.providersLoaded[entry.id]) continue
      if (active !== "root" && entry.id !== active && !root.isDescendantOf(entry.id, active)) continue

      root.loadProviderForMenu(entry.id)
    }
  }

  function depthFor(id) {
    return MenuModel.depthFor(root.items, id)
  }

  function pathFor(id) {
    return MenuModel.pathFor(root.items, id)
  }

  function parentPathFor(id) {
    return MenuModel.parentPathFor(root.items, id)
  }

  function isDescendantOf(id, ancestorId) {
    return MenuModel.isDescendantOf(root.items, id, ancestorId)
  }

  function childCount(id) {
    return MenuModel.childCount(root.items, root.itemOrder, id)
  }

  // Guarded items are hidden when their `when:` evaluates false. Static
  // submenus are also hidden when none of their descendants are visible;
  // provider-backed menus stay visible because their rows load on demand.
  function isVisible(entry) {
    return MenuModel.isVisible(root.items, root.itemOrder, root.whenResults, entry)
  }

  // Label with the ✓ marker baked in when `checked:` evaluated truthy.
  function labelFor(entry) {
    return MenuModel.labelFor(entry, root.checkedResults)
  }

  function searchableToken(value) {
    return MenuModel.searchableToken(value)
  }

  function leafIdFor(id) {
    return MenuModel.leafIdFor(id)
  }

  function nameSearchText(entry) {
    return MenuModel.nameSearchText(entry)
  }

  function termInSearchWords(term, text) {
    return MenuModel.termInSearchWords(term, text)
  }

  function descriptionTextMatches(query, text) {
    return MenuModel.descriptionTextMatches(query, text)
  }

  function matchesQuery(entry, query) {
    return MenuModel.matchesQuery(entry, query, true) && root.isVisible(entry)
  }

  // Abbreviations and typos ("sptfy", "termnial"): see MenuModel's tiers.
  function fuzzyScore(entry, query) {
    // Visibility costs more than the score, so it is asked only of hits.
    var score = MenuModel.fuzzyScore(root.items, entry, query, true)
    return score >= 0 && root.isVisible(entry) ? score : -1
  }

  // ---------------------------------------------------------------- nicknames
  //
  // Ctrl+K → "Set nickname…" on an app or menu row: typing exactly that
  // nickname ("ff") puts the row first. nickname → Recents key, in state.
  property var nicknames: ({})
  function entryKey(entry) {
    return Recents.keyFor({ kind: entry.kind, appId: entry.appId || "", itemId: entry.id, target: entry.target || "" })
  }
  function nicknamesFor(key) {
    return Object.keys(root.nicknames).filter(function(n) { return root.nicknames[n] === key })
  }
  function setNickname(name, key) {
    var map = Object.assign({}, root.nicknames)
    if (key) map[name] = key
    else delete map[name]
    root.nicknames = map
    root.saveState()
  }
  function nicknameList(row) {
    var key = Recents.keyFor(row)
    root.actionsParent = { items: root.actionsItems, title: root.actionsTitle, index: root.actionsIndex }
    root.actionsTitle = "Nickname for " + row.label + " (type it)"
    root.actionsItems = []
    root.actionsInput = function(typed) {
      var name = typed.trim().toLowerCase().replace(/\s+/g, "")
      var items = []
      if (name) {
        var taken = root.nicknames[name] && root.nicknames[name] !== key
        items.push({ icon: "󰏫", label: "Save nickname “" + name + "”", hint: taken ? "replaces another" : "↵", danger: false, keepOpen: false,
          run: function() { root.setNickname(name, key); root.execArgs(["notify-send", "-t", "1500", "Nickname saved", name + " → " + row.label]) } })
      } else {
        items.push({ icon: "󰏫", label: "Type a nickname, e.g. " + (row.label.split(/\s+/).map(function(w) { return w.charAt(0) }).join("").toLowerCase() || "ff"),
          hint: "", danger: false, keepOpen: true, run: function() { } })
      }
      root.nicknamesFor(key).forEach(function(n) {
        items.push({ icon: "󰅖", label: "Remove nickname “" + n + "”", hint: "", danger: true, keepOpen: false, run: function() { root.setNickname(n, "") } })
      })
      return items
    }
    root.actionsFilter = ""
    root.actionsIndex = 0
    root.actionsSerial += 1
  }

  function searchScore(entry, query) {
    return MenuModel.searchScore(root.items, entry, query)
  }

  function displayRow(entry, detail, score, section) {
    return MenuModel.displayRow(root.items, root.itemOrder, root.checkedResults, entry, detail, score, section)
  }

  function rebuildDmenuDisplay() {
    displayModel.clear()
    root.shownRows = null
    root.searchDivider = false

    if (root.mode === "input") {
      layoutSerial += 1
      return
    }

    var query = root.filterText.trim().toLowerCase()
    var options = root.dmenuOptions
    var batch = []
    for (var i = 0; i < options.length; i++) {
      // An option is "<label>", "<glyph>\t<label>", or
      // "<glyph>\t<label>\t<subtext>". The glyph never comes back with the
      // selection; the subtext renders under the label, filters alongside it,
      // and returns with the selection as a stable key for same-named rows.
      var parts = String(options[i] || "").split("\t")
      var icon = parts.length > 1 ? parts.shift() : ""
      var label = parts.shift() || ""
      var detail = parts.join("\t")
      if (query && label.toLowerCase().indexOf(query) < 0
          && detail.toLowerCase().indexOf(query) < 0) continue
      batch.push({
        itemId: "dmenu." + i,
        kind: "dmenu",
        icon: icon,
        iconFont: "",
        appIcon: "",
        appId: "",
        label: label,
        target: "",
        detail: detail,
        path: "",
        childCount: 0,
        action: "",
        provider: "",
        score: i,
        section: ""
      })
    }
    if (batch.length > 0) displayModel.append(batch)

    layoutSerial += 1

    if (displayModel.count === 0) selectedIndex = 0
    else if (selectedIndex >= displayModel.count) selectedIndex = displayModel.count - 1
    else if (selectedIndex < 0) selectedIndex = 0
    root.updateNoMatches()

    Qt.callLater(function() {
      if (displayModel.count > 0) root.revealCursor()
    })
  }

  readonly property int searchRowLimit: 60
  // How many rows matched before the cap; the footer counts these.
  property int resultTotal: 0
  readonly property int shownTotal: root.dmenuActive ? displayModel.count : Math.max(displayModel.count, root.resultTotal)
  function sameRow(cur, row) {
    for (var key in row) {
      var a = row[key], b = cur[key]
      if (a !== null && typeof a === "object") { if (JSON.stringify(a) !== JSON.stringify(b)) return false }
      else if (a !== b && !(a === undefined && b === "")) return false
    }
    return true
  }
  // The plain rows last written into displayModel, index for index (null
  // when the model was filled another way). Comparing against these skips a
  // model get() (a wrapper object and a property read per role) for each row.
  property var shownRows: null
  // true / false when the last written row answers it; null when only the
  // model can (a missing value or an object, which the model converts).
  function sameShown(prev, row) {
    for (var key in row) {
      var a = row[key], b = prev[key]
      if (a === undefined || b === undefined || (a !== null && typeof a === "object")) return null
      if (a !== b) return false
    }
    return true
  }
  // Updates the list in place: rows that changed are rewritten, the tail is
  // trimmed or appended. Delegates are reused instead of all being destroyed
  // and recreated on every keystroke. Returns whether anything changed.
  function syncRows(rows) {
    var changed = false
    var n = Math.min(rows.length, displayModel.count)
    var shown = root.shownRows
    if (!shown || shown.length !== displayModel.count) shown = null
    for (var i = 0; i < n; i++) {
      var same = shown ? root.sameShown(shown[i], rows[i]) : null
      if (same === null) same = root.sameRow(displayModel.get(i), rows[i])
      if (!same) { displayModel.set(i, rows[i]); changed = true }
    }
    if (displayModel.count > rows.length) { displayModel.remove(rows.length, displayModel.count - rows.length); changed = true }
    // One insert for the whole tail: each append is a count change, and every
    // count change re-ran the card-height binding over all rows (O(n²) a keystroke).
    if (rows.length > n) { displayModel.append(n === 0 ? rows : rows.slice(n)); changed = true }
    root.shownRows = rows
    return changed
  }

  function rebuildDisplay() {
    if (root.dmenuActive) {
      root.rebuildDmenuDisplay()
      return
    }

    if (!root.rowsLoaded) { root.resultTotal = 0; displayModel.clear(); root.shownRows = null; return }

    var active = root.item(root.activeMenu) ? root.activeMenu : "root"
    root.activeMenu = active
    var rows = []
    var query = root.filterText.trim()
    root.searchDivider = false
    var fileQuery = root.fileQueryFor(query, active)
    root.requestFileSearch(fileQuery)
    root.requestConvert(active === "root" && !root.askAboutContext ? query : "")

    var keywordSearch = active === "root" ? root.searchFor() : null
    if (root.askAboutContext) {
      rows = [root.askAboutRow(query)]
    } else if (keywordSearch && !keywordSearch.target) {
      // "yt " -- the site is chosen, the query not typed yet.
      rows = [keywordSearch]
    } else if (root.filesOnly(query)) {
      rows = root.fileRows(fileQuery, root.fileOnlyLimit)
    } else if (active === "clipboard") {
      rows = root.clipRows(query)
    } else if (query) {
      var currentRows = []
      var drilldownRows = []
      var used = Recents.scoreMap(root.recents, Date.now())
      var nickKey = root.nicknames[query.toLowerCase()] || ""

      // The same tests as root.matchesQuery / fuzzyScore / searchScore /
      // displayRow, called straight on MenuModel with the maps read once:
      // each root.* read in this loop is a property lookup, ~10 per entry.
      var items = root.items, order = root.itemOrder
      var whenResults = root.whenResults, checkedResults = root.checkedResults
      for (var i = 0; i < order.length; i++) {
        var entry = items[order[i]] || null
        if (!entry || entry.id === "root") continue
        if (!MenuModel.isDescendantOf(items, entry.id, active)) continue
        var nick = nickKey !== "" && root.entryKey(entry) === nickKey && MenuModel.isVisible(items, order, whenResults, entry)
        var fuzzy = -1
        if (!nick && !(MenuModel.matchesQuery(entry, query, true) && MenuModel.isVisible(items, order, whenResults, entry))) {
          // Visibility costs more than the score, so it is asked only of hits.
          var fz = MenuModel.fuzzyScore(items, entry, query, true)
          fuzzy = fz >= 0 && MenuModel.isVisible(items, order, whenResults, entry) ? fz : -1
          if (fuzzy < 0) continue
        }

        var detail = MenuModel.parentPathFor(items, entry.id)
        var plain = !nick && fuzzy < 0 ? MenuModel.searchScore(items, entry, query) : null
        var row = MenuModel.displayRow(items, order, checkedResults, entry, detail, nick ? -1000000000 : fuzzy >= 0 ? fuzzy : plain)
        if (!nick) row.score -= Recents.boost(used[Recents.keyFor(row)])
        // Something used before joins the top group even from a deeper menu,
        // so a frequent app outranks a menu entry it merely shares letters with.
        // Abbreviation and typo hits never join the top group: they sort under
        // every real match, wherever the entry lives.
        if (fuzzy < 0 && (entry.parent === active || row.score < (plain !== null ? plain : MenuModel.searchScore(items, entry, query)))) currentRows.push(row)
        else drilldownRows.push(row)
      }

      var searchSort = function(a, b) {
        if (a.score !== b.score) return a.score - b.score
        return a.path.localeCompare(b.path)
      }

      currentRows.sort(searchSort)
      drilldownRows.sort(searchSort)
      root.searchDivider = currentRows.length > 0 && drilldownRows.length > 0
      if (root.searchDivider) {
        for (var d = 0; d < drilldownRows.length; d++) drilldownRows[d].section = "drilldown"
      }
      // A window named by its title goes on top (Raycast's Switch Windows):
      // Enter jumps to it. Typing only the app's name means the app, so Enter
      // opens it and its windows follow right under the top match.
      var windows = active === "root" ? root.windowRows(query) : []
      if (windows.length > 0) {
        for (var c = 0; c < currentRows.length; c++) if (!currentRows[c].section) currentRows[c].section = "matches"
        if (!root.searchDivider) for (var d2 = 0; d2 < drilldownRows.length; d2++) drilldownRows[d2].section = "matches"
      }
      var hint = active === "root" && !keywordSearch ? root.keywordHintRow(query) : null
      // A nickname is a promise: its row comes before everything else.
      var nickRows = []
      var pullNick = function(list) {
        for (var n = list.length - 1; n >= 0; n--) if (list[n].score <= -1000000) { list[n].section = ""; nickRows.unshift(list.splice(n, 1)[0]) }
      }
      if (nickKey) { pullNick(currentRows); pullNick(drilldownRows) }
      var titleWindows = windows.filter(function(w) { return w.byTitle })
      var appWindows = windows.filter(function(w) { return !w.byTitle })
      var anchor = currentRows.length > 0 ? currentRows : drilldownRows
      if (anchor.length === 0) { titleWindows = windows; appWindows = [] }
      var lead = nickRows.concat(root.instantRows(query), titleWindows)
      if (appWindows.length > 0) {
        var top = anchor.shift()
        top.section = lead.length > 0 ? "matches" : ""
        lead = lead.concat([top], appWindows)
      }
      rows = lead.concat(currentRows, hint ? [hint] : [], active === "root" ? root.chatRows(query) : [], drilldownRows)
      var files = fileQuery ? root.fileRows(fileQuery, root.fileMixedLimit) : []
      if (rows.length > 0 && files.length > 0) {
        for (var f = 0; f < files.length; f++) files[f].section = "files"
      }
      // Nothing else matched: files, then asking Claude or the web.
      if (rows.length === 0) files.push(root.askRow(query), root.webRow(query))
      rows = rows.concat(files)
    } else {
      var recentRows = active === "root" ? root.recentRows() : []
      var menuItems = root.items, menuOrder = root.itemOrder
      var menuWhen = root.whenResults, menuChecked = root.checkedResults
      var menuSection = recentRows.length > 0 ? "all" : ""
      for (var j = 0; j < menuOrder.length; j++) {
        var child = menuItems[menuOrder[j]] || null
        if (!child || child.parent !== active) continue
        if (!MenuModel.isVisible(menuItems, menuOrder, menuWhen, child)) continue
        rows.push(MenuModel.displayRow(menuItems, menuOrder, menuChecked, child, child.description, child.order, menuSection))
      }

      // DesktopEntries can reorder its values when an application starts.
      // Keep the Apps menu alphabetical independently of provider refreshes.
      if (active === "apps") {
        rows.sort(function(a, b) {
          var aLabel = String(a.label || "").toLowerCase()
          var bLabel = String(b.label || "").toLowerCase()
          if (aLabel < bLabel) return -1
          if (aLabel > bLabel) return 1
          var aId = String(a.itemId || "")
          var bId = String(b.itemId || "")
          if (aId < bId) return -1
          if (aId > bId) return 1
          return 0
        })
      }
      rows = recentRows.concat(rows)
    }

    // Reopening the same menu keeps its rows (and delegates) instead of
    // recreating them; only a real change rebuilds the list.
    // A search shows its best rows; nobody scrolls past a few dozen, and every
    // extra row costs list-model work on each keystroke.
    root.resultTotal = rows.length
    if (query && rows.length > root.searchRowLimit) rows = rows.slice(0, root.searchRowLimit)
    if (root.filesOnly(query)) for (var pf = 0; pf < Math.min(rows.length, 6); pf++) root.prefetchPreview(rows[pf].target)
    if (root.syncRows(rows)) layoutSerial += 1

    if (displayModel.count === 0) selectedIndex = 0
    else if (selectedIndex >= displayModel.count) selectedIndex = displayModel.count - 1
    else if (selectedIndex < 0) selectedIndex = 0
    root.updateNoMatches()

    Qt.callLater(function() {
      if (displayModel.count > 0) root.revealCursor()
    })
  }

  // Spotlight-style instant answers that sit above the search matches:
  //   "…?"         → ask the default coding agent (Claude) the question
  //   math         → calculator; Enter copies the result
  // Elide works on one line only: on text with line breaks Qt ignores it and
  // draws every line, spilling over the rows and band around it. Pasted pages,
  // chat questions and titles can carry breaks, so every single-line label
  // shows them folded to spaces; the row keeps the original for its action.
  function oneLine(text) {
    return String(text === undefined || text === null ? "" : text).replace(/\s*[\r\n\u2028\u2029]+\s*/g, " ")
  }

  function instantRow(kind, icon, label, detail, action) {
    return {
      itemId: "instant." + kind, kind: kind, icon: icon, iconFont: "",
      appIcon: "", appId: "", label: label, target: "", detail: detail,
      path: "", childCount: 0, action: action, provider: "", score: -1, section: ""
    }
  }

  function askRow(query) {
    return root.instantRow("ask", "󰚩", "Ask Claude", "answers right here",
      "omarchy-agent-prompt " + Util.shellQuote(query))
  }

  function webRow(query) {
    var row = root.instantRow("web", "󰖟", "Search the web", "“" + query + "”", "")
    row.target = query
    return row
  }

  // ------------------------------------------------------ quick web searches
  //
  // A keyword, a space, then the query ("yt lofi beats") searches that site.
  // Built-ins live in searches.jsonc next to this file; the user's own, and
  // overrides by keyword, in launcher-searches.jsonc (made on first run).
  readonly property string userSearchesPath: Quickshell.env("THOMAS_LAUNCHER_SEARCHES")
    || (Quickshell.env("HOME") + "/.config/omarchy/extensions/launcher-searches.jsonc")
  property var defaultSearches: []
  property var userSearches: []
  readonly property var searchKeywords: {
    var map = ({})
    var add = function(list) {
      for (var i = 0; i < list.length; i++) {
        var s = list[i]
        if (!s || !s.keyword) continue
        var keys = [s.keyword].concat(Array.isArray(s.aliases) ? s.aliases : [])
        for (var k = 0; k < keys.length; k++) {
          var key = String(keys[k]).toLowerCase()
          if (s.disabled || !s.url) delete map[key]
          else map[key] = { keyword: String(s.keyword), name: String(s.name || s.keyword), icon: String(s.icon || "󰖟"), url: String(s.url) }
        }
      }
    }
    add(root.defaultSearches)
    add(root.userSearches)
    return map
  }
  function parseSearches(raw) {
    try {
      var d = JSON.parse(root.stripJsonc(raw))
      return Array.isArray(d) ? d : (d && Array.isArray(d.searches) ? d.searches : [])
    } catch (e) {
      console.warn("launcher: can't read searches:", e)
      return []
    }
  }
  readonly property string userSearchesTemplate: '// Your quick web searches for the launcher: type the keyword, a space, then\n'
    + '// the query. %s is replaced by the query. Reusing a built-in keyword replaces\n'
    + '// it, and "disabled": true hides one. Keep comments on their own lines.\n'
    + '//\n'
    + '// Built-ins: ' + root.builtinKeywords() + '\n'
    + '{\n  "searches": [\n'
    + '    // { "keyword": "rt", "name": "Rotten Tomatoes", "icon": "󰿎", "url": "https://www.rottentomatoes.com/search?search=%s" },\n'
    + '    // { "keyword": "db", "disabled": true }\n'
    + '  ]\n}\n'
  function builtinKeywords() {
    return root.defaultSearches.map(function(s) { return s.keyword + " (" + s.name + ")" }).join(", ")
  }
  function ensureUserSearches(thenEdit) {
    root.execArgs(["bash", "-c", 'mkdir -p "$(dirname "$1")" && { [ -e "$1" ] || printf "%s" "$2" > "$1"; }' + (thenEdit ? ' && exec omarchy-launch-editor "$1"' : ''),
      "_", root.userSearchesPath, root.userSearchesTemplate])
    // A file that did not exist has no watch yet: load it once it does.
    if (root.userSearchesMissing) userSearchesSeeded.restart()
  }
  Timer { id: userSearchesSeeded; interval: 600; onTriggered: userSearchesFile.reload() }
  function siteOf(url) {
    var m = /^[a-z]+:\/\/(?:www\.)?([^\/?#]+)/i.exec(url)
    return m ? m[1] : url
  }
  // The search row for "keyword query", or null. Reads the untrimmed text so
  // "yt " (keyword and a space, nothing yet) already shows which site it is.
  function searchFor() {
    var raw = root.filterText.replace(/^\s+/, "")
    var sp = raw.search(/\s/)
    if (sp <= 0) return null
    var s = root.searchKeywords[raw.slice(0, sp).toLowerCase()]
    if (!s) return null
    var q = raw.slice(sp + 1).trim()
    var site = root.siteOf(s.url)
    var row = root.instantRow("search", s.icon, q ? q : "Search " + s.name, q ? "Search " + s.name + " · " + site : "type your search · ↵ opens " + site, "")
    row.itemId = "search." + s.keyword
    row.target = q
    row.action = q ? s.url.replace(/%s/g, encodeURIComponent(q)) : s.url.replace(/^([a-z]+:\/\/[^\/?#]+).*$/i, "$1")
    return row
  }
  // Typing just a keyword ("yt") offers its search below the matches; Enter
  // fills in "yt " so the query can follow.
  function keywordHintRow(query) {
    var s = root.searchKeywords[query.toLowerCase()]
    if (!s || /\s/.test(query)) return null
    var row = root.instantRow("search", s.icon, "Search " + s.name + "…", s.keyword + " + space · " + root.siteOf(s.url), "")
    row.itemId = "search." + s.keyword
    row.target = ""
    row.action = "fill:" + s.keyword + " "
    return row
  }
  function runSearch(row) {
    if (String(row.action).indexOf("fill:") === 0) {
      queryInput.text = String(row.action).slice(5)
      return
    }
    root.leave()
    root.execArgs(["xdg-open", row.action])
  }
  FileView {
    id: defaultSearchesFile
    path: root.pluginDir + "/searches.jsonc"
    watchChanges: true
    printErrors: false
    onLoaded: {
      root.defaultSearches = root.parseSearches(text())
      if (root.userSearchesMissing) root.ensureUserSearches(false)
    }
    onFileChanged: reload()
  }
  // The user's file is made once, with the built-in keywords listed in it.
  property bool userSearchesMissing: false
  FileView {
    id: userSearchesFile
    path: root.userSearchesPath
    watchChanges: true
    printErrors: false
    onLoaded: { root.userSearchesMissing = false; root.userSearches = root.parseSearches(text()) }
    onLoadFailed: {
      root.userSearches = []
      root.userSearchesMissing = true
      if (root.defaultSearches.length) root.ensureUserSearches(false)
    }
    onFileChanged: reload()
  }
  onSearchKeywordsChanged: if (root.opened && !root.answerOpen) root.rebuildDisplay()

  // ---------------------------------------------------------- open windows
  property var appsByKey: ({})
  // Rebuilt on first use after the entries change, never per DesktopEntries
  // emission: Quickshell re-emits the whole list on every save into $HOME
  // (~/.claude.json every few seconds with agents running), launcher closed or not.
  property bool appsByKeyStale: true
  function rebuildWindowApps() {
    root.appsByKeyStale = false
    var map = ({})
    var entries = DesktopEntries.applications.values || []
    for (var i = 0; i < entries.length; i++) {
      var e = entries[i]
      if (!e) continue
      var keys = [e.startupClass, e.id, e.name]
      for (var k = 0; k < keys.length; k++) {
        var key = String(keys[k] || "").toLowerCase()
        if (key && !map[key]) map[key] = { icon: e.icon || "", name: e.name || "" }
      }
    }
    root.appsByKey = map
  }
  Connections {
    target: DesktopEntries.applications
    function onValuesChanged() { root.appsByKeyStale = true }
  }

  function windowApp(cls) {
    if (root.appsByKeyStale) root.rebuildWindowApps()
    var c = String(cls || "").toLowerCase()
    // Agent terminals (same art as the Alt+Tab switcher).
    var assets = "file://" + root.omarchyPath + "/shell/plugins/agents/assets/"
    if (c === "org.omarchy.claude" || c === "org.omarchy.agent") return { icon: assets + "claude.svg", name: "Claude" }
    if (c === "org.omarchy.codex") return { icon: assets + "codex-light.svg", name: "Codex" }
    return root.appsByKey[c] || root.appsByKey[c.split(".").pop()] || { icon: c, name: cls }
  }

  // Each query word must start a word of the window's app name, class or title.
  function windowRows(query) {
    if (query.length < 2) return []
    if (root.appsByKeyStale || Object.keys(root.appsByKey).length === 0) root.rebuildWindowApps()
    var terms = query.toLowerCase().split(/\s+/).filter(function(t) { return t })
    var list = Hyprland.toplevels.values || []
    var rows = []
    for (var i = 0; i < list.length && rows.length < 3; i++) {
      var w = list[i]
      var ipc = w.lastIpcObject || {}
      var cls = String(ipc["class"] || "")
      var ws = w.workspace ? String(w.workspace.name) : ""
      if (!cls || ws.indexOf("special") === 0) continue
      var app = root.windowApp(cls)
      var title = String(w.title || "").replace(/^[\u2000-\u2bff\s]+/, "")   // spinner/status glyphs agents put first
      var appWords = (app.name + " " + cls).toLowerCase().split(/[^a-z0-9]+/)
      var titleWords = title.toLowerCase().split(/[^a-z0-9]+/)
      var starts = function(list, t) { return list.some(function(word) { return word.indexOf(t) === 0 }) }
      var ok = terms.every(function(t) { return starts(appWords, t) || starts(titleWords, t) })
      if (!ok) continue
      var row = root.instantRow("window", "", title || app.name, (app.name || cls) + (ws ? " · workspace " + ws : ""), "")
      // Titles usually end in the app's name ("report - Chromium"), so only a
      // word the app's name doesn't also start counts as naming this window.
      row.byTitle = terms.some(function(t) { return starts(titleWords, t) && !starts(appWords, t) })
      row.itemId = "window." + w.address
      row.target = String(w.address)
      row.appIcon = app.icon || cls.toLowerCase()
      row.section = "windows"
      rows.push(row)
    }
    return rows
  }

  function focusWindow(address) {
    root.leave()
    var addr = String(address).indexOf("0x") === 0 ? String(address) : "0x" + address
    root.execArgs(["hyprctl", "dispatch", 'function() hl.dispatch(hl.dsp.focus({ window = "address:' + addr + '" })) end'])
  }

  function instantRows(query) {
    var rows = []
    var search = root.activeMenu === "root" ? root.searchFor() : null
    if (search) return [search]
    if (/\?$/.test(query) && query.replace(/\?+$/, "").trim().length > 0) {
      rows.push(root.askRow(query))
      return rows
    }
    var calc = Calc.evaluate(query)
    if (!calc && root.convertResult && root.looksLikeConversion(query)) rows.push(root.convertRow())
    if (calc) {
      rows.push(root.instantRow("calc", "󰃬", calc.display, calc.expression + "  =",
        "printf %s " + Util.shellQuote(calc.copy) + " | wl-copy && notify-send -t 2000 'Copied' " + Util.shellQuote(calc.copy)))
    }
    return rows
  }

  // -------------------------------------------------------------- file search
  //
  // Typing searches $HOME with fd (see FileSearch.js): the best few matches
  // sit in a Files section under everything else. A leading "/" searches
  // files only. Enter opens with xdg-open, Ctrl+Enter shows it in Nautilus.
  property int fileMixedLimit: 5
  property int fileOnlyLimit: 40
  property var fileEntries: []
  property string fileWantedQuery: ""
  // The query fileEntries answer, and the folder when the helper read one
  // ("~/x/y/" lists that folder, like a file picker's path box).
  property string fileEntriesQuery: ""
  property string fileListingDir: ""

  function filesOnly(query) {
    return !root.dmenuActive && query.charAt(0) === "/"
  }

  // What to hand fd for this query, or "" when files have no place here:
  // inside a submenu, on a question for Claude, or on a sum.
  function fileQueryFor(query, active) {
    // "/home/thomas/x/" or "/Work/x/" in the files-only view is a path: keep its
    // leading "/" so the helper can read that folder; "/rec" stays a name.
    if (root.filesOnly(query)) return query.slice(1).indexOf("/") >= 0 ? query : query.slice(1).trim()
    if (active !== "root" || query.length < 2) return ""
    if (/\?$/.test(query) || Calc.evaluate(query) || root.searchFor()) return ""
    // A conversion with a number ("100 aud in hkd") or a clock question is not a file.
    if (/^(time|now)\s/i.test(query) || (/\d/.test(query) && root.looksLikeConversion(query))) return ""
    return query
  }

  function requestFileSearch(text) {
    if (text === root.fileWantedQuery) return
    root.fileWantedQuery = text
    if (text) fileSearchDelay.restart()
  }

  // The resident helper answers in a few ms from its in-memory index of
  // $HOME; fd (one process per search) is the fallback if it is missing.
  property int fileSeq: 0
  property var fileIncoming: []
  property string fileIncomingDir: ""
  property string fileSentQuery: ""
  Process {
    id: fileHelper
    running: true
    stdinEnabled: true
    command: ["nice", "-n", "10", root.helperPath, "serve"]
    stdout: SplitParser {
      onRead: function(line) {
        var tab = line.indexOf("\t")
        var seq = Number(line.slice(0, tab))
        var rest = line.slice(tab + 1)
        if (rest.indexOf("CALC\t") === 0) { root.convertReply(seq, rest.slice(5)); return }
        if (rest.indexOf("PREVIEW\t") === 0) { root.previewReply(seq, rest.slice(8)); return }
        if (seq !== root.fileSeq) return
        if (rest.indexOf("DIR\t") === 0) { root.fileIncomingDir = rest.slice(4); return }
        if (rest !== "END") { root.fileIncoming.push(rest); return }
        root.fileEntries = root.fileIncoming.map(FileSearch.parseLine).filter(function(e) { return e })
        root.fileEntriesQuery = root.fileSentQuery
        root.fileListingDir = root.fileIncomingDir
        root.fileIncoming = []
        root.fileIncomingDir = ""
        if (root.opened && !root.answerOpen) root.rebuildDisplay()
      }
    }
  }

  // ------------------------------------------------------------ conversions
  //
  // "100 aud in hkd", "9am perth in hong kong", "time in tokyo", "5 km in mi":
  // parsed and converted by the helper (convert.rs) in microseconds; rates are
  // cached for a day. The last answer stays up until the next one lands, so
  // the row never blinks while typing.
  property int convertSeq: 0
  property string convertQuery: ""
  property var convertResult: null      // { kind, display, copy, detail }
  function looksLikeConversion(q) {
    return /^(time|now)\s/i.test(q) || /\s(in|to|as)\s/i.test(q)
  }
  function requestConvert(query) {
    if (query === root.convertQuery) return
    root.convertQuery = query
    if (!query || !root.looksLikeConversion(query) || !fileHelper.running) { root.convertResult = null; return }
    root.convertSeq += 1
    fileHelper.write("calc\t" + root.convertSeq + "\t" + query.replace(/[\t\n]/g, " ") + "\n")
  }
  function convertReply(seq, json) {
    if (seq !== root.convertSeq) return
    var r = null
    try { r = json ? JSON.parse(json) : null } catch (e) { r = null }
    root.convertResult = r
    if (root.opened && !root.answerOpen) root.rebuildDisplay()
  }
  function convertRow() {
    var r = root.convertResult
    var icons = { currency: "󰇁", time: "󰥔", unit: "󰑭" }
    return root.instantRow("calc", icons[r.kind] || "󰃬", r.display, r.detail,
      "printf %s " + Util.shellQuote(r.copy) + " | wl-copy && notify-send -t 2000 'Copied' " + Util.shellQuote(r.copy))
  }

  function startFileSearch() {
    if (!root.fileWantedQuery) return
    if (fileHelper.running) {
      root.fileSeq += 1
      root.fileIncoming = []
      root.fileIncomingDir = ""
      root.fileSentQuery = root.fileWantedQuery
      fileHelper.write("files\t" + root.fileSeq + "\t" + root.fileWantedQuery.replace(/[\t\n]/g, " ") + "\n")
      return
    }
    // A search already running restarts from onExited with the newest query.
    if (fileProc.running) return
    fileProc.query = root.fileWantedQuery
    fileProc.collected = ""
    fileProc.command = FileSearch.command(fileProc.query)
    fileProc.running = true
  }

  // The helper ranks (see files.rs); when its answer is for this exact text,
  // its order and tiers are used as they are. While a newer answer is on its
  // way, the last one is re-ranked here against the current text, so results
  // narrow as you type instead of flickering away.
  //
  // `limit` is the mixed view's few; it never hides what the query asks for:
  // a folder listing shows the whole folder, a path or a name with an
  // extension can only mean a file (full list), and exact name matches are
  // always shown.
  function fileRows(text, limit) {
    if (!text) return []
    var home = Quickshell.env("HOME")
    var fresh = text === root.fileEntriesQuery
    var listing = fresh && root.fileListingDir !== ""
    // Inside a match tier, files opened often and lately come first; a folder
    // listing keeps its folders-then-name order.
    var used = listing ? {} : Recents.scoreMap(root.recents, Date.now())
    var source = fresh ? root.fileEntries : FileSearch.rank(root.fileEntries, text)
    var ranked = source.map(function(e, i) {
      var tier = fresh && e.tier !== null ? e.tier : FileSearch.tier(e.name, text, e.path)
      return { e: e, i: i, tier: tier, use: used["file:" + e.path] || 0 }
    }).sort(function(a, b) {
      if (a.tier !== b.tier) return a.tier - b.tier
      if (a.use !== b.use) return b.use - a.use
      return a.i - b.i
    })
    var cap = limit
    if (listing) cap = ranked.length
    else if (FileSearch.isPath(text) || /\.[A-Za-z0-9]{1,8}$/.test(text.trim())) cap = Math.max(limit, root.fileOnlyLimit)
    else while (cap < ranked.length && cap < root.fileOnlyLimit && ranked[cap].tier <= 1) cap++
    return ranked.slice(0, cap).map(function(d) {
      var e = d.e
      var row = root.instantRow("file", FileSearch.icon(e), e.name, FileSearch.location(e.path, home), "")
      row.itemId = "file." + e.path
      row.target = e.path
      return row
    })
  }

  function openFile(path, reveal) {
    if (!path) return
    applySerial = requestSerial
    opened = false
    filterText = ""
    root.execArgs(reveal ? ["nautilus", "--select", path] : ["xdg-open", path])
  }

  Timer {
    id: fileSearchDelay
    interval: fileHelper.running ? 0 : 60
    onTriggered: root.startFileSearch()
  }

  Process {
    id: fileProc
    property string query: ""
    property string collected: ""
    stdout: SplitParser {
      onRead: function(data) { fileProc.collected += data + "\n" }
    }
    onExited: {
      root.fileEntries = fileProc.collected.split("\n").map(FileSearch.parseLine).filter(function(e) { return e })
      root.fileEntriesQuery = ""   // fd's hits are re-ranked here (FileSearch.rank)
      root.fileListingDir = ""
      if (root.fileWantedQuery && root.fileWantedQuery !== fileProc.query) root.startFileSearch()
      if (root.opened && !root.answerOpen) root.rebuildDisplay()
    }
  }

  // ------------------------------------------------------------ inline Claude
  //
  // Questions run headless (`claude -p`, stream-json) and the answer streams
  // into the card. Typing while an answer is shown asks a follow-up in the
  // same session (--resume). Ctrl+Enter hands the session to a terminal.
  property bool answerOpen: false
  property string askState: ""        // "running" | "done" | "error"
  property string askStatus: ""
  property string askSessionId: ""
  property bool askNeedsBreak: false
  property bool askFollowTail: true
  // Empty = Claude Code's default model. e.g. "sonnet" or "haiku" for speed.
  property string askModel: "sonnet"
  property string askEffort: "medium"
  readonly property string askSystemPrompt: "You are answering inside a small Spotlight-style launcher popup on the user's Omarchy (Arch Linux + Hyprland) desktop. Be concise and direct: lead with the answer, keep it short. Format with Markdown: short paragraphs, bullet lists, `inline code` for commands/paths/flags, fenced code blocks for anything to run, **bold** for key terms. You may colour a few key words with {red}…{/red}, {orange}…{/orange}, {yellow}…{/yellow}, {green}…{/green}, {cyan}…{/cyan}, {blue}…{/blue}, {magenta}…{/magenta} (e.g. red for warnings or destructive commands, green for the recommended option); use them sparingly and never inside code. Name the language on fenced code blocks (```bash). When it helps, end with a link or two to authoritative docs as Markdown links (prefer the Arch Wiki, man pages, or official docs). Use web search when the question needs current information."
  ListModel { id: askTurns }
  // Answers read in a proportional font like Spotlight/Raycast; code stays mono.
  property string answerFont: "Noto Sans"
  function opaqueMix(base, over, amount) {
    return Qt.rgba(base.r * (1 - amount) + over.r * amount, base.g * (1 - amount) + over.g * amount,
      base.b * (1 - amount) + over.b * amount, 1).toString()
  }
  property var themePalette: ({})
  FileView {
    path: Quickshell.env("HOME") + "/.local/state/omarchy/current/theme/colors.toml"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: {
      var out = ({})
      var lines = text().split("\n")
      for (var i = 0; i < lines.length; i++) {
        var m = /^\s*([a-z_]+)\s*=\s*"(#[0-9a-fA-F]{6})"/.exec(lines[i])
        if (m) out[m[1]] = m[2]
      }
      root.themePalette = out
    }
  }
  readonly property var answerColors: ({
    palette: {
      red: root.themePalette.red, orange: root.themePalette.orange, yellow: root.themePalette.yellow,
      green: root.themePalette.green, cyan: root.themePalette.cyan,
      blue: root.themePalette.blue || root.themePalette.accent,
      magenta: root.themePalette.magenta, muted: root.themePalette.light_foreground
    },
    codeBg: opaqueMix(root.background, root.foreground, 0.1),
    codeFg: Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 1).toString(),
    accent: Qt.rgba(root.selectedText.r, root.selectedText.g, root.selectedText.b, 1).toString(),
    muted: opaqueMix(root.background, root.foreground, 0.6),
    mono: root.fontFamily
  })

  function startAsk(question, context, instruction) {
    question = String(question || "").trim()
    if (!question || askProc.running) return
    // "Ask about it…" on the clipboard: the typed question carries it along.
    if (!context && root.askAboutContext) {
      context = root.askAboutContext
      instruction = question
      question = question + "  · about " + root.contextName(context)
    }
    root.askAboutContext = null
    var resume = root.answerOpen && root.askSessionId ? root.askSessionId : ""
    if (!root.answerOpen) { askTurns.clear(); root.askSessionId = "" }

    askTurns.append({ question: question, answer: "" })
    root.answerOpen = true
    root.askState = "running"
    root.askStatus = "Thinking…"
    root.askNeedsBreak = false
    root.askFollowTail = true
    root.filterText = ""
    panel.freezeCardTop()

    var args = ["bash", "-lc", 'cd "$HOME/Work" 2>/dev/null || cd "$HOME"; exec claude "$@"', "claude-ask",
      "-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages",
      "--strict-mcp-config",
      "--tools", "WebSearch", "WebFetch"].concat(context && context.image ? ["Read"] : [], [
      "--allowedTools", "WebSearch", "WebFetch"], context && context.image ? ["Read"] : [], [
      "--append-system-prompt", root.askSystemPrompt])
    if (resume) args = args.concat(["--resume", resume])
    if (root.askModel) args = args.concat(["--model", root.askModel])
    if (root.askEffort) args = args.concat(["--effort", root.askEffort])
    askProc.stderrText = ""
    askProc.command = args.concat(["--", root.contextPrompt(instruction || question, context)])
    askProc.running = true
    Qt.callLater(function() { queryInput.forceActiveFocus() })
  }

  function appendAnswer(text) {
    var last = askTurns.count - 1
    if (last < 0) return
    var current = askTurns.get(last).answer
    if (root.askNeedsBreak && current) text = "\n\n" + text
    root.askNeedsBreak = false
    askTurns.setProperty(last, "answer", current + text)
    root.askStatus = "Writing…"
  }

  function handleAskLine(line) {
    var msg
    try { msg = JSON.parse(line) } catch (e) { return }
    if (msg.session_id) root.askSessionId = msg.session_id
    if (msg.type === "stream_event" && msg.event && !msg.parent_tool_use_id) {
      var ev = msg.event
      if (ev.type === "content_block_delta" && ev.delta && ev.delta.type === "text_delta") {
        root.appendAnswer(ev.delta.text || "")
      } else if (ev.type === "content_block_start" && ev.content_block && ev.content_block.type === "tool_use") {
        var name = ev.content_block.name
        root.askStatus = name === "WebSearch" ? "Searching the web…" : name === "WebFetch" ? "Reading a page…" : "Working…"
        root.askNeedsBreak = true
      } else if (ev.type === "content_block_start" && ev.content_block && ev.content_block.type === "thinking") {
        root.askStatus = "Thinking…"
      }
    } else if (msg.type === "result") {
      if (msg.is_error) {
        root.askState = "error"
        root.askStatus = "Error: " + String(msg.result || msg.subtype || "unknown")
      } else {
        // Fall back to the final text if nothing streamed (older CLIs).
        var last = askTurns.count - 1
        if (last >= 0 && !askTurns.get(last).answer && msg.result) askTurns.setProperty(last, "answer", String(msg.result))
        root.askState = "done"
        root.askStatus = "Done"
      }
    }
  }

  function stopAsk() {
    if (askProc.running) askProc.running = false
  }

  function closeAnswer() {
    root.stopAsk()
    root.answerOpen = false
    root.askState = ""
    root.filterText = ""
    root.selectedIndex = 0
    root.rebuildDisplay()
  }

  function lastAnswer() {
    return askTurns.count > 0 ? askTurns.get(askTurns.count - 1).answer : ""
  }

  function copyText(text, message) {
    if (!text) return
    root.execArgs(["bash", "-c", 'printf %s "$1" | wl-copy && notify-send -t 1500 "$2"', "_", text, message || "Copied"])
  }

  function copyAnswer() {
    root.copyText(root.lastAnswer(), "Copied Claude's answer")
  }

  // ------------------------------------------------------- remembered state
  //
  // Saved to ~/.local/state/omarchy/thomas-launcher.json so the last search,
  // the open conversation and past chats survive shell restarts.
  property string lastQuery: ""
  property bool restoreAnswer: false
  property var askHistory: []          // [{ id, title, turns: [{question, answer}], time }]
  readonly property int askHistoryLimit: 40
  property bool stateLoaded: false
  // Where the card was dragged to, as an offset from its usual spot.
  property int dragOffsetX: 0
  property int dragOffsetY: 0

  function turnsArray() {
    var out = []
    for (var i = 0; i < askTurns.count; i++) {
      var t = askTurns.get(i)
      out.push({ question: t.question, answer: t.answer })
    }
    return out
  }

  function loadTurns(turns) {
    askTurns.clear()
    for (var i = 0; i < (turns || []).length; i++)
      askTurns.append({ question: String(turns[i].question || ""), answer: String(turns[i].answer || "") })
  }

  function saveState() {
    if (!root.stateLoaded) return
    var text = JSON.stringify({
      version: 1,
      lastQuery: root.lastQuery,
      restoreAnswer: root.restoreAnswer,
      sessionId: root.askSessionId,
      turns: root.turnsArray(),
      history: root.askHistory,
      recents: root.recents,
      backdrop: root.backdropChoice,
      petals: root.petalMode,
      nicknames: root.nicknames,
      position: { x: root.dragOffsetX, y: root.dragOffsetY }
    }) + "\n"
    // Every close saves; most closes change nothing, so skip the rewrite.
    if (text === root.savedStateText) return
    root.savedStateText = text
    stateFile.setText(text)
  }
  property string savedStateText: ""

  function loadState(raw) {
    var st = ({})
    try { st = JSON.parse(raw || "{}") || ({}) } catch (e) { st = ({}) }
    root.lastQuery = String(st.lastQuery || "")
    root.askHistory = Array.isArray(st.history) ? st.history : []
    root.recents = Array.isArray(st.recents) ? st.recents : []
    root.backdropChoice = String(st.backdrop || "")
    root.nicknames = st.nicknames && typeof st.nicknames === "object" && !Array.isArray(st.nicknames) ? st.nicknames : ({})
    root.petalMode = st.petals === false ? "off" : (root.petalModes.indexOf(st.petals) >= 0 ? st.petals : "card")
    root.dragOffsetX = Number((st.position && st.position.x) || 0)
    root.dragOffsetY = Number((st.position && st.position.y) || 0)
    if (!askProc.running) {
      root.loadTurns(st.turns)
      root.askSessionId = String(st.sessionId || "")
      root.restoreAnswer = !!st.restoreAnswer && askTurns.count > 0
      if (askTurns.count > 0) { root.askState = "done"; root.askStatus = "Earlier chat" }
    }
    root.stateLoaded = true
  }

  function recordHistory() {
    if (!root.askSessionId || askTurns.count === 0) return
    var turns = root.turnsArray()
    if (!turns.some(function(t) { return t.answer })) return
    var next = root.askHistory.filter(function(h) { return h.id !== root.askSessionId })
    next.unshift({ id: root.askSessionId, title: turns[0].question, turns: turns, time: Date.now() })
    root.askHistory = next.slice(0, root.askHistoryLimit)
    root.recents = Recents.record(root.recents, { kind: "chat", target: root.askSessionId, label: turns[0].question }, Date.now())
    root.saveState()
  }

  function ago(time) {
    var s = Math.max(0, Math.round((Date.now() - Number(time || 0)) / 1000))
    if (s < 60) return "just now"
    if (s < 3600) return Math.round(s / 60) + "m ago"
    if (s < 86400) return Math.round(s / 3600) + "h ago"
    return Math.round(s / 86400) + "d ago"
  }

  function chatRows(query) {
    var q = query.toLowerCase()
    var rows = []
    for (var i = 0; i < root.askHistory.length && rows.length < 5; i++) {
      var h = root.askHistory[i]
      var hay = (h.turns || []).map(function(t) { return t.question }).join(" ").toLowerCase()
      if (hay.indexOf(q) < 0) continue
      var row = root.instantRow("chat", "󰭹", h.title, "Claude · " + root.ago(h.time), "")
      row.itemId = "chat." + h.id
      row.target = h.id
      rows.push(row)
    }
    return rows
  }

  // ------------------------------------------------------- clipboard history
  //
  // Omarchy already records the clipboard (omarchy.clipboard writes
  // clipboard-history.json, text and images). This reads the same file: a
  // "Clipboard History" submenu at the top level, searchable, with the full
  // entry in the preview pane. Enter pastes into the window underneath with
  // Omarchy's own helpers; Ctrl+K has copy and open.
  property var clipHistory: []
  readonly property int clipLimit: 200

  // The history file (~500 KB) changes on every copy. While the launcher is
  // closed a change only marks it stale; it is read again just after the next
  // open's bloom (or at once when the clipboard list itself is showing).
  property bool clipStale: false
  FileView {
    id: clipFile
    path: Quickshell.env("THOMAS_LAUNCHER_CLIPS") || (Quickshell.env("HOME") + "/.local/state/omarchy/clipboard-history.json")
    watchChanges: true
    printErrors: false
    onFileChanged: {
      if (root.opened) reload()
      else root.clipStale = true
    }
    onLoaded: {
      root.clipStale = false
      var parsed = []
      try { parsed = JSON.parse(text() || "[]") } catch (e) { parsed = [] }
      root.clipHistory = Array.isArray(parsed) ? parsed : []
      if (root.opened && root.activeMenu === "clipboard" && !root.answerOpen) root.rebuildDisplay()
    }
  }

  Timer { id: clipCatchUp; interval: 150; onTriggered: root.catchUpClips() }
  // `wait`: an action about to read the newest copy blocks on the read.
  function catchUpClips(wait) {
    if (!root.clipStale) return
    root.clipStale = false
    clipFile.reload()
    if (wait) clipFile.waitForJob()
  }

  function addClipboardItem() {
    if (root.items["clipboard"]) return
    var items = root.items
    items["clipboard"] = {
      id: "clipboard", parent: "root", kind: "menu", icon: "󰅌", iconFont: "", label: "Clipboard History",
      title: "Clipboard", target: "", description: "Paste something you copied earlier", action: "",
      provider: "clipboard", aliases: ["clipboard", "paste", "history", "copied"], when: "", checked: "", order: 0
    }
    var order = root.itemOrder.slice()
    var at = order.indexOf("apps")
    order.splice(at >= 0 ? at + 1 : order.length, 0, "clipboard")
    root.addClipAskItems(items, order)
    root.items = items
    root.itemOrder = order
  }

  function clipLabel(text) {
    var lines = String(text || "").split("\n")
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i].replace(/\s+/g, " ").trim()
      if (line) return line.length > 160 ? line.slice(0, 160) + "…" : line
    }
    return "(blank)"
  }

  function clipRows(query) {
    var terms = query.toLowerCase().split(/\s+/).filter(function(t) { return t })
    var rows = []
    for (var i = 0; i < root.clipHistory.length && rows.length < root.clipLimit; i++) {
      var e = root.clipHistory[i]
      if (!e) continue
      var isImage = e.type === "image"
      var hay = isImage ? "image " + String(e.mime || "") : String(e.text || "").toLowerCase()
      if (terms.some(function(t) { return hay.indexOf(t) < 0 })) continue
      var lineCount = isImage ? 0 : String(e.text || "").split("\n").length
      var row = root.instantRow("clip", isImage ? "󰋩" : "󰅍", isImage ? "Image" + (e.capturedAt ? " · " + e.capturedAt : "") : root.clipLabel(e.text),
        isImage ? String(e.mime || "image") : (lineCount > 1 ? lineCount + " lines" : String(e.text || "").length + " chars"), "")
      row.itemId = "clip." + i
      row.target = String(i)
      row.path = isImage ? String(e.path || "") : ""
      rows.push(row)
    }
    return rows
  }

  function clipEntry(row) {
    return root.clipHistory[Number(row.target)] || null
  }

  function pasteClip(row, copyOnly) {
    var e = root.clipEntry(row)
    if (!e) return
    root.leave()
    var bin = root.omarchyPath + "/bin/"
    if (e.type === "image") {
      root.execArgs(copyOnly ? [bin + "omarchy-clipboard-paste-file", "--copy-only", String(e.mime || "image/png"), String(e.path)]
        : [bin + "omarchy-clipboard-paste-file", String(e.mime || "image/png"), String(e.path)])
    } else {
      root.execArgs([bin + "omarchy-clipboard-paste-text"].concat(copyOnly ? ["--copy-only"] : ["--shift-insert"], ["--history-index", row.target]))
    }
  }

  // ---------------------------------------------------- Claude on the clipboard
  //
  // Explain / fix grammar / translate / summarise / ask about what was copied,
  // answered in the inline answer view. The question shown is short; the
  // clipboard goes along as hidden context (an image as a file Claude reads).
  readonly property var clipAskModes: [
    { id: "explain", icon: "󰋗", label: "Explain", image: true,
      prompt: "Explain this clearly and briefly." },
    { id: "grammar", icon: "󰓆", label: "Fix grammar",
      prompt: "Fix the grammar, spelling and punctuation of this text, keeping its meaning, tone and formatting. Reply with only the corrected text, no preamble." },
    { id: "translate", icon: "󰗊", label: "Translate to English",
      prompt: "Translate this into natural English. Reply with only the translation, no preamble." },
    { id: "summarise", icon: "󰦨", label: "Summarise",
      prompt: "Summarise this in a few short bullet points." },
    { id: "ask", icon: "󰚩", label: "Ask about it…", prompt: "" }
  ]
  property var askAboutContext: null   // { text | image, label } while "Ask about it…" waits for a question
  function clipContext(e) {
    if (!e) return null
    if (e.type === "image") return e.path ? { image: String(e.path), label: "the copied image" } : null
    var t = String(e.text || "")
    if (!t.trim()) return null
    return { text: t.length > 20000 ? t.slice(0, 20000) + "\n…(cut)" : t, label: root.clipLabel(t) }
  }
  function contextName(ctx) {
    if (ctx.image) return "the copied image"
    return "“" + (ctx.label.length > 60 ? ctx.label.slice(0, 60) + "…" : ctx.label) + "”"
  }
  function contextPrompt(question, ctx) {
    if (!ctx) return question
    if (ctx.image) return question + "\n\nThe user copied an image to the clipboard; it is saved at " + ctx.image + ". Read that file to see it."
    return question + "\n\nThe user's clipboard:\n<clipboard>\n" + ctx.text + "\n</clipboard>"
  }
  // Image clipboards only get Explain (Claude reads the picture).
  function clipModesFor(ctx) {
    return root.clipAskModes.filter(function(m) { return !ctx.image || m.image })
  }
  // Runs one mode on a history entry (default: the newest copy).
  function askClipboard(modeId, entry) {
    root.catchUpClips(true)
    var ctx = root.clipContext(entry || root.clipHistory[0])
    var mode = root.clipAskModes.filter(function(m) { return m.id === modeId })[0]
    if (!mode) return
    if (!ctx || (ctx.image && !mode.image)) {
      root.execArgs(["notify-send", "-t", "2000", ctx ? "Claude can only explain a copied image" : "The clipboard is empty"])
      return
    }
    if (mode.id === "ask") {
      root.askAboutContext = ctx
      if (root.activeMenu !== "root") root.setActiveMenu("root", false)
      root.setFilter("")
      return
    }
    root.startAsk(mode.label.replace(/…$/, "") + " " + root.contextName(ctx), ctx, mode.prompt)
  }
  // The one row while "Ask about it…" waits: Enter or Tab asks.
  function askAboutRow(query) {
    var row = root.instantRow("ask", "󰚩", query || "Ask about the clipboard…",
      "about " + root.contextName(root.askAboutContext) + (query ? "" : " · type a question, Esc cancels"), "")
    row.itemId = "instant.askabout"
    return row
  }
  // Searchable commands ("explain clipboard"), filed under Clipboard History.
  function addClipAskItems(items, order) {
    var names = { explain: "Explain clipboard", grammar: "Fix grammar of clipboard", translate: "Translate clipboard to English",
      summarise: "Summarise clipboard", ask: "Ask Claude about clipboard" }
    var at = order.indexOf("clipboard") + 1
    for (var i = 0; i < root.clipAskModes.length; i++) {
      var m = root.clipAskModes[i]
      var id = "clipboard.claude-" + m.id
      if (items[id]) continue
      items[id] = {
        id: id, parent: "clipboard", kind: "action", icon: m.icon, iconFont: "", label: names[m.id],
        title: names[m.id], target: "", description: "Claude, on what you copied", action: "@clip:" + m.id,
        provider: "", aliases: ["claude", "ai", "clip", "copied"], when: "", checked: "", order: i + 1
      }
      order.splice(at + i, 0, id)
    }
  }

  // ------------------------------------------------------------ file preview
  //
  // In file search ("/…") the card widens into a split: results on the left,
  // the selected file on the right (thumbnail or first lines, then name,
  // where, type, size, modified). One small process per selection, debounced.
  readonly property bool previewOn: !root.dmenuActive && !root.answerOpen && displayModel.count > 0
    && (root.filesOnly(root.filterText.trim()) || root.activeMenu === "clipboard")
  readonly property int previewMinHeight: Style.space(330)
  readonly property string previewPath: root.previewOn ? root.previewPathFor(root.selectedIndex, root.layoutSerial) : ""
  property var preview: null          // { path, size, mtime, isDir, mime, items, text }
  property var previewCache: ({})

  function previewPathFor(index, _serial) {
    if (index < 0 || index >= displayModel.count) return ""
    var row = displayModel.get(index)
    return row.kind === "file" ? row.target : row.kind === "clip" ? "clip:" + row.target : ""
  }

  onPreviewPathChanged: {
    if (!root.previewPath) return
    if (root.previewPath.indexOf("clip:") === 0) {
      var e = root.clipHistory[Number(root.previewPath.slice(5))] || {}
      var text = e.type === "image" ? "" : String(e.text || "")
      root.preview = {
        path: root.previewPath, ok: true, clip: true, isDir: false,
        imagePath: e.type === "image" ? String(e.path || "") : "",
        mime: e.type === "image" ? String(e.mime || "image") : "Text",
        text: text.length > 4000 ? text.slice(0, 4000) + "…" : text,
        chars: text.length, lines: text ? text.split("\n").length : 0, capturedAt: String(e.capturedAt || "")
      }
      return
    }
    var cached = root.previewCache[root.previewPath]
    if (cached) root.preview = cached
    else if (fileHelper.running) root.requestPreview(root.previewPath)
    else previewDelay.restart()
    // Warm the rows around the cursor, so arrowing on stays instant.
    for (var d = -2; d <= 3; d++) if (d !== 0) root.prefetchPreview(root.previewPathFor(root.selectedIndex + d, root.layoutSerial))
  }

  // Rich previews come from the helper (preview.rs): highlighted code, first
  // PDF page, video frame and length, folder listing, image size. It answers
  // the newest request first and keeps its own cache; this one makes revisits
  // free. Both start empty on every open, so edited files show fresh.
  property int previewSeq: 0
  property var prefetched: ({})
  function helperSafe(path) { return path && !/[\t\n]/.test(path) }
  function requestPreview(path) {
    if (!root.helperSafe(path)) return
    root.previewSeq += 1
    fileHelper.write("preview\t" + root.previewSeq + "\t" + path + "\n")
  }
  function prefetchPreview(path) {
    if (!path || path.indexOf("clip:") === 0 || !root.helperSafe(path) || !fileHelper.running) return
    if (root.previewCache[path] || root.prefetched[path]) return
    root.prefetched[path] = true
    fileHelper.write("prefetch\t" + path + "\n")
  }
  function previewReply(seq, json) {
    var d = null
    try { d = JSON.parse(json) } catch (e) { return }
    if (!d || !d.path) return
    var info = {
      path: d.path, ok: d.kind !== "missing", kind: String(d.kind || ""), size: Number(d.size) || 0, mtime: Number(d.mtime) || 0,
      isDir: d.kind === "dir", mime: String(d.mime || ""), text: String(d.text || ""), html: String(d.html || ""),
      lang: String(d.lang || ""), lines: Number(d.lines) || 0, truncated: !!d.truncated, thumb: String(d.thumb || ""),
      width: Number(d.width) || 0, height: Number(d.height) || 0, duration: Number(d.duration) || 0, pages: Number(d.pages) || 0,
      entries: Array.isArray(d.entries) ? d.entries : [], items: d.kind === "dir" ? Number(d.total) || 0 : -1
    }
    if (!info.isDir) {
      var cache = root.previewCache
      cache[info.path] = info
      root.previewCache = cache
    }
    if (info.path === root.previewPath) root.preview = info
  }
  function clockText(seconds) {
    var s = Math.round(seconds)
    var h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, r = s % 60
    return (h > 0 ? h + ":" + (m < 10 ? "0" : "") : "") + m + ":" + (r < 10 ? "0" : "") + r
  }
  // The one line under Type that says what is inside.
  function previewDetail(i) {
    if (!i) return ""
    switch (i.kind) {
    case "image": return i.width ? i.width + " × " + i.height + " px" : ""
    case "video": return (i.width ? i.width + " × " + i.height + "  ·  " : "") + (i.duration ? root.clockText(i.duration) : "")
    case "audio": return i.duration ? root.clockText(i.duration) : ""
    case "pdf": return i.pages ? i.pages + (i.pages === 1 ? " page" : " pages") : ""
    case "code": case "text": case "markdown": return i.lines ? i.lines + (i.lines === 1 ? " line" : " lines") : ""
    case "dir": return i.items >= 0 ? i.items + (i.items === 1 ? " item" : " items") : ""
    default: return ""
    }
  }
  function dirListing(i) {
    var lines = i.entries.slice(0, 40).map(function(e) {
      return FileSearch.icon({ name: e.name, dir: !!e.dir }) + "  " + e.name + (e.dir ? "/" : "")
    })
    if (i.items > lines.length) lines.push("… " + (i.items - lines.length) + " more")
    return lines.length ? lines.join("\n") : "Empty folder"
  }

  Timer {
    id: previewDelay
    interval: 70
    onTriggered: {
      if (!root.previewPath) return
      if (previewProc.running) { previewProc.running = false; previewDelay.restart(); return }
      previewProc.path = root.previewPath
      previewProc.collected = ""
      previewProc.command = ["bash", "-c", root.previewScript, "_", root.previewPath]
      previewProc.running = true
    }
  }

  readonly property string previewScript: 'p="$1"; stat -L -c "%s\t%Y\t%F" -- "$p" || exit 1; m=$(file -L -b --mime-type -- "$p"); echo "$m";'
    + ' if [ -d "$p" ]; then ls -A -- "$p" 2>/dev/null | wc -l; else echo; fi; echo ---;'
    + ' case "$m" in text/*|application/json|application/javascript|application/x-shellscript|application/toml|application/x-yaml) head -c 2400 -- "$p" | head -n 30;; esac'

  Process {
    id: previewProc
    property string path: ""
    property string collected: ""
    stdout: SplitParser { onRead: function(data) { previewProc.collected += data + "\n" } }
    onExited: function(exitCode) {
      var out = previewProc.collected
      var cut = out.indexOf("\n---\n")
      var head = (cut >= 0 ? out.slice(0, cut) : out).split("\n")
      var stat = (head[0] || "").split("\t")
      var info = {
        path: previewProc.path, ok: exitCode === 0 && stat.length >= 3,
        size: Number(stat[0]) || 0, mtime: Number(stat[1]) || 0, isDir: /directory/.test(stat[2] || ""),
        mime: head[1] || "", items: head[2] ? Number(head[2]) : -1,
        text: cut >= 0 ? out.slice(cut + 5).replace(/\s+$/, "") : ""
      }
      var cache = root.previewCache
      cache[info.path] = info
      root.previewCache = cache
      if (info.path === root.previewPath) root.preview = info
    }
  }

  function humanSize(n) {
    if (n < 1024) return n + " B"
    var units = ["KB", "MB", "GB", "TB"]
    var v = n, i = -1
    do { v /= 1024; i++ } while (v >= 1024 && i < units.length - 1)
    return (v >= 100 ? Math.round(v) : v.toFixed(1)) + " " + units[i]
  }

  function isImagePath(path) { return /\.(png|jpe?g|gif|webp|bmp|svg)$/i.test(path) }

  function fileUri(path) {
    return "file://" + path.split("/").map(encodeURIComponent).join("/")
  }

  // Nautilus' freedesktop thumbnail, if one was ever made (PDFs, videos).
  function thumbnailFor(path) {
    return Quickshell.env("HOME") + "/.cache/thumbnails/large/" + Qt.md5(root.fileUri(path)) + ".png"
  }

  // ------------------------------------------------------------ actions (ctrl+K)
  //
  // Raycast's action panel: every row offers more than its Enter action.
  // actionsFor() lists them per row kind; the panel filters as you type,
  // Enter runs one, Esc or Ctrl+K closes it. "Open with…" swaps in a
  // second list (the apps registered for the file's type).
  property bool actionsOpen: false
  property var actionsRow: null
  property string actionsTitle: ""
  property var actionsItems: []
  property var actionsParent: null      // the first list, while a sub-list shows
  property string actionsFilter: ""
  property var actionsInput: null       // typed text → items, while a list asks for input (nickname)
  property int actionsIndex: 0
  property int actionsSerial: 0
  readonly property var actionsShown: {
    if (root.actionsInput) return root.actionsInput(root.actionsFilter)
    var q = root.actionsFilter.trim().toLowerCase()
    if (!q) return root.actionsItems
    return root.actionsItems.filter(function(a) { return a.label.toLowerCase().indexOf(q) >= 0 })
  }
  onActionsShownChanged: if (root.actionsIndex >= root.actionsShown.length) root.actionsIndex = Math.max(0, root.actionsShown.length - 1)

  function plainRow(r) {
    return {
      itemId: r.itemId, kind: r.kind, icon: r.icon, iconFont: r.iconFont, appIcon: r.appIcon, appId: r.appId,
      label: r.label, target: r.target, detail: r.detail, path: r.path, childCount: r.childCount,
      action: r.action, provider: r.provider, score: r.score, section: r.section
    }
  }

  function dirOf(path) {
    var i = path.lastIndexOf("/")
    return i > 0 ? path.slice(0, i) : "/"
  }

  function isRecent(row) {
    var key = Recents.keyFor(row)
    return !!key && root.recents.some(function(e) { return e.key === key })
  }

  function actionsFor(row) {
    var acts = []
    var add = function(icon, label, run, hint, extra) {
      var a = { icon: icon, label: label, run: run, hint: hint || "", danger: false, keepOpen: false }
      for (var k in extra || {}) a[k] = extra[k]
      acts.push(a)
    }
    var path = row.target
    if (row.kind === "file") {
      var isDir = row.icon === "󰉋"   // FileSearch.icon's folder glyph
      add("󰏌", "Open", function() { root.recordRecent(row); root.openFile(path, false) }, "↵")
      add("󰝰", "Show in folder", function() { root.recordRecent(row); root.openFile(path, true) }, "ctrl ↵")
      add("󰘔", "Open with…", function() { root.openWithList(row) }, "", { keepOpen: true, keys: "ctrl+o" })
      add("󰷈", "Open in editor", function() { root.recordRecent(row); root.leave(); root.execArgs(["omarchy-launch-editor", path]) }, "", { keys: "ctrl+e" })
      add("󰆍", "Open terminal here", function() { root.recordRecent(row); root.leave(); root.execArgs(["setsid", "uwsm-app", "--", "xdg-terminal-exec", "--dir=" + (isDir ? path : root.dirOf(path))]) }, "", { keys: "ctrl+t" })
      add("󰆏", "Copy path", function() { root.copyText(path, "Copied path") }, "", { keys: "ctrl+shift+c" })
      add("󰆏", "Copy name", function() { root.copyText(row.label, "Copied name") }, "", { keys: "ctrl+shift+n" })
      add("󰆏", "Copy file", function() {
        root.execArgs(["bash", "-c", 'printf "file://%s\n" "$1" | wl-copy -t text/uri-list && notify-send -t 1500 "Copied file" "$2"', "_", path, row.label])
      })
      add("󰩹", "Move to trash", function() {
        root.forgetRecent(row)
        root.execArgs(["bash", "-c", 'gio trash -- "$1" && notify-send -t 2500 "Moved to trash" "$2"', "_", path, row.label])
        root.fileEntries = root.fileEntries.filter(function(e) { return e.path !== path })
        root.rebuildDisplay()
      }, "", { danger: true, keys: "ctrl+shift+backspace" })
    } else if (row.kind === "app") {
      add("󰏌", "Launch", function() { root.activateRow(row) }, "↵")
      add("󰏫", "Set nickname…", function() { root.nicknameList(row) }, root.nicknamesFor(Recents.keyFor(row)).join(", "), { keepOpen: true })
      add("󰆏", "Copy name", function() { root.copyText(row.label, "Copied name") }, "", { keys: "ctrl+shift+n" })
      add("󰩹", "Uninstall…", function() {
        root.deleteTarget = { appId: row.appId, label: row.label }
        deleteConfirm.selectedIndex = 1
        root.deleteConfirmOpen = true
      }, "", { danger: true, keys: "ctrl+shift+backspace" })
    } else if (row.kind === "chat") {
      add("󰭹", "Open chat", function() { root.activateRow(row) }, "↵")
      add("󰆍", "Continue in terminal", function() {
        root.recordRecent(row); root.leave()
        root.execShell("omarchy-launch-tui --app-id=org.omarchy.claude bash -c " + Util.shellQuote(root.agentCd + "exec claude --resume " + Util.shellQuote(row.target)))
      }, "", { keys: "ctrl+t" })
      add("󰆏", "Copy last answer", function() {
        var h = root.historyEntry(row.target)
        var turns = h ? (h.turns || []) : []
        root.copyText(turns.length ? turns[turns.length - 1].answer : "", "Copied Claude's answer")
      }, "", { keys: "ctrl+shift+c" })
      add("󰆴", "Delete chat", function() {
        root.forgetRecent(row)
        root.askHistory = root.askHistory.filter(function(h) { return h.id !== row.target })
        root.saveState()
        root.rebuildDisplay()
      }, "", { danger: true, keys: "ctrl+shift+backspace" })
    } else if (row.kind === "clip") {
      add("󰆒", "Paste", function() { root.pasteClip(row, false) }, "↵")
      add("󰆏", "Copy", function() { root.pasteClip(row, true) })
      add("󰏌", "Open", function() {
        root.leave()
        root.execArgs([root.omarchyPath + "/bin/omarchy-clipboard-open", "--history-index", row.target])
      })
      var clipCtx = root.clipContext(root.clipEntry(row))
      if (clipCtx) root.clipModesFor(clipCtx).forEach(function(m) {
        add(m.icon, "Claude: " + m.label, function() { root.askClipboard(m.id, root.clipEntry(row)) })
      })
    } else if (row.kind === "window") {
      add("󰖯", "Switch to window", function() { root.focusWindow(row.target) }, "↵")
      add("󰆏", "Copy title", function() { root.copyText(row.label, "Copied title") }, "", { keys: "ctrl+shift+c" })
    } else if (row.kind === "search") {
      add(row.icon, String(row.action).indexOf("fill:") === 0 ? "Type a search" : "Search", function() { root.activateRow(row) }, "↵")
      if (row.target) add("󰆏", "Copy link", function() { root.copyText(row.action, "Copied link") }, "", { keys: "ctrl+shift+c" })
      if (row.target) add("󰚩", "Ask Claude instead", function() { root.startAsk(row.target) })
      add("󰏫", "Edit search keywords", function() { root.leave(); root.ensureUserSearches(true) }, "", { keys: "ctrl+e" })
    } else if (row.kind === "web") {
      add("󰖟", "Search the web", function() { root.activateRow(row) }, "↵")
      add("󰚩", "Ask Claude instead", function() { root.startAsk(row.target) })
      add("󰏫", "Edit search keywords", function() { root.leave(); root.ensureUserSearches(true) }, "", { keys: "ctrl+e" })
    } else if (row.kind === "calc") {
      add("󰆏", "Copy answer", function() { root.activateRow(row) }, "↵")
      add("󰆏", "Copy sum", function() { root.copyText(row.detail.replace(/\s*=\s*$/, ""), "Copied sum") })
    } else if (row.kind === "ask") {
      add("󰚩", "Ask here", function() { root.startAsk(root.filterText) }, "↵ or tab")
      add("󰆍", "Ask in a terminal", function() { root.openAskInTerminal(root.filterText.trim()) }, "ctrl ↵")
      add("󰖟", "Search the web", function() {
        var q = root.filterText.trim()
        root.leave()
        root.execArgs(["xdg-open", "https://www.google.com/search?q=" + encodeURIComponent(q)])
      })
    } else if (row.kind === "menu" || row.kind === "link") {
      add("󰏌", "Open", function() { root.activateRow(row) }, "↵")
      add("󰏫", "Set nickname…", function() { root.nicknameList(row) }, root.nicknamesFor(Recents.keyFor(row)).join(", "), { keepOpen: true })
    } else if (row.kind === "action") {
      add("󰐊", "Run", function() { root.activateRow(row) }, "↵")
      add("󰏫", "Set nickname…", function() { root.nicknameList(row) }, root.nicknamesFor(Recents.keyFor(row)).join(", "), { keepOpen: true })
      if (row.action && row.action.charAt(0) !== "@") add("󰆏", "Copy command", function() { root.copyText(row.action, "Copied command") }, "", { keys: "ctrl+shift+c" })
    }
    if (root.isRecent(row)) add("󰅖", "Remove from Recent", function() { root.forgetRecent(row) })
    // On the empty query the card itself is the subject: its backdrop.
    if (!root.filterText && !root.answerOpen && root.activeMenu === "root" && root.backdrops.length > 1) {
      // Hints are live (liveHint), so cycling never rebuilds the panel's rows.
      add("󰸉", "Change backdrop", function() { root.cycleBackdrop() }, "", { keepOpen: true, liveHint: "backdrop" })
      add("󰁯", "Backdrop: match wallpaper", function() {
        root.backdropChoice = ""
        root.saveState()
      }, "", { keepOpen: true, liveHint: "backdropAuto" })
      add("󰉊", "Petals: around card / band / screen / off", function() {
        root.petalMode = root.petalModes[(root.petalModes.indexOf(root.petalMode) + 1) % root.petalModes.length]
        root.saveState()
      }, "", { keepOpen: true, liveHint: "petals" })
    }
    return acts
  }

  // Closes the launcher the way an opened row does (no query remembered).
  function leave() {
    root.applySerial = root.requestSerial
    root.opened = false
    root.filterText = ""
  }

  function historyEntry(id) {
    for (var i = 0; i < root.askHistory.length; i++) if (root.askHistory[i].id === id) return root.askHistory[i]
    return null
  }

  // Runs a row's Enter action from a snapshot (the list may have moved on).
  function activateRow(row) {
    for (var i = 0; i < displayModel.count; i++) {
      var r = displayModel.get(i)
      if (r.itemId === row.itemId && r.kind === row.kind && r.target === row.target) {
        root.selectedIndex = i
        root.activateIndex(i)
        return
      }
    }
  }

  function openActions() {
    if (root.dmenuActive || root.answerOpen || displayModel.count === 0) return
    var index = root.cursorActive ? root.selectedIndex : 0
    var row = root.plainRow(displayModel.get(index))
    var acts = root.actionsFor(row)
    if (acts.length === 0) return
    root.cursorActive = true
    root.selectedIndex = index
    root.actionsRow = row
    root.actionsTitle = row.label
    root.actionsItems = acts
    root.actionsParent = null
    root.actionsFilter = ""
    root.actionsIndex = 0
    root.actionsSerial += 1
    root.actionsOpen = true
  }

  function closeActions() {
    root.actionsOpen = false
    root.actionsInput = null
    root.actionsFilter = ""
    openWithProc.running = false
  }

  function actionsBack() {
    if (!root.actionsParent) return false
    root.actionsInput = null
    root.actionsItems = root.actionsParent.items
    root.actionsTitle = root.actionsParent.title
    root.actionsIndex = root.actionsParent.index
    root.actionsParent = null
    root.actionsFilter = ""
    root.actionsSerial += 1
    return true
  }

  // Action shortcuts. An action's `keys` ("ctrl+e", "ctrl+shift+c") runs it
  // from the open panel, and on the selected row straight from the search
  // field without opening the panel (Raycast style). Ctrl always: plain
  // letters type into the panel filter and the search field.
  readonly property var keyNames: ({ [Qt.Key_Backspace]: "backspace" })

  function eventKeys(event) {
    if (!(event.modifiers & Qt.ControlModifier)) return ""
    var name = event.key >= Qt.Key_A && event.key <= Qt.Key_Z ? String.fromCharCode(event.key).toLowerCase()
      : root.keyNames[event.key] || ""
    if (!name) return ""
    return "ctrl+" + (event.modifiers & Qt.AltModifier ? "alt+" : "") + (event.modifiers & Qt.ShiftModifier ? "shift+" : "") + name
  }

  function keysHint(keys) {
    return keys ? keys.replace(/\+/g, " ").replace("backspace", "⌫") : ""
  }

  function actionWithKeys(acts, keys) {
    if (!keys) return null
    for (var i = 0; i < acts.length; i++) if (acts[i].keys === keys) return acts[i]
    return null
  }

  // From the search field: the row Ctrl+K would open the panel on. An action
  // that keeps the panel open (Open with…) opens it first, then runs there.
  function runRowKeys(keys) {
    if (root.dmenuActive || root.answerOpen || displayModel.count === 0 || !keys) return false
    var row = root.plainRow(displayModel.get(root.cursorActive ? root.selectedIndex : 0))
    var act = root.actionWithKeys(root.actionsFor(row), keys)
    if (!act) return false
    if (act.keepOpen) {
      root.openActions()
      act = root.actionWithKeys(root.actionsItems, keys)
      if (!act) return true
    }
    act.run()
    return true
  }

  function runActionAt(i) {
    var a = root.actionsShown[i]
    if (!a) return
    if (!a.keepOpen) root.closeActions()
    a.run()
  }

  function stepActions(delta) {
    var n = root.actionsShown.length
    if (n > 0) root.actionsIndex = (root.actionsIndex + delta + n) % n
  }

  function openWithList(row) {
    root.actionsParent = { items: root.actionsItems, title: root.actionsTitle, index: root.actionsIndex }
    root.actionsTitle = "Open " + row.label + " with"
    root.actionsItems = [{ icon: "󰔟", label: "Looking…", run: function() { }, hint: "", danger: false, keepOpen: true }]
    root.actionsFilter = ""
    root.actionsIndex = 0
    root.actionsSerial += 1
    openWithProc.row = row
    openWithProc.collected = ""
    openWithProc.command = ["bash", "-c", 'gio mime "$(xdg-mime query filetype "$1")" 2>/dev/null', "_", row.target]
    openWithProc.running = true
  }

  Process {
    id: openWithProc
    property var row: null
    property string collected: ""
    stdout: SplitParser { onRead: function(data) { openWithProc.collected += data + "\n" } }
    onExited: {
      if (!root.actionsOpen || !openWithProc.row) return
      var row = openWithProc.row
      var lines = openWithProc.collected.split("\n")
      var def = "", ids = [], inRegistered = false
      for (var i = 0; i < lines.length; i++) {
        var m = /^Default application for .*: (.+\.desktop)$/.exec(lines[i])
        if (m) def = m[1]
        if (/^Registered applications:/.test(lines[i])) { inRegistered = true; continue }
        if (/^\S/.test(lines[i])) inRegistered = false
        var id = lines[i].trim()
        if (inRegistered && /\.desktop$/.test(id) && ids.indexOf(id) < 0) ids.push(id)
      }
      if (def && ids.indexOf(def) < 0) ids.unshift(def)
      var names = ({})
      var entries = root.appLibrary ? root.appLibrary.sortedEntries("") : []
      for (var j = 0; j < entries.length; j++) {
        var e = entries[j].entry
        names[String(e.id || "") + ".desktop"] = root.appLibrary.entryName(e)
      }
      var items = ids.map(function(id) {
        var name = names[id] || id.replace(/\.desktop$/, "").replace(/^.*\./, "")
        return {
          icon: "󰏌", label: name, hint: id === def ? "default" : "", danger: false, keepOpen: false,
          run: function() { root.recordRecent(row); root.leave(); root.execArgs(["gtk-launch", id, row.target]) }
        }
      })
      if (items.length === 0) items = [{ icon: "󰅖", label: "No apps registered for this type", run: function() { }, hint: "", danger: false, keepOpen: true }]
      root.actionsItems = items
      root.actionsIndex = 0
      root.actionsSerial += 1
    }
  }

  // ------------------------------------------------------------------ recents
  //
  // Whatever gets opened is remembered (Recents.js). The empty search shows
  // the newest few under "Recent", Ctrl+1…9 opens one, and typed searches
  // move often-used rows up inside their match tier.
  property var recents: []
  readonly property int recentLimit: 6

  function recordRecent(row) {
    if (root.dmenuActive || !Recents.keyFor(row)) return
    root.recents = Recents.record(root.recents, row, Date.now())
    root.saveState()
  }

  function forgetRecent(row) {
    root.recents = Recents.remove(root.recents, Recents.keyFor(row))
    root.saveState()
    root.rebuildDisplay()
  }

  function kindWord(kind) {
    return kind === "app" ? "Application" : kind === "menu" || kind === "link" ? "Menu" : kind === "file" ? "File" : "Command"
  }

  // The row as it should look now: live data where the source still exists
  // (labels, ✓ marks, guards), the saved snapshot otherwise; null to skip it.
  function recentRow(e) {
    var row = null
    if (e.kind === "chat") {
      var h = null
      for (var i = 0; i < root.askHistory.length; i++) if (root.askHistory[i].id === e.target) h = root.askHistory[i]
      if (!h) return null
      row = root.instantRow("chat", "󰭹", h.title, "Claude · " + root.ago(h.time), "")
      row.itemId = "chat." + h.id
      row.target = h.id
      return row
    }
    var live = e.kind === "app" ? root.item("apps." + e.appId) : e.kind === "file" ? null : root.item(e.itemId)
    if (live) {
      if (e.kind !== "app" && !root.isVisible(live)) return null
      return root.displayRow(live, e.kind === "app" ? "Application" : (root.parentPathFor(live.id) || root.kindWord(live.kind)), 0)
    }
    if (e.kind === "menu" || e.kind === "link") return null
    if (e.kind === "action" && !e.action) return null
    row = root.instantRow(e.kind, e.icon, e.label, e.kind === "file" ? FileSearch.location(e.target, Quickshell.env("HOME")) : (e.detail || root.kindWord(e.kind)), e.action)
    row.itemId = e.itemId
    row.iconFont = e.iconFont
    row.appIcon = e.appIcon
    row.appId = e.appId
    row.target = e.target
    return row
  }

  function recentRows() {
    var out = []
    var list = Recents.newest(root.recents)
    for (var i = 0; i < list.length && out.length < root.recentLimit; i++) {
      var row = root.recentRow(list[i])
      if (!row) continue
      row.score = out.length
      row.section = "recent"
      out.push(row)
    }
    return out
  }

  // Which Recent row (0-based) sits at model index i, or -1.
  function recentIndexOf(i, _serial) {
    if (i < 0 || i >= displayModel.count || displayModel.get(i).section !== "recent") return -1
    var n = 0
    for (var j = 0; j < i; j++) if (displayModel.get(j).section === "recent") n++
    return n
  }

  // Model index of the nth Recent row, or -1.
  function recentIndex(n) {
    for (var i = 0, seen = 0; i < displayModel.count; i++) {
      if (displayModel.get(i).section !== "recent") continue
      if (seen === n) return i
      seen++
    }
    return -1
  }

  function openChat(id) {
    var h = null
    for (var i = 0; i < root.askHistory.length; i++) if (root.askHistory[i].id === id) h = root.askHistory[i]
    if (!h) return
    root.stopAsk()
    root.loadTurns(h.turns)
    root.askSessionId = h.id
    root.askState = "done"
    root.askStatus = "Chat from " + root.ago(h.time)
    root.answerOpen = true
    root.askFollowTail = true
    root.filterText = ""
    panel.freezeCardTop()
  }

  FileView {
    id: stateFile
    // THOMAS_LAUNCHER_STATE lets a test copy of the shell keep its own state.
    path: Quickshell.env("THOMAS_LAUNCHER_STATE") || (Quickshell.env("HOME") + "/.local/state/omarchy/thomas-launcher.json")
    atomicWrites: true
    printErrors: false
    onLoaded: root.loadState(text())
    onLoadFailed: root.loadState("{}")
  }

  function openAskInTerminal(question) {
    var cmd
    if (root.answerOpen && root.askSessionId) {
      cmd = "omarchy-launch-tui --app-id=org.omarchy.claude bash -c " + Util.shellQuote(root.agentCd + "exec claude --resume " + Util.shellQuote(root.askSessionId))
    } else if (question) {
      cmd = "omarchy-agent-prompt " + Util.shellQuote(question)
    } else return
    root.stopAsk()
    root.answerOpen = false
    root.cancel()
    root.execShell(cmd)
  }

  function scrollAnswer(delta) {
    var maxY = Math.max(0, answerFlick.contentHeight - answerFlick.height)
    answerFlick.contentY = Math.max(0, Math.min(maxY, answerFlick.contentY + delta))
    root.askFollowTail = answerFlick.contentY >= maxY - 2
  }

  Process {
    id: askProc
    property string stderrText: ""
    stdout: SplitParser {
      onRead: function(data) { root.handleAskLine(data) }
    }
    stderr: SplitParser {
      onRead: function(data) { askProc.stderrText += data + "\n" }
    }
    onExited: function(exitCode, exitStatus) {
      Qt.callLater(root.recordHistory)
      if (root.askState !== "running") return
      if (exitStatus !== 0 || exitCode !== 0) {
        root.askState = "error"
        var err = askProc.stderrText.trim().split("\n").pop()
        root.askStatus = exitStatus !== 0 ? "Stopped" : ("Claude exited: " + (err || ("code " + exitCode)))
      } else {
        root.askState = "done"
        root.askStatus = "Done"
      }
    }
  }

  // Contain alone parks the cursor row flush with the viewport edge, hiding
  // the neighbor entirely and losing the fold affordance. Keep the next
  // hidden row peeking past the cursor in the direction of travel.
  function revealCursor() {
    if (displayModel.count === 0) return
    resultList.positionViewAtIndex(root.selectedIndex, ListView.Contain)

    var item = resultList.itemAtIndex(root.selectedIndex)
    if (!item) return

    var reach = root.rowPeek + root.rowSpacing
    if (root.selectedIndex < displayModel.count - 1) {
      var maxY = Math.max(resultList.originY, resultList.originY + resultList.contentHeight - resultList.height)
      var overhang = item.y + item.height + reach - (resultList.contentY + resultList.height)
      if (overhang > 0) resultList.contentY = Math.min(resultList.contentY + overhang, maxY)
    }
    if (root.selectedIndex > 0) {
      var underhang = resultList.contentY - (item.y - reach)
      if (underhang > 0) resultList.contentY = Math.max(resultList.contentY - underhang, resultList.originY)
    }
  }

  function select(delta) {
    if (displayModel.count === 0) return

    root.disarmPointer()
    if (!cursorActive) {
      cursorActive = true
      selectedIndex = delta < 0 ? displayModel.count - 1 : 0
    } else {
      selectedIndex = (selectedIndex + delta + displayModel.count) % displayModel.count
    }
    revealCursor()
  }

  function setFilter(nextFilter) {
    panel.freezeCardTop()
    root.filterText = nextFilter
    root.selectedIndex = 0
    root.cursorActive = root.mode !== "input"
    root.disarmPointer()
    if (!root.dmenuActive && root.filterText.trim()) root.loadProvidersForSearch()
    root.rebuildDisplay()
  }

  function setActiveMenu(id, pushHistory, fromPointer) {
    panel.freezeCardTop()
    if (!root.item(id)) id = "root"
    if (id === "clipboard") root.catchUpClips()
    if (pushHistory && id !== root.activeMenu) root.navStack = root.navStack.concat([root.activeMenu])
    root.activeMenu = id
    root.filterText = ""
    root.selectedIndex = 0
    root.cursorActive = true
    if (fromPointer) pointerGate.allowInitialSample()
    else root.disarmPointer()
    root.rebuildDisplay()
    root.invalidateVolatileProvider(id)
    root.loadProviderForMenu(id)
  }

  function goBack() {
    if (root.activeMenu === "root") return false

    if (root.navStack.length > 0) {
      var previous = root.navStack[root.navStack.length - 1]
      root.navStack = root.navStack.slice(0, root.navStack.length - 1)
      root.setActiveMenu(previous, false)
      return true
    }

    var active = root.item(root.activeMenu)
    root.setActiveMenu((active && active.parent) ? active.parent : "root", false)
    return true
  }

  function activateIndex(index, fromPointer) {
    if (root.deleteConfirmOpen) return
    if (root.dmenuActive) {
      if (root.mode === "input") {
        root.applyDmenuSelection(root.filterText)
        return
      }
      if (index < 0 || index >= displayModel.count) return
      var picked = displayModel.get(index)
      root.applyDmenuSelection(picked.detail ? picked.label + "\t" + picked.detail : picked.label)
      return
    }

    if (index < 0 || index >= displayModel.count) return

    var row = displayModel.get(index)
    root.recordRecent(row)
    if (String(row.action).indexOf("@clip:") === 0) {
      root.askClipboard(String(row.action).slice(6), null)
      return
    }
    if (row.kind === "ask") {
      root.startAsk(root.filterText)
      return
    }
    if (row.kind === "chat") {
      root.openChat(row.target)
      return
    }
    if (row.kind === "file") {
      root.openFile(row.target, false)
      return
    }
    if (row.kind === "clip") {
      root.pasteClip(row, false)
      return
    }
    if (row.kind === "window") {
      root.focusWindow(row.target)
      return
    }
    if (row.kind === "search") {
      root.runSearch(row)
      return
    }
    if (row.kind === "web") {
      root.leave()
      root.execArgs(["xdg-open", "https://www.google.com/search?q=" + encodeURIComponent(row.target)])
      return
    }
    if (row.kind === "menu" || row.kind === "link") {
      root.setActiveMenu(row.target || row.itemId, true, fromPointer)
    } else if (row.kind === "app") {
      var appId = row.appId
      var label = row.label
      applySerial = requestSerial
      opened = false
      filterText = ""
      if (root.dryRun) console.warn("DRYRUN launch", appId)
      else if (root.appLibrary) root.appLibrary.launch(appId, label)
    } else {
      root.applySelected(row.itemId, row.action)
    }
  }

  function requestDeleteSelected() {
    if (!root.cursorActive || root.selectedIndex < 0 || root.selectedIndex >= displayModel.count) return
    var row = displayModel.get(root.selectedIndex)
    if (!row || row.kind !== "app") return
    root.deleteTarget = { appId: row.appId, label: row.label }
    deleteConfirm.selectedIndex = 1
    root.deleteConfirmOpen = true
  }

  function cancelDelete() {
    root.deleteConfirmOpen = false
    root.deleteTarget = null
    deleteConfirm.selectedIndex = 1
    root.disarmPointer()
    Qt.callLater(function() { queryInput.forceActiveFocus() })
  }

  function confirmDelete() {
    var target = root.deleteTarget
    root.deleteConfirmOpen = false
    root.deleteTarget = null
    if (!target) return
    root.cancel()
    if (root.dryRun) console.warn("DRYRUN remove", target.appId)
    else if (root.appLibrary) root.appLibrary.remove(target.appId, target.label)
  }

  function applyDmenuSelection(value) {
    applySerial = requestSerial
    opened = false
    filterText = ""
    root.finishRequest(value)
  }

  function applySelected(id, action) {
    if (!id) { cancel(); return }

    applySerial = requestSerial
    opened = false
    filterText = ""
    root.runAction(action)
  }

  function cancel() {
    if (root.dmenuActive) root.finishRequest(null)
    opened = false
    filterText = ""
  }

  function openExistingMenu(initialMenu) {
    requestSerial += 1
    mode = "menu"
    requestActive = false
    selectionFile = ""
    doneFile = ""
    activeMenu = root.item(initialMenu) ? initialMenu : "root"
    navStack = []
    filterText = ""
    selectedIndex = 0
    cursorActive = true
    root.disarmPointer()
    root.evaluateGuards()
    // Restore the last conversation or search when opening the top level.
    var atRoot = activeMenu === "root"
    root.answerOpen = atRoot && root.restoreAnswer && askTurns.count > 0
    if (atRoot && !root.answerOpen && root.lastQuery) {
      filterText = root.lastQuery
      Qt.callLater(function() { queryInput.selectAll() })
    }
    if (root.answerOpen) root.askFollowTail = true
    opened = true
    rebuildDisplay()
    if (filterText) loadProvidersForSearch()
    invalidateVolatileProvider(activeMenu)
    loadProviderForMenu(activeMenu)
    // The shell may start before first-install packages have finished placing
    // their icons. Refresh here even when the desktop entry list did not change.
    iconRefresh.restart()

    Qt.callLater(function() { queryInput.forceActiveFocus() })
  }

  function openDmenu(payload) {
    if (root.opened && root.answerOpen) root.restoreAnswer = true
    root.answerOpen = false
    requestSerial += 1
    mode = payload.mode === "input" ? "input" : "select"
    dmenuPrompt = String(payload.prompt || (mode === "input" ? "Input" : "Select"))
    dmenuOptions = Array.isArray(payload.options) ? payload.options : []
    selectionFile = String(payload.selectionFile || "")
    doneFile = String(payload.doneFile || "")
    requestActive = !!doneFile
    dmenuWidth = Math.max(1, Number(payload.width || 300))
    dmenuMaxHeight = Math.max(0, Number(payload.maxHeight || 0))
    activeMenu = "root"
    navStack = []
    filterText = ""
    selectedIndex = 0
    cursorActive = mode !== "input"
    root.disarmPointer()
    opened = true
    rebuildDisplay()

    Qt.callLater(function() { queryInput.forceActiveFocus() })
  }
  ListModel { id: displayModel }

  // ----------------------------------------------------------- route surface
  //
  // The menu is opened through the standard plugin lifecycle:
  // `omarchy-shell shell summon omarchy.menu '{"menu":"system"}'`.
  // Callers may pass a real id (`system`, `setup.power`) or an alias declared
  // in JSONC (`power`, `reminder-set`). Unknown strings fall through to the
  // id-as-route behavior so misspellings still attempt to open the literal id.
  function resolveRoute(input) {
    return MenuModel.resolveRoute(root.items, root.itemOrder, input)
  }

  // Avatar clicks arrive through this watched file (thomas.menu writes it), so
  // the bloom-from-avatar open needs no process spawn. Stale requests (older
  // than 2 s, e.g. at startup) are ignored. The test copy never watches it.
  property real lastRequestAt: 0
  FileView {
    path: root.isTestCopy ? "" : Quickshell.env("XDG_RUNTIME_DIR") + "/thomas-launcher-request.json"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: {
      var r = null
      try { r = JSON.parse(text()) } catch (e) { return }
      if (!r || !r.at || r.at === root.lastRequestAt || Date.now() - r.at > 2000) return
      root.lastRequestAt = r.at
      var payload = JSON.stringify(r.payload || {})
      if (root.shell && typeof root.shell.toggle === "function") root.shell.toggle((root.manifest && root.manifest.id) || "omarchy.menu", payload)
      else if (root.opened) root.close()
      else root.open(payload)
    }
  }

  // Icon refresh runs after the open animation, not inside the opening frame.
  // The refresh itself re-reads ~9000 icon paths into JS on this thread and
  // re-binds every row's icon. Only pay that when the icon files changed:
  // the same walk piped through cksum in a child process says whether they did.
  // The first open always refreshes (no checksum yet), as before.
  Timer {
    id: iconRefresh
    interval: 300
    onTriggered: {
      if (!root.appLibrary) return
      if (iconCheck.running) return
      iconCheck.collected = ""
      iconCheck.command = ["nice", "-n", "19", "bash", "-c", "{ " + root.iconScanCommand() + "; } | cksum"]
      iconCheck.running = true
    }
  }
  // The walk AppLibrary.refreshIcons() makes. The live shell hands plugins a
  // narrow appLibrary API without iconIndexScanCommand(), so this is the same
  // command (omarchy shell/services/AppLibrary.qml), used only for the checksum.
  function iconScanCommand() {
    if (root.appLibrary && typeof root.appLibrary.iconIndexScanCommand === "function") return root.appLibrary.iconIndexScanCommand()
    return [
      'dirs="$HOME/.icons $HOME/.local/share/icons";',
      'IFS=":"; for d in ${XDG_DATA_DIRS:-/usr/local/share:/usr/share}; do dirs="$dirs $d/icons"; done; unset IFS;',
      'for ext in svg png; do',
      '  for base in $dirs; do',
      '    [[ -d $base ]] && find "$base" \\( -path "*/apps/*" -o -path "*/devices/*" \\) -name "*.$ext" 2>/dev/null;',
      '  done;',
      '  find /usr/share/pixmaps -maxdepth 1 -name "*.$ext" 2>/dev/null;',
      'done'
    ].join(' ')
  }
  property string iconSetSum: ""
  Process {
    id: iconCheck
    property string collected: ""
    stdout: SplitParser { onRead: function(line) { iconCheck.collected += line } }
    onExited: function(exitCode) {
      var sum = exitCode === 0 ? iconCheck.collected.trim() : ""
      if (sum && sum === root.iconSetSum) return
      root.iconSetSum = sum
      if (root.appLibrary) root.appLibrary.refreshIcons()
    }
  }
  // SUPER+SPACE straight into the shell (Hyprland global shortcut, no process
  // spawn). `omarchy-menu toggle` (IPC) still works for scripts.
  GlobalShortcut {
    // A test copy must never answer the real SUPER+SPACE (it would toggle a
    // hidden second launcher on every press).
    appid: root.isTestCopy ? "thomasprobe" : "thomas"
    name: "launcher"
    description: "Launcher"
    onPressed: {
      if (root.shell && typeof root.shell.toggle === "function") root.shell.toggle((root.manifest && root.manifest.id) || "omarchy.menu", "{}")
      else if (root.opened) root.close()
      else root.open("{}")
    }
  }

  function openRoute(initialMenu) {
    var id = root.resolveRoute(initialMenu)
    var entry = root.items[id]
    // If the resolved id is an action (i.e. the user invoked an alias for
    // a leaf, e.g. `omarchy menu summon screenrecord-stop`), run it directly
    // instead of opening an action with no children.
    if (entry && entry.kind === "action" && entry.action) {
      root.cancel()
      root.runAction(entry.action)
      return "ok"
    }
    // If it's a link (a redirect to another menu), follow the link.
    if (entry && entry.kind === "link" && entry.target) id = entry.target
    root.pendingInitialMenu = id
    root.openExistingMenu(id)
    return "ok"
  }

  function disarmPointer() {
    pointerGate.reset()
  }

  function selectFromPointer(index, item, mouse) {
    if (!pointerGate.moved(item, mouse)) return
    root.cursorActive = true
    root.selectedIndex = index
  }

  Process {
    id: providerProc
    property string menuId: ""
    property string providerKey: ""
    property string collected: ""
    property int revision: 0
    stdout: SplitParser {
      onRead: function(data) { providerProc.collected += data + "\n" }
    }
    onExited: {
      if (providerProc.revision === root.providerRevision) {
        root.mergeProviderRows(providerProc.collected, providerProc.menuId, providerProc.providerKey)
        if (root.filterText.trim()) root.loadProvidersForSearch()
      }
      root.startNextProvider()
    }
  }

  Process {
    id: resultProc
    onExited: {
      if (root.applySerial === root.requestSerial)
        root.opened = false
    }
  }

  PointerMoveGate {
    id: pointerGate
    referenceItem: card
  }

  Connections {
    target: root.appLibrary
    function onAppsChanged() {
      if (root.providersLoaded["apps"]) root.mergeAppRows()
    }
  }

  // The JSONC sources are watched so live edits to the default file (or the
  // user extension at ~/.config/omarchy/extensions/omarchy-menu.jsonc) take
  // effect without restarting the shell.
  FileView {
    id: defaultMenuFile
    path: root.defaultMenuPath
    watchChanges: true
    printErrors: false
    onLoaded: { root.defaultMenuItems = root.parseMenuJsonc(text()); root.rebuildItemsFromSources() }
    onFileChanged: reload()
  }

  FileView {
    id: userMenuFile
    path: root.userMenuPath
    watchChanges: true
    printErrors: false
    onLoaded: { root.userMenuItems = root.parseMenuJsonc(text()); root.rebuildItemsFromSources() }
    onLoadFailed: { root.userMenuItems = []; root.rebuildItemsFromSources() }
    onFileChanged: reload()
  }

  // ---------------------------------------------------------------- guards
  //
  // `when:` (visibility) and `checked:` (✓ marker) are bash expressions the
  // shell wasn't allowed to evaluate before the perf rewrite. Now the shell
  // batches them into one bash subprocess per (re)load so the open path
  // never has to wait on them.

  property var whenResults: ({})       // id → true|false (allow visibility)
  property var checkedResults: ({})    // id → true|false (show ✓)
  property bool guardsPending: false

  function evaluateGuards() {
    // Process ignores a command change while it is running, and `collected`
    // belongs to the run in flight, so a second evaluation cannot overwrite
    // the first: it would throw away the lines already read and never start.
    // The surviving tail then lands as the whole answer, and every id lost
    // with it goes back to showing, since a `when:` only hides on an explicit
    // false. Wait for the run in flight and evaluate once it lands instead.
    if (guardProc.running) {
      root.guardsPending = true
      return
    }
    root.guardsPending = false

    var script = MenuModel.guardScript(root.items)
    if (!script) {
      root.whenResults = ({})
      root.checkedResults = ({})
      return
    }
    guardProc.collected = ""
    guardProc.command = ["bash", "-lc", script]
    guardProc.running = true
  }

  Process {
    id: guardProc
    property string collected: ""
    stdout: SplitParser {
      onRead: function(data) { guardProc.collected += data + "\n" }
    }
    onExited: function(exitCode, exitStatus) {
      // A batch that was killed rather than finished has only told us about
      // the rows it reached, and a row whose `when:` went unanswered shows.
      // Keep the last complete set rather than let a half-read one through.
      // A signal leaves the exit code at 0, so the status is what tells us.
      if (exitCode !== 0 || exitStatus !== 0) {
        if (root.guardsPending) Qt.callLater(function() { root.evaluateGuards() })
        return
      }

      var nextWhen = ({})
      var nextChecked = ({})
      var lines = guardProc.collected.split("\n")
      for (var i = 0; i < lines.length; i++) {
        var line = lines[i].trim()
        if (!line) continue
        var colon = line.lastIndexOf(":")
        if (colon < 0) continue
        var value = line.substring(colon + 1) === "1"
        var rest = line.substring(0, colon)
        var tagAt = rest.lastIndexOf(":")
        if (tagAt < 0) continue
        var id = rest.substring(0, tagAt)
        var tag = rest.substring(tagAt + 1)
        if (tag === "w") nextWhen[id] = value
        else if (tag === "c") nextChecked[id] = value
      }
      root.whenResults = nextWhen
      root.checkedResults = nextChecked
      if (root.opened) root.rebuildDisplay()
      // Run the evaluation that had to stand aside. Deferred by a turn so the
      // process is settled before its command is set again.
      if (root.guardsPending) Qt.callLater(function() { root.evaluateGuards() })
    }
  }
  // Petals ("card" and "screen") get their own see-through layer just under
  // the launcher, with no blur, so their motion redraws only one shader and
  // never makes the compositor re-blur the card. Mapped only while they show.
  PanelWindow {
    id: petalPanel
    visible: root.petalsShowing && root.petalMode !== "band" && cardMotion.windowVisible
    mask: cardMotion.noInput
    anchors { top: true; bottom: true; left: true; right: true }
    color: "transparent"
    WlrLayershell.namespace: "thomas-launcher-petals"
    WlrLayershell.layer: WlrLayer.Top
    WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
    screen: cardMotion.probeScreen
    exclusionMode: ExclusionMode.Ignore

    Item {
      id: petalLayer
      anchors.fill: parent
      ShaderEffect {
        id: petalField
        readonly property bool around: root.petalMode === "card"
        // Around the card only the ring is drawn; on the whole screen, all of it.
        readonly property real pad: Style.space(170)
        x: around ? Math.max(0, panel.cardLeft - pad) : 0
        y: around ? Math.max(0, panel.effectiveCardTop - pad) : 0
        width: around ? Math.min(parent.width - x, card.width + pad * 2) : parent.width
        height: around ? Math.min(parent.height - y, card.height + pad * 2) : parent.height
        // Fades with the card, and in or out when switched, never all at once.
        property real level: root.petalMode === "card" || root.petalMode === "screen" ? 1 : 0
        Behavior on level { NumberAnimation { duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
        opacity: card.opacity * level
        property vector2d size: Qt.vector2d(width, height)
        property real time: root.petalTime
        property real mode: around ? 1 : 0
        property vector4d cardRect: Qt.vector4d(panel.cardLeft - x, panel.effectiveCardTop - y, card.width, card.height)
        property real radius: root.cornerRadius
        property real reach: Style.space(150)
        // About 25 petals across a whole screen; denser in the smaller ring.
        property real density: around ? 0.42 : 0.12
        property real scale: Style.space(100) / 100
        property vector4d tint: Qt.vector4d(root.petalColor.r, root.petalColor.g, root.petalColor.b, 1)
        property real bandFadeFrom: 0
        fragmentShader: Qt.resolvedUrl("shaders/petals.frag.qsb")
      }
    }
  }

  PanelWindow {
    id: panel
    // Stays mapped until the leave finishes; QML owns the motion
    // (thomas-motion tokens) and Omarchy keeps omarchy-menu at no_anim.
    // Warm: stays mapped (invisible, click-through) between opens so opening
    // skips surface setup; unmapped while this screen shows a fullscreen window.
    visible: cardMotion.windowVisible
    mask: cardMotion.shown ? null : cardMotion.noInput
    anchors { top: true; bottom: true; left: true; right: true }
    color: "transparent"
    // Own namespace (the petals have a separate one, so they never trigger a
    // re-blur); looknfeel.lua gives it the same blur rule as every other popup.
    WlrLayershell.namespace: "thomas-launcher"
    WlrLayershell.layer: WlrLayer.Overlay
    WlrLayershell.keyboardFocus: root.opened && !cardMotion.probe ? WlrKeyboardFocus.Exclusive : WlrKeyboardFocus.None
    screen: cardMotion.probeScreen
    exclusionMode: ExclusionMode.Ignore

    // The card opens centered exactly as always. The first search keystroke
    // or submenu move freezes the top line where it currently sits — from
    // then on the card grows and shrinks downward instead of re-centering
    // on every resize, which made the menu jump around. The rows height is
    // frozen at the same moment, so the starting menu also caps how tall the
    // card may grow from there. Closing unfreezes both.
    // Spotlight-style: the search field stays put about a fifth of the way
    // down and results grow downward, so nothing jumps while typing.
    // Dragging moves it from there; it's clamped so the search field and a
    // few rows always stay on screen.
    readonly property int defaultCardTop: Math.max(Style.gapsOut + root.artPeek, Math.round(height * 0.2))
    readonly property int effectiveCardTop: Math.max(Style.gapsOut + root.artPeek,
      Math.min(defaultCardTop + root.dragOffsetY, height - Style.gapsOut - Style.space(260)))
    readonly property int cardLeft: Math.max(Style.gapsOut,
      Math.min(Math.round((width - root.cardWidth) / 2) + root.dragOffsetX, width - root.cardWidth - Style.gapsOut))
    function freezeCardTop() { }

    Rectangle {
      anchors.fill: parent
      color: root.scrim
      opacity: card.opacity
    }

    MouseArea {
      anchors.fill: parent
      onClicked: root.cancel()
    }

    // Blooms from its centre, or out of the trigger point when one was sent;
    // rows ripple in, Kita rises from behind the card, one light sweep.
    TM.CardMotion {
      id: cardMotion
      target: card
      probeName: "launcher"
      warm: true
      warmScreen: panel.screen
      open: root.opened && root.rowsLoaded
      anchored: root.openOrigin !== null
      originX: anchored ? root.openOrigin.x - card.x : card.width / 2
      originY: anchored ? root.openOrigin.y - card.y : card.height / 2
      readonly property var toAnchor: anchored ? Motion.toward(card.x + card.width / 2, card.y + card.height / 2, root.openOrigin.x, root.openOrigin.y, 1) : ({ x: 0, y: 0 })
      dx: toAnchor.x * Motion.edgeOffset
      dy: toAnchor.y * Motion.edgeOffset
      leaveDx: toAnchor.x * Motion.leaveOffset
      leaveDy: toAnchor.y * Motion.leaveOffset
      onOpening: cardSweep.play()
    }

    Item {
      id: artPanel
      visible: root.showArt
      width: root.artWidth
      height: root.artPeek + root.cornerRadius
      x: card.x + card.width - width - Style.space(28)
      y: card.y - root.artPeek
      clip: true
      opacity: card.opacity

      Item {
        id: artFigure
        width: parent.width
        height: Math.round(root.artWidth / root.artAspect)
        transform: [artRipple.shift, artTilt, artNudge, artPop]
        TM.Ripple { id: artRipple; motion: cardMotion; step: 3; rise: artPanel.height }
        // Lean around the neck, so the head tips instead of sliding.
        Rotation {
          id: artTilt
          origin.x: artFigure.width / 2
          origin.y: root.artPeek
          angle: root.mood === "none" ? 8 : root.mood === "typing" ? -3 : 0
          Behavior on angle { NumberAnimation { duration: Motion.space; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow } }
        }
        Translate {
          id: artNudge
          property real lean: root.mood === "none" ? Style.space(4) : root.mood === "typing" ? -Style.space(3) : 0
          property real sway: 0
          property real nod: 0
          x: lean + sway
          y: nod + (root.mood === "thinking" ? Style.space(2) : 0)
          Behavior on lean { NumberAnimation { duration: Motion.space; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow } }
        }
        Scale {
          id: artPop
          origin.x: artFigure.width / 2
          origin.y: root.artPeek
          property real s: 1
          xScale: s
          yScale: s
        }
        // A small nod on each keystroke.
        SequentialAnimation {
          id: artNodAnim
          NumberAnimation { target: artNudge; property: "nod"; to: Style.space(2); duration: Motion.move / 2; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }
          NumberAnimation { target: artNudge; property: "nod"; to: 0; duration: Motion.move; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }
        }
        // Thinking: a slow side-to-side sway, only while Claude runs.
        SequentialAnimation {
          running: root.opened && root.mood === "thinking"
          loops: Animation.Infinite
          onRunningChanged: if (!running) artNudge.sway = 0
          NumberAnimation { target: artNudge; property: "sway"; to: Style.space(2); duration: 1200; easing.type: Easing.InOutSine }
          NumberAnimation { target: artNudge; property: "sway"; to: -Style.space(2); duration: 1200; easing.type: Easing.InOutSine }
        }
        // Answered: one bloom-shaped pop.
        SequentialAnimation {
          id: artPopAnim
          NumberAnimation { target: artPop; property: "s"; to: 1.07; duration: Motion.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.bloom }
          NumberAnimation { target: artPop; property: "s"; to: 1; duration: Motion.space; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }
        }

        // All poses stay loaded; a pose change is a short cross-fade.
        Repeater {
          model: [{ pose: "calm", src: "ganyu.png" }, { pose: "glasses", src: "ganyu_think.png" }, { pose: "smile", src: "ganyu_happy.png" }]
          Image {
            required property var modelData
            anchors.fill: parent
            source: Qt.resolvedUrl(modelData.src)
            fillMode: Image.PreserveAspectFit
            asynchronous: true
            smooth: true
            mipmap: true
            opacity: root.artPose === modelData.pose ? 1 : 0
            Behavior on opacity { NumberAnimation { duration: Motion.inFade; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
          }
        }

        layer.enabled: true
        layer.smooth: true
        layer.effect: MultiEffect {
          saturation: root.mood === "none" ? -0.3 : 0
          brightness: root.mood === "none" ? -0.06 : 0
          Behavior on saturation { NumberAnimation { duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
          Behavior on brightness { NumberAnimation { duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
        }
      }
    }

    BorderSurface {
      id: card
      width: root.cardWidth
      height: Math.min(root.cardHeight, panel.height - Style.gapsOut - panel.effectiveCardTop)
      radius: root.cornerRadius
      x: panel.cardLeft
      y: panel.effectiveCardTop
      color: root.background
      borderSpec: root.borderSpec
      padding: root.contentMargin
      transform: [cardMotion.zoom, cardMotion.shift]

      // Scenery band: only the art is drawn here. It fades softly into the
      // card below it, which stays the shared see-through popup glass (the
      // [menu] colour and alpha over Hyprland's real blur, like kitty).
      ShaderEffect {
        id: bandArt
        visible: root.showBand && bandImage.status === Image.Ready
        x: card.borderLeft
        y: card.borderTop
        width: card.width - card.borderLeft - card.borderRight
        height: Math.min(Math.round(width * root.bandK), card.height - card.borderTop - card.borderBottom)
        property vector2d size: Qt.vector2d(width, height)
        property real radius: Math.max(0, root.cornerRadius - card.borderTop)
        property real fadeFrom: root.bandFadeFrom
        property real bandAlpha: root.bandOpacity
        property real bandAspect: root.bandK
        property var band: Image { id: bandImage; source: root.bandSource; asynchronous: true; smooth: true; visible: false }
        fragmentShader: Qt.resolvedUrl("shaders/band.frag.qsb")
      }

      // "band" petals: drift through the scenery band, over the art and under
      // the text, fading out with the band.
      ShaderEffect {
        id: bandPetals
        visible: opacity > 0.01 && bandArt.visible
        x: bandArt.x
        y: bandArt.y
        width: bandArt.width
        height: bandArt.height
        property real level: root.petalMode === "band" && root.petalsShowing ? 1 : 0
        Behavior on level { NumberAnimation { duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
        opacity: level
        property vector2d size: Qt.vector2d(width, height)
        property real time: root.petalTime
        property real mode: 2
        property vector4d cardRect: Qt.vector4d(0, 0, width, height)
        property real radius: 0
        property real reach: 0
        property real density: 0.42
        property real scale: Style.space(80) / 100
        property vector4d tint: Qt.vector4d(root.petalColor.r, root.petalColor.g, root.petalColor.b, 1)
        property real bandFadeFrom: 0.35
        fragmentShader: Qt.resolvedUrl("shaders/petals.frag.qsb")
      }

      // Drag by the search field or any empty part of the card; double-click
      // puts it back in the middle. Rows and buttons sit above this, so they
      // still click as before.
      MouseArea {
        id: cardDrag
        anchors.fill: parent
        cursorShape: pressed ? Qt.ClosedHandCursor : Qt.ArrowCursor
        property point pressScene
        property int startX: 0
        property int startY: 0
        onPressed: function(mouse) {
          pressScene = mapToItem(null, mouse.x, mouse.y)
          // Start from where the card really is, so a clamped offset doesn't
          // make the first drag lurch.
          startX = panel.cardLeft - Math.round((panel.width - root.cardWidth) / 2)
          startY = panel.effectiveCardTop - panel.defaultCardTop
        }
        onPositionChanged: function(mouse) {
          if (!pressed) return
          var p = mapToItem(null, mouse.x, mouse.y)
          root.dragOffsetX = startX + Math.round(p.x - pressScene.x)
          root.dragOffsetY = startY + Math.round(p.y - pressScene.y)
        }
        onReleased: root.saveState()
        onDoubleClicked: {
          root.dragOffsetX = 0
          root.dragOffsetY = 0
          root.saveState()
        }
      }

      Item {
        id: keyCatcher
        anchors.fill: parent
        z: root.deleteConfirmOpen ? 20 : 0

        function handleKey(event) {
          if (root.deleteConfirmOpen) {
            deleteConfirm.handleKey(event)
            event.accepted = true   // don't type into the box behind the dialog
            return
          }

          if (root.actionsOpen) {
            var ctrlDown = (event.modifiers & Qt.ControlModifier) !== 0
            event.accepted = true
            if (event.key === Qt.Key_Escape || (event.key === Qt.Key_K && ctrlDown)) {
              if (root.actionsFilter) root.actionsFilter = ""
              else if (event.key !== Qt.Key_Escape || !root.actionsBack()) root.closeActions()
            } else if (event.key === Qt.Key_Up) root.stepActions(-1)
            else if (event.key === Qt.Key_Down || event.key === Qt.Key_Tab) root.stepActions(1)
            else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) root.runActionAt(root.actionsIndex)
            else if (root.actionWithKeys(root.actionsItems, root.eventKeys(event))) {
              var keyed = root.actionWithKeys(root.actionsItems, root.eventKeys(event))
              if (!keyed.keepOpen) root.closeActions()
              keyed.run()
            } else if (event.key === Qt.Key_Backspace) {
              if (root.actionsFilter) root.actionsFilter = root.actionsFilter.slice(0, -1)
              else root.actionsBack()
            } else if (event.text && event.text.length === 1 && event.text >= " " && !ctrlDown) {
              root.actionsFilter += event.text
              root.actionsIndex = 0
            }
            return
          }

          if (event.key === Qt.Key_K && (event.modifiers & Qt.ControlModifier) && !root.dmenuActive) {
            root.openActions()
            event.accepted = true
            return
          }

          if (root.answerOpen) {
            var enter = event.key === Qt.Key_Return || event.key === Qt.Key_Enter
            event.accepted = true
            if (event.key === Qt.Key_Escape) {
              if (root.filterText) root.filterText = ""
              else if (askProc.running) root.stopAsk()
              else root.closeAnswer()
            } else if (enter && (event.modifiers & Qt.ControlModifier)) {
              root.openAskInTerminal("")
            } else if (enter) {
              if (root.filterText.trim()) root.startAsk(root.filterText)
              else if (!askProc.running) root.copyAnswer()
            } else if (event.key === Qt.Key_Up) root.scrollAnswer(-Style.space(48))
            else if (event.key === Qt.Key_Down) root.scrollAnswer(Style.space(48))
            else if (event.key === Qt.Key_PageUp) root.scrollAnswer(-answerFlick.height * 0.9)
            else if (event.key === Qt.Key_PageDown) root.scrollAnswer(answerFlick.height * 0.9)
            else if (event.key === Qt.Key_C && event.modifiers === Qt.ControlModifier && !root.filterText) root.copyAnswer()
            else event.accepted = false
            return
          }

          // Ctrl+1…9 opens that Recent row straight away (Chrome's tab keys).
          if ((event.modifiers & Qt.ControlModifier) && event.key >= Qt.Key_1 && event.key <= Qt.Key_9
              && !root.dmenuActive && !root.filterText) {
            var nth = root.recentIndex(event.key - Qt.Key_1)
            if (nth >= 0) { root.cursorActive = true; root.selectedIndex = nth; root.activateIndex(nth) }
            event.accepted = true
            return
          }

          // A row action's own shortcut (see eventKeys).
          if (root.runRowKeys(root.eventKeys(event))) {
            event.accepted = true
            return
          }

          // Tab: ask Claude about whatever is typed, "?" or not (Raycast-style).
          if (event.key === Qt.Key_Tab) {
            if (!root.dmenuActive && root.filterText.trim()) root.startAsk(root.filterText)
            event.accepted = true
            return
          }
          // Ctrl+Enter on the Ask row: open the question in a terminal instead.
          // On a file: show it in Nautilus rather than opening it.
          if ((event.key === Qt.Key_Return || event.key === Qt.Key_Enter) && (event.modifiers & Qt.ControlModifier)
              && root.cursorActive && displayModel.count > 0) {
            var ctrlRow = displayModel.get(root.selectedIndex)
            if (ctrlRow.kind === "ask") {
              root.openAskInTerminal(root.filterText.trim())
              event.accepted = true
              return
            }
            if (ctrlRow.kind === "file") {
              root.recordRecent(ctrlRow)
              root.openFile(ctrlRow.target, true)
              event.accepted = true
              return
            }
          }

          if (event.key === Qt.Key_Delete && queryInput.cursorPosition === queryInput.length && !queryInput.selectedText) {
            root.requestDeleteSelected()
            event.accepted = true
          } else if (event.key === Qt.Key_Escape) {
            if (root.filterText) root.setFilter("")
            else if (root.askAboutContext) { root.askAboutContext = null; root.rebuildDisplay() }
            else root.cancel()
            event.accepted = true
          } else if ((event.key === Qt.Key_Backspace || event.key === Qt.Key_Left) && !root.filterText) {
            root.goBack()
            event.accepted = true
          } else if (event.key === Qt.Key_Up) {
            root.select(-1)
            event.accepted = true
          } else if (event.key === Qt.Key_Down) {
            root.select(1)
            event.accepted = true
          } else if (event.key === Qt.Key_PageUp) {
            root.select(-6)
            event.accepted = true
          } else if (event.key === Qt.Key_PageDown) {
            root.select(6)
            event.accepted = true
          } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter || (event.key === Qt.Key_Right && !root.filterText)) {
            if (root.dmenuActive) {
              if (root.mode === "input") root.applyDmenuSelection(root.filterText)
              else if (displayModel.count > 0) root.activateIndex(root.cursorActive ? root.selectedIndex : 0)
            } else if (root.cursorActive) root.activateIndex(root.selectedIndex)
            else if (displayModel.count > 0) root.cursorActive = true
            event.accepted = true
          }
        }

        ConfirmDialog {
          id: deleteConfirm

          anchors.fill: parent
          opened: root.deleteConfirmOpen
          z: 10
          message: "Do you want to uninstall " + ((root.deleteTarget && root.deleteTarget.label) || "") + "?"
          confirmText: "Uninstall"
          background: root.background
          foreground: root.foreground
          scrim: root.scrim
          selectedBackground: root.selectedBackground
          selectedText: root.selectedText
          fontFamily: root.fontFamily
          cornerRadius: root.cornerRadius
          onCanceled: root.cancelDelete()
          onConfirmed: root.confirmDelete()
        }
      }

      Column {
        anchors.fill: parent
        anchors.topMargin: card.contentTopInset
        anchors.rightMargin: card.contentRightInset
        anchors.bottomMargin: card.contentBottomInset
        anchors.leftMargin: card.contentLeftInset
        spacing: root.contentSpacing

        Item {
          id: searchField
          width: parent.width
          height: root.headerHeight
          readonly property string crumb: root.dmenuActive || root.activeMenu === "root" || !root.item(root.activeMenu)
            ? "" : (root.item(root.activeMenu).title || root.item(root.activeMenu).label)

          Text {
            id: searchGlyph
            textFormat: Text.PlainText
            text: root.answerOpen || root.filterText.trim().slice(-1) === "?" ? "󰚩" : "󰍉"
            color: root.foreground
            opacity: 0.6
            font.family: root.fontFamily
            font.pixelSize: Style.font.display
            width: Style.space(36)
            horizontalAlignment: Text.AlignHCenter
            anchors.left: parent.left
            anchors.leftMargin: Style.space(4)
            anchors.verticalCenter: parent.verticalCenter
          }

          // Breadcrumb chip for submenus (Backspace on an empty field goes back).
          Rectangle {
            id: crumbChip
            visible: searchField.crumb.length > 0
            anchors.left: searchGlyph.right
            anchors.leftMargin: Style.space(6)
            anchors.verticalCenter: parent.verticalCenter
            height: crumbText.implicitHeight + Style.space(8)
            width: searchField.crumb.length > 0 ? crumbText.implicitWidth + Style.space(16) : 0
            radius: Math.min(root.cornerRadius, height / 2)
            color: Util.alpha(root.foreground, 0.1)

            Text {
              id: crumbText
              anchors.centerIn: parent
              textFormat: Text.PlainText
              text: searchField.crumb
              color: root.foreground
              font.family: root.fontFamily
              font.pixelSize: Style.font.body
            }
          }

          Text {
            id: queryPlaceholder
            visible: !root.filterText
            textFormat: Text.PlainText
            anchors.left: queryInput.left
            anchors.right: queryInput.right
            anchors.verticalCenter: parent.verticalCenter
            text: root.answerOpen
              ? (askProc.running ? "Esc to stop…" : "Ask a follow-up…")
              : root.dmenuActive
              ? root.dmenuPrompt + "…"
              : (root.activeMenu === "clipboard" ? "Search clipboard history…"
                : searchField.crumb ? "Search " + searchField.crumb.toLowerCase() + "…" : "Search…  / for files")
            color: root.foreground
            opacity: 0.55
            font.family: root.fontFamily
            font.pixelSize: root.searchFontSize
            elide: Text.ElideRight
          }

          TextInput {
            id: queryInput
            focus: true
            anchors.left: searchField.crumb.length > 0 ? crumbChip.right : searchGlyph.right
            anchors.leftMargin: Style.space(searchField.crumb.length > 0 ? 10 : 6)
            anchors.right: parent.right
            anchors.rightMargin: Style.space(8)
            anchors.verticalCenter: parent.verticalCenter
            clip: true
            selectByMouse: true
            color: root.foreground
            selectionColor: root.textHighlight
            selectedTextColor: root.foreground
            font.family: root.fontFamily
            font.pixelSize: root.searchFontSize
            Keys.onPressed: function(event) { keyCatcher.handleKey(event) }
            onTextChanged: {
              if (text === root.filterText) return
              if (root.answerOpen) root.filterText = text
              else root.setFilter(text)
            }
            Connections {
              target: root
              function onFilterTextChanged() {
                if (queryInput.text !== root.filterText) queryInput.text = root.filterText
              }
            }
          }

          Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            anchors.bottomMargin: -Math.round(root.contentSpacing / 2)
            height: Style.spacing.hairline
            visible: root.mode !== "input"
            color: Util.alpha(root.foreground, 0.12)
          }
        }

        Item {
          id: rowsArea
          // Frosts and dims under the Ctrl+K panel, so the see-through panel
          // stays readable without an opaque fill (only while it is open).
          opacity: 1 - 0.55 * actionsPanel.t
          layer.enabled: actionsPanel.t > 0.01
          layer.effect: MultiEffect { blurEnabled: true; blurMax: 32; blur: actionsPanel.t }
          width: parent.width
          height: root.visibleRowsHeight
          visible: !root.answerOpen
          readonly property int previewWidth: root.previewOn ? Math.round(width * 0.42) : 0
          readonly property int listInset: root.previewOn ? previewWidth + Style.space(12) : 0

          // Scrollbar: only shown when the rows overflow.
          Rectangle {
            id: scrollTrack
            z: 2
            visible: opacity > 0 && resultList.contentHeight > resultList.height + 1
            // Shows while the list moves (or the pointer is on it), then fades.
            property bool awake: resultList.moving || scrollHover.containsMouse
            opacity: awake || scrollFade.running ? 1 : 0
            Behavior on opacity { NumberAnimation { duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.glow } }
            onAwakeChanged: if (!awake) scrollFade.restart()
            Timer { id: scrollFade; interval: 700 }
            anchors.right: parent.right
            anchors.rightMargin: rowsArea.listInset
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: Style.space(4)
            radius: width / 2
            color: Util.alpha(root.foreground, 0.08)

            // Click the track to jump, drag anywhere on it to scroll.
            MouseArea {
              id: scrollHover
              hoverEnabled: true
              anchors.fill: parent
              anchors.leftMargin: -Style.space(6)
              anchors.rightMargin: -Style.space(2)
              cursorShape: Qt.PointingHandCursor
              function scrollTo(mouseY) {
                var range = resultList.contentHeight - resultList.height
                if (range <= 0) return
                var thumb = scrollThumb.height
                var ratio = (mouseY - thumb / 2) / Math.max(1, scrollTrack.height - thumb)
                resultList.contentY = resultList.originY + Math.max(0, Math.min(1, ratio)) * range
              }
              onPressed: function(mouse) { scrollTo(mouse.y) }
              onPositionChanged: function(mouse) { if (pressed) scrollTo(mouse.y) }
            }

            Rectangle {
              id: scrollThumb
              width: parent.width
              radius: width / 2
              color: Util.alpha(root.foreground, 0.35)
              y: Math.max(0, Math.min(parent.height - height, resultList.visibleArea.yPosition * parent.height))
              height: Math.max(Style.space(24), resultList.visibleArea.heightRatio * parent.height)
            }
          }

          ListView {
            id: resultList
            anchors.fill: parent
            anchors.rightMargin: rowsArea.listInset + (scrollTrack.visible ? scrollTrack.width + Style.space(8) : 0)
            model: displayModel
            clip: true
            spacing: root.rowSpacing
            boundsBehavior: Flickable.StopAtBounds
            // Rows dissolve into the card at a scrolled edge (EdgeFade.qml).
            layer.enabled: contentHeight > height + 1
            layer.effect: EdgeFade { view: resultList; length: Style.space(28) }

            section.property: "section"
            section.criteria: ViewSection.FullString
            section.delegate: Item {
              required property string section

              width: ListView.view.width
              height: section ? root.sectionHeight(section) : 0
              visible: section.length > 0

              Text {
                visible: !!root.sectionCaptions[parent.section]
                anchors.left: parent.left
                anchors.leftMargin: root.rowReservedBorderLeft + Style.space(10)
                anchors.verticalCenter: parent.verticalCenter
                textFormat: Text.PlainText
                text: root.sectionCaptions[parent.section] || ""
                color: root.foreground
                opacity: 0.72
                font.family: root.fontFamily
                font.pixelSize: Style.font.bodySmall
                font.weight: Font.DemiBold
              }

              Rectangle {
                visible: !root.sectionCaptions[parent.section]
                anchors.left: parent.left
                anchors.leftMargin: Style.space(4)
                anchors.right: parent.right
                anchors.rightMargin: Style.space(4)
                anchors.verticalCenter: parent.verticalCenter
                height: Style.spacing.hairline
                color: Util.alpha(root.foreground, 0.2)
              }
            }

            delegate: BorderSurface {
              id: row
              required property int index
              required property string itemId
              required property string kind
              required property string icon
              required property string iconFont
              required property string appIcon
              required property string appId
              required property string label
              required property string target
              required property string detail
              required property string path
              required property string action
              required property int childCount
              required property string section

              readonly property bool hasCursor: root.cursorActive && row.index === root.selectedIndex
              readonly property bool isApp: row.kind === "app" || row.kind === "window"
              readonly property bool isHero: row.kind === "calc" || row.kind === "ask"
              readonly property bool hasIcon: row.icon.length > 0 || row.isApp

              width: ListView.view.width
              height: root.rowHeightForDetail(row.detail, row.kind)
              radius: root.cornerRadius
              color: row.hasCursor ? root.highlightFill : "transparent"
              transform: rowRipple.shift
              TM.Ripple { id: rowRipple; motion: cardMotion; step: row.index + 1 }
              borderSpec: row.hasCursor ? root.selectedBorderSpec : Border.none()

              Rectangle {
                visible: row.hasCursor
                width: Style.space(3)
                height: parent.height - Style.space(18)
                radius: width / 2
                color: root.selectedText
                anchors.left: parent.left
                anchors.leftMargin: root.rowReservedBorderLeft + Style.space(3)
                anchors.verticalCenter: parent.verticalCenter
              }

              // Raycast-style tile behind glyph icons, in a theme colour per item.
              Rectangle {
                visible: iconText.visible && !row.isHero
                width: Style.space(26)
                height: width
                radius: Style.space(7)
                color: root.tileColor(row.itemId + row.kind)
                anchors.horizontalCenter: iconText.horizontalCenter
                anchors.verticalCenter: iconText.verticalCenter
              }

              Text {
                id: iconText
                textFormat: Text.PlainText
                visible: row.hasIcon && !row.isApp
                text: row.icon
                color: row.isHero ? (row.hasCursor ? root.selectedText : root.foreground) : root.tileInk
                font.family: row.iconFont.length > 0 ? row.iconFont : root.fontFamily
                font.pixelSize: row.isHero ? Style.font.display : Style.font.title
                width: Style.space(36)
                horizontalAlignment: Text.AlignHCenter
                verticalAlignment: Text.AlignVCenter
                anchors.left: parent.left
                anchors.leftMargin: root.rowReservedBorderLeft + Style.space(8)
                y: contentColumn.y + labelText.y + (labelText.height - height) / 2
              }

              Image {
                id: appIconImage
                visible: row.isApp
                width: Style.font.iconLarge
                height: Style.font.iconLarge
                fillMode: Image.PreserveAspectFit
                // Decode at physical pixels — a logical-size decode leaves
                // PNG icons upscaled and blurry on HiDPI displays.
                sourceSize.width: width * Screen.devicePixelRatio
                sourceSize.height: height * Screen.devicePixelRatio
                source: row.isApp && root.appLibrary ? root.appLibrary.iconSource(row.appIcon) : ""
                asynchronous: true
                anchors.left: parent.left
                anchors.leftMargin: root.rowReservedBorderLeft + Style.space(8) + (Style.space(36) - width) / 2
                y: contentColumn.y + labelText.y + (labelText.height - height) / 2
              }

              Column {
                id: contentColumn
                anchors.left: row.hasIcon ? iconText.right : parent.left
                anchors.leftMargin: row.hasIcon ? Style.space(6) : root.rowReservedBorderLeft + Style.space(18)
                anchors.right: detailText.visible ? detailText.left : trail.left
                anchors.rightMargin: Style.space(10)
                anchors.verticalCenter: parent.verticalCenter
                spacing: 0

                Text {
                  id: labelText
                  textFormat: Text.PlainText
                  width: parent.width
                  text: root.oneLine(row.label)
                  color: row.hasCursor ? root.selectedText : root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: row.isHero ? Style.font.display : Style.font.title
                  font.weight: row.isHero ? Font.DemiBold : Font.Normal
                  elide: Text.ElideRight
                }
              }

              // Spotlight-style subtitle, muted and right-aligned on the same line.
              Text {
                id: detailText
                textFormat: Text.PlainText
                text: root.oneLine(row.detail)
                visible: (root.filterText || row.kind === "dmenu" || row.isHero || row.section === "recent") && row.detail.length > 0
                width: Math.min(implicitWidth, row.width * 0.42)
                anchors.right: hintText.visible ? hintText.left : trail.left
                anchors.rightMargin: Style.space(6)
                anchors.verticalCenter: parent.verticalCenter
                horizontalAlignment: Text.AlignRight
                color: row.hasCursor ? root.selectedText : root.foreground
                opacity: 0.74
                font.family: root.fontFamily
                font.pixelSize: row.isHero ? Style.font.body : Style.font.bodySmall
                elide: Text.ElideLeft
              }

              // Recent rows: the Ctrl+N that opens them.
              Text {
                id: hintText
                readonly property int nth: row.section === "recent" && !root.filterText ? root.recentIndexOf(row.index, root.layoutSerial) : -1
                visible: nth >= 0 && nth < 9
                textFormat: Text.PlainText
                text: "ctrl " + (nth + 1)
                anchors.right: trail.left
                anchors.rightMargin: Style.space(6)
                anchors.verticalCenter: parent.verticalCenter
                color: row.hasCursor ? root.selectedText : root.foreground
                opacity: 0.56
                font.family: root.fontFamily
                font.pixelSize: Style.font.caption
              }

              Row {
                id: trail
                width: Style.space(14)
                anchors.right: parent.right
                anchors.rightMargin: root.rowReservedBorderRight + Style.space(8)
                y: contentColumn.y + labelText.y + (labelText.height - height) / 2
                spacing: 0

                Text {
                  textFormat: Text.PlainText
                  visible: false
                  text: row.childCount
                  color: root.foreground
                  opacity: 0.45
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.body
                  anchors.verticalCenter: parent.verticalCenter
                }

                Text {
                  textFormat: Text.PlainText
                  text: row.kind === "menu" || row.kind === "link" ? "›" : ""
                  color: row.hasCursor ? root.selectedText : root.foreground
                  opacity: row.kind === "menu" || row.kind === "link" ? 0.5 : 0
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.title
                  font.weight: Font.Normal
                  anchors.verticalCenter: parent.verticalCenter
                }
              }

              MouseArea {
                id: mouseArea
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onEntered: root.selectFromPointer(row.index, row, {
                  x: mouseArea.mouseX,
                  y: mouseArea.mouseY
                })
                onPositionChanged: function(mouse) {
                  root.selectFromPointer(row.index, row, mouse)
                }
                onClicked: {
                  root.cursorActive = true
                  root.selectedIndex = row.index
                  root.activateIndex(row.index, true)
                }
              }
            }
          }

          // File preview pane (file search only).
          Item {
            id: previewPane
            visible: root.previewOn
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            width: rowsArea.previewWidth
            readonly property var info: root.preview && root.preview.path === root.previewPath ? root.preview : null
            readonly property string path: root.previewPath
            readonly property bool isClip: path.indexOf("clip:") === 0
            readonly property string imagePath: isClip ? (info && info.imagePath ? info.imagePath : "") : (root.isImagePath(path) ? path : "")
            readonly property bool isImage: imagePath.length > 0
            readonly property string kind: info && !isClip ? info.kind || "" : ""
            readonly property bool isTextKind: kind === "code" || kind === "text" || kind === "markdown" || kind === "dir"
            readonly property string picture: isImage ? root.fileUri(imagePath) : info && info.thumb ? root.fileUri(info.thumb)
              : kind === "binary" ? "file://" + root.thumbnailFor(path) : ""   // office files etc.: Nautilus' thumbnail if any
            property real t: 0
            onPathChanged: { t = 0; previewIn.restart() }
            NumberAnimation { id: previewIn; target: previewPane; property: "t"; to: 1; duration: Motion.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }

            Rectangle {
              anchors.left: parent.left
              anchors.top: parent.top
              anchors.bottom: parent.bottom
              width: Style.spacing.hairline
              color: Util.alpha(root.foreground, 0.12)
            }

            Item {
              id: previewBody
              anchors.fill: parent
              anchors.leftMargin: Style.space(14)
              anchors.rightMargin: Style.space(6)
              opacity: previewPane.t
              transform: Translate { x: (1 - previewPane.t) * Motion.edgeOffset }

              // Picture: the image itself, else a cached thumbnail, else text, else the glyph.
              Rectangle {
                id: previewArt
                width: parent.width
                // Whatever the details below leave, so they never slide under the footer.
                height: Math.max(Style.space(96), Math.round(parent.height - previewMeta.implicitHeight - Style.space(12) - Style.space(10)))
                radius: Math.max(0, root.cornerRadius - Style.space(2))
                color: root.answerColors.codeBg
                clip: true

                Image {
                  id: previewImage
                  anchors.fill: parent
                  anchors.margins: Style.space(6)
                  visible: status === Image.Ready
                  source: previewPane.picture
                  sourceSize.width: width * Screen.devicePixelRatio
                  sourceSize.height: height * Screen.devicePixelRatio
                  fillMode: Image.PreserveAspectFit
                  asynchronous: true
                  cache: true
                  smooth: true
                }

                // Code in theme colours, Markdown rendered like an answer.
                Text {
                  id: previewRich
                  readonly property string rich: !previewPane.info ? ""
                    : previewPane.kind === "code" ? previewPane.info.html
                    : previewPane.kind === "markdown" ? Markdown.toHtml(previewPane.info.text.replace(/!\[([^\]]*)\]\([^)]*\)/g, "*[image: $1]*"), root.answerColors) : ""
                  visible: !previewImage.visible && rich.length > 0
                  anchors.fill: parent
                  anchors.margins: Style.space(10)
                  textFormat: Text.RichText
                  text: rich
                  color: root.foreground
                  font.family: previewPane.kind === "markdown" ? root.answerFont : root.fontFamily
                  font.pixelSize: previewPane.kind === "markdown" ? Style.font.bodySmall : Style.font.caption
                  wrapMode: previewPane.kind === "markdown" ? Text.Wrap : Text.NoWrap
                  clip: true
                }

                Text {
                  id: previewText
                  readonly property string plain: !previewPane.info ? ""
                    : previewPane.kind === "dir" ? root.dirListing(previewPane.info) : previewPane.info.text
                  visible: !previewImage.visible && !previewRich.visible && plain.length > 0
                  anchors.fill: parent
                  anchors.margins: Style.space(10)
                  textFormat: Text.PlainText
                  text: plain
                  color: root.foreground
                  opacity: 0.8
                  font.family: root.fontFamily
                  font.pixelSize: previewPane.isClip ? Style.font.bodySmall : Style.font.caption
                  // Copied text reads as prose; file heads keep their lines.
                  wrapMode: previewPane.isClip ? Text.Wrap : Text.NoWrap
                  clip: true
                }

                // Video length on the frame, like a player's badge.
                Rectangle {
                  visible: previewImage.visible && previewPane.kind === "video" && !!previewPane.info && previewPane.info.duration > 0
                  anchors.right: parent.right
                  anchors.bottom: parent.bottom
                  anchors.margins: Style.space(12)
                  width: durationText.implicitWidth + Style.space(12)
                  height: durationText.implicitHeight + Style.space(4)
                  radius: height / 2
                  color: Util.alpha(root.answerColors.codeBg, 0.85)
                  Text {
                    id: durationText
                    anchors.centerIn: parent
                    textFormat: Text.PlainText
                    text: previewPane.info ? "󰐊 " + root.clockText(previewPane.info.duration) : ""
                    color: root.foreground
                    font.family: root.fontFamily
                    font.pixelSize: Style.font.caption
                  }
                }

                Rectangle {
                  visible: previewText.visible || previewRich.visible
                  anchors.left: parent.left
                  anchors.right: parent.right
                  anchors.bottom: parent.bottom
                  height: Style.space(30)
                  gradient: Gradient {
                    GradientStop { position: 0; color: Util.alpha(root.answerColors.codeBg, 0) }
                    GradientStop { position: 1; color: root.answerColors.codeBg }
                  }
                }

                Text {
                  visible: !previewImage.visible && !previewText.visible && !previewRich.visible
                  anchors.centerIn: parent
                  textFormat: Text.PlainText
                  text: previewPane.info && previewPane.info.isDir ? "󰉋" : FileSearch.icon({ name: previewPane.path, dir: false })
                  color: root.selectedText
                  opacity: 0.75
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.displayLarge * 2
                }
              }

              Column {
                id: previewMeta
                anchors.top: previewArt.bottom
                anchors.topMargin: Style.space(12)
                width: parent.width
                spacing: Style.space(5)

                Text {
                  width: parent.width
                  textFormat: Text.PlainText
                  text: previewPane.isClip ? (previewPane.isImage ? "Copied image" : "Copied text") : root.oneLine(previewPane.path.slice(previewPane.path.lastIndexOf("/") + 1))
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.title
                  font.weight: Font.DemiBold
                  elide: Text.ElideMiddle
                  bottomPadding: Style.space(4)
                }

                Repeater {
                  model: {
                    var i = previewPane.info
                    if (previewPane.isClip) {
                      if (!i) return []
                      if (previewPane.isImage) return [["Type", i.mime]].concat(i.capturedAt ? [["Copied", i.capturedAt]] : [])
                      return [["Length", i.chars + " chars · " + i.lines + (i.lines === 1 ? " line" : " lines")]]
                    }
                    var rows = [["Where", FileSearch.location(previewPane.path, Quickshell.env("HOME"))]]
                    if (!i) return rows
                    if (!i.ok) return rows.concat([["", "Can't read this file"]])
                    rows.push(["Type", i.isDir ? "Folder" : (i.lang || i.mime || "Unknown")])
                    var inside = root.previewDetail(i)
                    if (inside) rows.push([i.isDir ? "Items" : i.kind === "image" ? "Size" : i.kind === "pdf" ? "Pages" : i.kind === "video" ? "Video" : i.kind === "audio" ? "Length" : "Lines",
                      i.isDir ? String(i.items) : inside])
                    if (!i.isDir) rows.push([i.kind === "image" ? "File" : "Size", root.humanSize(i.size)])
                    rows.push(["Modified", Qt.formatDateTime(new Date(i.mtime * 1000), "d MMM yyyy, HH:mm") + "  ·  " + root.ago(i.mtime * 1000)])
                    return rows
                  }
                  delegate: Item {
                    required property var modelData
                    width: parent.width
                    height: metaValue.implicitHeight
                    Text {
                      id: metaKey
                      width: Style.space(68)
                      textFormat: Text.PlainText
                      text: modelData[0]
                      color: root.foreground
                      opacity: 0.45
                      font.family: root.fontFamily
                      font.pixelSize: Style.font.bodySmall
                    }
                    Text {
                      id: metaValue
                      anchors.left: metaKey.right
                      anchors.right: parent.right
                      textFormat: Text.PlainText
                      text: root.oneLine(modelData[1])
                      color: root.foreground
                      opacity: 0.85
                      font.family: root.fontFamily
                      font.pixelSize: Style.font.bodySmall
                      elide: Text.ElideMiddle
                    }
                  }
                }
              }
            }
          }

          Column {
            anchors.centerIn: parent
            spacing: Style.space(8)
            visible: displayModel.count === 0 && root.mode !== "input"

            Text {
              text: "󰈉"
              color: root.selectedText
              opacity: 0.8
              font.family: root.fontFamily
              font.pixelSize: Style.font.displayLarge
              horizontalAlignment: Text.AlignHCenter
              width: Style.space(320)
            }

            Text {
              textFormat: Text.PlainText
              text: root.filesOnly(root.filterText.trim()) && !root.filterText.trim().slice(1).trim() ? "Type to search files in ~"
                : root.filterText ? "No matches for “" + root.filterText + "”" : "Nothing here yet"
              color: root.foreground
              opacity: 0.7
              font.family: root.fontFamily
              font.pixelSize: Style.font.title
              horizontalAlignment: Text.AlignHCenter
              width: Style.space(320)
            }
          }
        }

        Item {
          id: answerView
          visible: root.answerOpen
          opacity: 1 - 0.55 * actionsPanel.t
          layer.enabled: actionsPanel.t > 0.01
          layer.effect: MultiEffect { blurEnabled: true; blurMax: 32; blur: actionsPanel.t }
          width: parent.width
          readonly property int maxHeight: Math.min(Style.space(480), panel.height - panel.effectiveCardTop - Style.gapsOut
            - root.contentMargin * 2 - root.headerHeight - root.contentSpacing * 2 - root.footerHeight)
          height: Math.max(Style.space(90), Math.min(maxHeight, answerColumn.implicitHeight))

          Flickable {
            id: answerFlick
            anchors.fill: parent
            anchors.rightMargin: answerScroll.visible ? Style.space(12) : 0
            clip: true
            contentWidth: width
            contentHeight: answerColumn.implicitHeight
            layer.enabled: contentHeight > height + 1
            layer.effect: EdgeFade { view: answerFlick; length: Style.space(24) }
            boundsBehavior: Flickable.StopAtBounds
            onContentHeightChanged: if (root.askFollowTail) contentY = Math.max(0, contentHeight - height)
            onMovementEnded: root.askFollowTail = contentY >= contentHeight - height - 2

            Column {
              id: answerColumn
              width: answerFlick.width
              spacing: Style.space(14)
              topPadding: Style.space(6)
              bottomPadding: Style.space(6)

              Repeater {
                model: askTurns
                delegate: Column {
                  required property string question
                  required property string answer
                  required property int index
                  width: answerColumn.width
                  spacing: Style.space(6)

                  // Each question sits in a tinted box, with a divider above
                  // follow-ups, so a new turn is obvious when scrolling back.
                  Rectangle {
                    visible: index > 0
                    width: parent.width
                    height: 1
                    color: root.foreground
                    opacity: 0.12
                  }

                  Rectangle {
                    width: parent.width
                    height: questionText.implicitHeight
                    radius: Style.space(8)
                    color: root.answerColors.codeBg

                    Text {
                      id: questionText
                      width: parent.width
                      padding: Style.space(8)
                      leftPadding: Style.space(10)
                      rightPadding: Style.space(10)
                      textFormat: Text.PlainText
                      text: question
                      wrapMode: Text.Wrap
                      color: root.foreground
                      // Same face and size as the answer; the box and weight mark the turn.
                      font.family: root.answerFont
                      font.pixelSize: Style.font.heading
                      font.weight: Font.DemiBold
                    }
                  }

                  TextEdit {
                    width: parent.width
                    leftPadding: Style.space(10)
                    rightPadding: Style.space(10)
                    visible: answer.length > 0
                    readOnly: true
                    selectByMouse: true
                    // Clicking/selecting must not steal focus from the search box,
                    // or Escape and the other answer keys stop working.
                    activeFocusOnPress: false
                    textFormat: TextEdit.RichText
                    text: Markdown.toHtml(answer, root.answerColors)
                    wrapMode: TextEdit.Wrap
                    color: root.foreground
                    selectionColor: root.textHighlight
                    selectedTextColor: root.foreground
                    font.family: root.answerFont
                    font.pixelSize: Style.font.heading
                    onLinkActivated: function(link) {
                      if (link.indexOf("copy:") === 0) {
                        root.copyText(Markdown.codeBlocks(answer)[Number(link.slice(5))], "Copied command")
                        return
                      }
                      root.execArgs(["xdg-open", link])
                      root.cancel()
                    }

                    HoverHandler {
                      cursorShape: parent.hoveredLink ? Qt.PointingHandCursor : Qt.IBeamCursor
                    }
                  }
                }
              }
            }
          }

          Rectangle {
            id: answerScroll
            visible: answerFlick.contentHeight > answerFlick.height + 1
            anchors.right: parent.right
            width: Style.space(4)
            radius: width / 2
            color: Util.alpha(root.foreground, 0.35)
            y: answerFlick.visibleArea.yPosition * parent.height
            height: Math.max(Style.space(24), answerFlick.visibleArea.heightRatio * parent.height)
          }
        }

        Item {
          id: footer
          visible: root.showFooter
          width: parent.width
          height: root.footerHeight

          readonly property var selectedRow: root.cursorActive && root.selectedIndex >= 0 && root.selectedIndex < displayModel.count
            ? displayModel.get(root.selectedIndex) : null
          readonly property string enterHint: {
            var r = footer.selectedRow
            if (!r) return "Select"
            if (r.kind === "calc") return "Copy answer"
            if (r.kind === "ask") return "Ask Claude"
            if (r.kind === "chat") return "Open chat"
            if (r.kind === "file") return "Open"
            if (r.kind === "clip") return "Paste"
            if (r.kind === "window") return "Switch to"
            if (r.kind === "web") return "Search"
            if (r.kind === "search") return String(r.action).indexOf("fill:") === 0 ? "Type search" : "Search " + r.detail.replace(/^Search /, "").replace(/ · .*$/, "")
            if (r.kind === "menu" || r.kind === "link") return "Open"
            if (r.kind === "app") return "Launch"
            return root.dmenuActive ? "Select" : "Run"
          }

          Rectangle {
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.topMargin: -Math.round(root.contentSpacing / 2)
            height: Style.spacing.hairline
            color: Util.alpha(root.foreground, 0.12)
          }

          Text {
            anchors.left: parent.left
            anchors.leftMargin: Style.space(8)
            anchors.verticalCenter: parent.verticalCenter
            textFormat: Text.PlainText
            text: root.answerOpen ? "󰚩  " + root.askStatus : root.shownTotal + (root.shownTotal === 1 ? " result" : " results")
            color: root.foreground
            opacity: 0.7
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
          }

          Text {
            anchors.right: parent.right
            anchors.rightMargin: Style.space(8)
            anchors.verticalCenter: parent.verticalCenter
            textFormat: Text.PlainText
            text: root.answerOpen
              ? (root.filterText ? "Ask follow-up ↵   " : (askProc.running ? "" : "Copy ↵   "))
                + "Terminal ctrl↵   " + (askProc.running ? "Stop esc" : "Back esc")
              : root.actionsOpen ? "Run ↵   " + (root.actionsParent ? "Back esc" : "Close esc")
              : footer.enterHint + " ↵   "
              + (root.dmenuActive ? "" : "Actions ctrl K   ")
              + (root.activeMenu !== "root" && !root.filterText && !root.dmenuActive ? "Back ⌫   " : "")
              + (root.dmenuActive ? "" : "Ask tab   ")
              + "Close esc"
            color: root.foreground
            opacity: 0.7
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
          }
        }
      }

      // Click anywhere else on the card while the action panel is up: close it.
      MouseArea {
        anchors.fill: parent
        z: 29
        enabled: root.actionsOpen
        visible: enabled
        onClicked: root.closeActions()
      }

      // Ctrl+K action panel: a small popover that slides in from the right
      // above the footer. Opaque theme tint so the rows behind never bleed.
      Rectangle {
        id: actionsPanel
        z: 30
        property real t: root.actionsOpen ? 1 : 0
        Behavior on t {
          NumberAnimation {
            duration: root.actionsOpen ? Motion.inMs : Motion.out
            easing.type: Easing.BezierSpline
            easing.bezierCurve: root.actionsOpen ? Motion.bloom : Motion.leave
          }
        }
        visible: t > 0.01
        opacity: Math.min(1, t * 1.6)
        readonly property int rowH: Style.space(34)
        readonly property int headH: Style.space(30)
        // As many rows as fit between the search field and the footer (at
        // least 3); the rest scroll. Keeps the panel off the search field.
        readonly property int maxRows: Math.max(3, Math.min(9, Math.floor((card.height - card.contentTopInset - card.contentBottomInset
          - root.headerHeight - root.contentSpacing - root.footerHeight - Style.space(16) - headH) / rowH)))
        width: Math.min(Style.space(320), parent.width - Style.space(40))
        height: headH + Math.min(maxRows, Math.max(1, root.actionsShown.length)) * rowH + Style.space(10)
        anchors.right: parent.right
        anchors.rightMargin: card.contentRightInset + Style.space(6) - (1 - t) * Motion.edgeOffset * 2
        anchors.bottom: parent.bottom
        anchors.bottomMargin: card.contentBottomInset + root.footerHeight + Style.space(6)
        transform: Scale {
          origin.x: actionsPanel.width
          origin.y: actionsPanel.height
          xScale: Motion.edgeFrom + (1 - Motion.edgeFrom) * actionsPanel.t
          yScale: xScale
        }
        radius: root.cornerRadius
        // The card itself shows through (same tint, same real blur), with a
        // faint light lift so the panel reads lighter, never darker. The rows
        // behind it dim instead (rowsArea / answerView opacity).
        color: Util.alpha(root.foreground, 0.05)
        border.width: Style.spacing.hairline
        border.color: Util.alpha(root.foreground, 0.14)

        // Swallow clicks so the closer behind doesn't see them.
        MouseArea { anchors.fill: parent }

        Text {
          id: actionsHead
          x: Style.space(12)
          width: parent.width - Style.space(24)
          height: actionsPanel.headH
          verticalAlignment: Text.AlignVCenter
          textFormat: Text.PlainText
          text: root.oneLine(root.actionsFilter ? root.actionsFilter : root.actionsTitle)
          color: root.foreground
          opacity: root.actionsFilter ? 0.9 : 0.5
          font.family: root.fontFamily
          font.pixelSize: Style.font.bodySmall
          font.weight: root.actionsFilter ? Font.Normal : Font.DemiBold
          elide: Text.ElideRight
        }

        ListView {
          id: actionsList
          anchors.top: actionsHead.bottom
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.bottom: parent.bottom
          anchors.margins: Style.space(5)
          anchors.topMargin: 0
          clip: true
          interactive: false
          model: root.actionsShown
          layer.enabled: contentHeight > height + 1
          layer.effect: EdgeFade { view: actionsList; length: Style.space(18) }
          currentIndex: root.actionsIndex
          onCurrentIndexChanged: positionViewAtIndex(currentIndex, ListView.Contain)

          delegate: Rectangle {
            id: actRow
            required property var modelData
            required property int index
            readonly property bool current: index === root.actionsIndex
            width: ListView.view.width
            height: actionsPanel.rowH
            radius: Math.max(0, root.cornerRadius - Style.space(4))
            color: current ? root.highlightFill : "transparent"
            // Rows slide in one after another behind the panel's bloom.
            property real t: 0
            opacity: t
            transform: Translate { x: (1 - actRow.t) * Motion.edgeOffset }
            Component.onCompleted: actIn.restart()
            Connections { target: root; function onActionsSerialChanged() { actRow.t = 0; actIn.restart() } }
            SequentialAnimation {
              id: actIn
              PauseAnimation { duration: Motion.delay(actRow.index) }
              NumberAnimation { target: actRow; property: "t"; to: 1; duration: Motion.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }
            }

            readonly property color ink: actRow.modelData.danger && root.themePalette.red && !current ? root.themePalette.red : (current ? root.selectedText : root.foreground)

            Text {
              id: actIcon
              x: Style.space(8)
              width: Style.space(22)
              anchors.verticalCenter: parent.verticalCenter
              horizontalAlignment: Text.AlignHCenter
              textFormat: Text.PlainText
              text: actRow.modelData.icon || ""
              color: actRow.ink
              font.family: root.fontFamily
              font.pixelSize: Style.font.title
            }
            Text {
              anchors.left: actIcon.right
              anchors.leftMargin: Style.space(8)
              anchors.right: actHint.left
              anchors.rightMargin: Style.space(8)
              anchors.verticalCenter: parent.verticalCenter
              textFormat: Text.PlainText
              text: root.oneLine(actRow.modelData.label)
              color: actRow.ink
              font.family: root.fontFamily
              font.pixelSize: Style.font.body
              elide: Text.ElideRight
            }
            Text {
              id: actHint
              anchors.right: parent.right
              anchors.rightMargin: Style.space(10)
              anchors.verticalCenter: parent.verticalCenter
              textFormat: Text.PlainText
              text: actRow.modelData.liveHint === "backdrop" ? root.backdropLabel()
                : actRow.modelData.liveHint === "backdropAuto" ? (root.backdropChoice ? "" : "on")
                : actRow.modelData.liveHint === "petals" ? root.petalModeNames[root.petalMode]
                : actRow.modelData.hint || root.keysHint(actRow.modelData.keys)
              color: actRow.current ? root.selectedText : root.foreground
              opacity: 0.45
              font.family: root.fontFamily
              font.pixelSize: Style.font.caption
            }
            MouseArea {
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: Qt.PointingHandCursor
              // Only real pointer movement selects, never a row sliding under a still cursor.
              onPositionChanged: root.actionsIndex = actRow.index
              onClicked: root.runActionAt(actRow.index)
            }
          }
        }
      }

      // One soft band of light across the card as it opens (never on close).
      TM.Sweep {
        id: cardSweep
        anchors.topMargin: root.cornerRadius
        anchors.bottomMargin: root.cornerRadius
        tint: root.foreground
      }
    }

    // Kaomoji bubble in the gap above the card, left of Ganyu. It never covers
    // a row. It pops in again whenever her mood changes.
    Rectangle {
      id: moodBubble
      readonly property var faces: ({ idle: "( ˘ω˘ )", typing: "(•̀ᴗ•́)و", thinking: "(・・ )?", answered: "(๑˃ᴗ˂)ﻭ", none: "(´・ω・`)" })
      readonly property string message: {
        var q = root.filterText.trim()
        switch (root.mood) {
        case "typing": if (root.filesOnly(q) && !q.slice(1).trim()) return "type a file name"
          return root.shownTotal + (root.shownTotal === 1 ? " result" : " results")
        case "thinking": return root.askStatus.charAt(0).toLowerCase() + root.askStatus.slice(1)
        case "answered": return root.askStatus === "Done" ? "done! ↵ copies" : root.askStatus.charAt(0).toLowerCase() + root.askStatus.slice(1)
        case "none": return root.answerOpen ? root.askStatus : "nothing for “" + (q.length > 18 ? q.slice(0, 17) + "…" : q) + "” · tab asks Claude"
        default: return root.recents.length > 0 ? "ready · ctrl 1–" + Math.min(6, root.recents.length) + " opens a Recent" : "ready"
        }
      }
      property real popIn: 0
      // A mood change re-pops from part-way (no blink); opening starts from
      // nothing, just after Ganyu has risen into place.
      property real popFrom: 0.6
      property int popDelay: 0
      function pop(fromZero) {
        popFrom = fromZero ? 0 : Math.min(popIn, 0.6)
        popDelay = fromZero ? Motion.delay(4) + Motion.inFade : 0
        bubblePop.restart()
      }
      visible: root.showArt
      z: 20
      width: bubbleRow.implicitWidth + Style.space(22)
      height: bubbleRow.implicitHeight + Style.space(10)
      radius: Style.space(12)
      color: root.background
      border.width: 1
      border.color: Qt.rgba(root.selectedText.r, root.selectedText.g, root.selectedText.b, 0.4)
      x: artPanel.x - width - Style.space(12) + Style.space(8) * (1 - popIn)
      y: card.y - Math.round(root.artPeek * 0.55) - height / 2
      opacity: card.opacity * (popFrom === 0 ? Math.min(1, popIn * 1.6) : 1)
      scale: 0.96 + 0.04 * popIn
      transformOrigin: Item.Right
      SequentialAnimation {
        id: bubblePop
        PropertyAction { target: moodBubble; property: "popIn"; value: moodBubble.popFrom }
        PauseAnimation { duration: moodBubble.popDelay }
        NumberAnimation { target: moodBubble; property: "popIn"; to: 1; duration: Motion.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.bloom }
      }
      Connections {
        target: cardMotion
        function onOpening() { moodBubble.pop(true) }
      }
      // Tail pointing at Ganyu, clipped to outside the bubble so the
      // see-through colour never doubles up where they overlap.
      Item {
        x: parent.width
        width: Style.space(7)
        height: parent.height
        clip: true
        Rectangle {
          width: Style.space(9)
          height: width
          rotation: 45
          color: moodBubble.color
          anchors.verticalCenter: parent.verticalCenter
          x: -width / 2 - 1
        }
      }
      Row {
        id: bubbleRow
        anchors.centerIn: parent
        spacing: Style.space(6)
        Text {
          textFormat: Text.PlainText
          text: moodBubble.faces[root.mood] || ""
          color: root.selectedText
          font.family: root.answerFont
          font.pixelSize: Style.font.body
        }
        Text {
          textFormat: Text.PlainText
          text: moodBubble.message
          color: root.foreground
          font.family: root.answerFont
          font.pixelSize: Style.font.body
        }
      }
    }

    // Three accent sparkles around her head when an answer finishes.
    Item {
      id: sparkles
      visible: root.showArt
      z: 21
      x: artPanel.x
      y: artPanel.y
      function fire() { for (var i = 0; i < sparkleRep.count; i++) sparkleRep.itemAt(i).go() }
      Repeater {
        id: sparkleRep
        model: [[-6, 6], [10, -10], [24, 10]]
        Text {
          id: spark
          required property var modelData
          required property int index
          property real k: 0
          property real drift: 0
          textFormat: Text.PlainText
          text: "✦"
          color: root.selectedText
          font.pixelSize: Style.font.body
          x: Style.space(modelData[0]) - drift
          y: Style.space(modelData[1])
          opacity: card.opacity * k
          scale: 0.2 + 0.8 * Math.min(1, k * 1.2)
          function go() { sparkAnim.restart() }
          SequentialAnimation {
            id: sparkAnim
            PropertyAction { target: spark; property: "k"; value: 0 }
            PropertyAction { target: spark; property: "drift"; value: 0 }
            PauseAnimation { duration: spark.index * Motion.stagger * 5 }
            NumberAnimation { target: spark; property: "k"; to: 1; duration: Motion.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.bloom }
            PauseAnimation { duration: Motion.move }
            ParallelAnimation {
              NumberAnimation { target: spark; property: "k"; to: 0; duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.leave }
              NumberAnimation { target: spark; property: "drift"; to: Style.space(6); duration: Motion.light; easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.flow }
            }
          }
        }
      }
    }

  }
}
