function stripJsonc(raw) {
  return String(raw || "")
    .replace(/^\s*\/\/[^\n]*(\n|$)/gm, "")
    .replace(/,(\s*[}\]])/g, "$1")
}

function normalizeAliases(value) {
  if (Array.isArray(value)) return value.filter(function(v) { return v })
  if (typeof value === "string" && value) return [value]
  return []
}

function normalizeItem(id, raw) {
  var value = raw || {}
  var aliases = normalizeAliases(value.aliases)
  var parent = value.parent
  if (parent === undefined)
    parent = id.indexOf(".") >= 0 ? id.split(".").slice(0, -1).join(".") : "root"
  if (id === "root") parent = ""

  var kind = value.action ? "action" : (value.target ? "link" : "menu")

  return {
    id: id,
    parent: parent,
    kind: kind,
    icon: value.icon || "",
    iconFont: value.iconFont || "",
    label: value.label || id,
    title: value.title || "",
    target: value.target || "",
    description: value.description || "",
    action: value.action || "",
    provider: value.provider || "",
    aliases: aliases,
    when: value.when || "",
    checked: value.checked || ""
  }
}

function parseMenuJsonc(raw) {
  var stripped = stripJsonc(raw)
  if (!stripped.trim()) return []

  var parsed
  try {
    parsed = JSON.parse(stripped)
  } catch (e) {
    return []
  }
  if (typeof parsed !== "object" || parsed === null) return []

  var source = (parsed.items && typeof parsed.items === "object" && !Array.isArray(parsed.items))
    ? parsed.items
    : parsed
  var out = []
  for (var id in source) {
    var entry = source[id]
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue
    out.push(normalizeItem(id, entry))
  }
  return out
}

function mergeMenuSources(defaultItems, userItems) {
  var nextItems = ({})
  var nextOrder = []
  var sources = [defaultItems || [], userItems || []]

  for (var s = 0; s < sources.length; s++) {
    var src = sources[s]
    for (var i = 0; i < src.length; i++) {
      var entry = src[i]
      if (!entry || !entry.id) continue
      if (!nextItems[entry.id]) nextOrder.push(entry.id)
      var prior = nextItems[entry.id] || {}
      var merged = {}
      for (var k in prior) merged[k] = prior[k]
      for (var k2 in entry) merged[k2] = entry[k2]
      merged.id = entry.id
      nextItems[entry.id] = merged
    }
  }

  if (!nextItems.root) {
    nextItems.root = { id: "root", parent: "", kind: "menu", icon: "", iconFont: "", label: "Go", title: "", target: "", description: "", aliases: [], when: "", checked: "", action: "", provider: "" }
    nextOrder.unshift("root")
  }
  for (var k3 = 0; k3 < nextOrder.length; k3++) nextItems[nextOrder[k3]].order = k3

  return {
    items: nextItems,
    itemOrder: nextOrder
  }
}

// Both merges below return fresh items/itemOrder objects for the caller to
// assign in one go. They must never write into the maps they are handed: those
// live in QML `var` properties, and an in-place write into such an object is
// occasionally dropped by the engine — the key lands with an undefined value.
// A lost write used to leave an id in itemOrder with no item behind it, and
// the next merge then kept that orphan and appended a second row for the same
// app, so the launcher listed it twice (and again on every later rescan).

// Swaps every app row for the current set. Rows keep the order they arrive in;
// ids already claimed (including duplicate desktop ids) are listed once.
function mergeAppRows(items, itemOrder, appRows) {
  var source = items || ({})
  var order = Array.isArray(itemOrder) ? itemOrder : []
  var rows = Array.isArray(appRows) ? appRows : []
  var nextItems = ({})
  var nextOrder = []

  for (var i = 0; i < order.length; i++) {
    var id = order[i]
    var existing = source[id]
    // Orphans (an id with no item) are dropped rather than carried forward,
    // so a single lost write cannot compound into a duplicate row.
    if (!existing || existing.kind === "app") continue
    nextItems[id] = existing
    nextOrder.push(id)
  }

  for (var j = 0; j < rows.length; j++) {
    var row = rows[j]
    if (!row || !row.id || nextItems[row.id]) continue
    row.order = nextOrder.length
    nextItems[row.id] = row
    nextOrder.push(row.id)
  }

  return { items: nextItems, itemOrder: nextOrder }
}

// Swaps the rows one provider contributed, leaving every other item untouched.
// Rows carry the id of the submenu that produced them, so a provider that runs
// again drops its previous batch — a plugin that was just enabled disappears
// from the Enable list — without disturbing static children declared in JSONC.
function swapProviderRows(items, itemOrder, menuId, rows) {
  var source = items || ({})
  var order = Array.isArray(itemOrder) ? itemOrder : []
  var incoming = Array.isArray(rows) ? rows : []
  var nextItems = ({})
  var nextOrder = []

  for (var i = 0; i < order.length; i++) {
    var id = order[i]
    var existing = source[id]
    if (!existing || existing.providerMenu === menuId) continue
    nextItems[id] = existing
    nextOrder.push(id)
  }

  for (var j = 0; j < incoming.length; j++) {
    var row = incoming[j]
    if (!row || !row.id || nextItems[row.id]) continue
    row.providerMenu = menuId
    row.order = nextOrder.length
    nextItems[row.id] = row
    nextOrder.push(row.id)
  }

  return { items: nextItems, itemOrder: nextOrder }
}

function item(items, id) {
  return items && items[id] ? items[id] : null
}

// Routes may name a real id (`system`, `setup.power`) or an alias declared in
// JSONC (`power-menu`, `settings`). An exact id beats any alias, and app rows
// are never routable: their aliases carry .desktop Keywords and GenericName
// for search, so an installed application could otherwise shadow a menu route
// (htop ships `Keywords=system;...`). Unknown strings fall through as the
// literal input so misspellings still attempt to open that id.
function resolveRoute(items, itemOrder, input) {
  var raw = String(input || "").toLowerCase().replace(/_/g, "-")
  if (!raw || raw === "go" || raw === "menu") return "root"
  if (item(items, raw)) return raw
  var order = Array.isArray(itemOrder) ? itemOrder : []
  for (var i = 0; i < order.length; i++) {
    var entry = item(items, order[i])
    if (!entry || entry.kind === "app" || !entry.aliases) continue
    for (var j = 0; j < entry.aliases.length; j++) {
      var alias = String(entry.aliases[j] || "").toLowerCase().replace(/_/g, "-")
      if (alias === raw) return entry.id
    }
  }
  return raw
}

function slugify(value) {
  return String(value || "").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "") || "item"
}

function depthFor(items, id) {
  var depth = 0
  var current = item(items, id)
  var guard = 0

  while (current && current.parent && current.parent !== "root" && guard < 32) {
    depth += 1
    current = item(items, current.parent)
    guard += 1
  }

  return depth
}

function pathFor(items, id) {
  var labels = []
  var current = item(items, id)
  var guard = 0

  while (current && current.id !== "root" && guard < 32) {
    labels.unshift(current.label)
    current = item(items, current.parent)
    guard += 1
  }

  return labels.join(" › ")
}

function parentPathFor(items, id) {
  var entry = item(items, id)
  if (!entry || !entry.parent || entry.parent === "root") return ""
  return pathFor(items, entry.parent)
}

function isDescendantOf(items, id, ancestorId) {
  if (ancestorId === "root") return id !== "root"

  var current = item(items, id)
  var guard = 0
  while (current && current.parent && guard < 32) {
    if (current.parent === ancestorId) return true
    current = item(items, current.parent)
    guard += 1
  }

  return false
}

// Children by parent and visibility by id, built once per change of the menu
// (Menu.qml calls invalidate() whenever items, itemOrder or whenResults change).
// Without it every search scanned the whole order once per menu row, recursively.
var _cache = null

function invalidate() {
  _cache = null
}

function cacheFor(items, itemOrder) {
  if (_cache) return _cache
  var children = {}
  var order = Array.isArray(itemOrder) ? itemOrder : []
  for (var i = 0; i < order.length; i++) {
    var entry = item(items, order[i])
    if (!entry) continue
    if (!children[entry.parent]) children[entry.parent] = []
    children[entry.parent].push(entry)
  }
  _cache = { children: children, visible: {} }
  return _cache
}

function childCount(items, itemOrder, id) {
  var list = cacheFor(items, itemOrder).children[id]
  return list ? list.length : 0
}

function isVisible(items, itemOrder, whenResults, entry, depth) {
  if (!entry) return false
  if (entry.when && whenResults && whenResults[entry.id] === false) return false
  if (entry.kind !== "menu" && entry.kind !== "link") return true
  if (entry.provider) return true

  var cache = cacheFor(items, itemOrder)
  if (cache.visible.hasOwnProperty(entry.id)) return cache.visible[entry.id]
  var guard = depth || 0
  if (guard >= 32) return false
  cache.visible[entry.id] = false   // a cycle reads as hidden, as before

  var target = entry.kind === "link" ? entry.target : entry.id
  var list = cache.children[target] || []
  var shown = false
  for (var i = 0; i < list.length && !shown; i++) {
    if (isVisible(items, itemOrder, whenResults, list[i], guard + 1)) shown = true
  }
  cache.visible[entry.id] = shown
  return shown
}

function labelFor(entry, checkedResults) {
  if (!entry) return ""
  if (entry.checked && checkedResults && checkedResults[entry.id]) return entry.label + " ✓"
  return entry.label
}

function searchableToken(value) {
  return String(value || "").replace(/[._-]+/g, " ")
}

function leafIdFor(id) {
  var parts = String(id || "").split(".")
  return parts.length > 0 ? parts[parts.length - 1] : id
}

// Built once per entry object and kept on it (entries are rebuilt, never
// edited, so the cache can't go stale): typing used to rebuild every name.
function nameSearchText(entry) {
  if (!entry) return ""
  if (entry._nameText !== undefined && entry._nameLabel === entry.label) return entry._nameText
  var aliases = []
  var values = Array.isArray(entry.aliases) ? entry.aliases : []
  for (var i = 0; i < values.length; i++) aliases.push(searchableToken(values[i]))
  var text = [entry.label, searchableToken(leafIdFor(entry.id)), aliases.join(" ")].join(" ").toLowerCase()
  entry._nameText = text
  entry._nameLabel = entry.label
  entry._nameWords = null
  return text
}

function nameWords(entry) {
  var text = nameSearchText(entry)
  if (!entry._nameWords) entry._nameWords = text.split(/[^a-z0-9]+/)
  return entry._nameWords
}

function termInSearchWords(term, text) {
  var words = String(text || "").toLowerCase().split(/\s+/)
  for (var i = 0; i < words.length; i++) {
    if (words[i] === term) return true
  }
  return false
}

function descriptionTextMatches(query, text) {
  var terms = String(query || "").toLowerCase().trim().split(/\s+/)
  for (var i = 0; i < terms.length; i++) {
    if (terms[i] && !termInSearchWords(terms[i], text)) return false
  }
  return true
}

function matchesQuery(entry, query, visible) {
  if (!entry || entry.id === "root") return false
  if (!visible) return false

  var nameText = nameSearchText(entry)
  var descriptionText = String(entry.description || "").toLowerCase()
  var terms = queryTerms(query)

  for (var i = 0; i < terms.length; i++) {
    if (!terms[i]) continue
    if (nameText.indexOf(terms[i]) >= 0) continue
    if (termInSearchWords(terms[i], descriptionText)) continue
    return false
  }

  return true
}

// ------------------------------------------------------------------ matching
//
// The question: does this query match this entry's name, and how well?
// Tiers, best first; frecency and small tie-breaks move a row inside its tier
// but never across one (tiers are 100 000 apart, everything else < 15 000):
//    0  the exact label            10  a prefix of the label
//   20  a later word starts with it, or it spells the word starts ("vsc")
//   30  inside the label           40  inside an alias or the id
//   60  every word in the description
//   85  its letters in order in the label, first on a word start ("sptfy" →
//       SPoTiFY); 88 the same in an alias or the id
//   92  one typo away (4–6 letters), two (7+): "termnial" → terminal
var TIER = { EXACT: 0, PREFIX: 10, WORD: 20, CONTAINS: 30, NAME: 40, DESC: 60, OTHER: 80, SUBSEQ: 85, SUBSEQ_NAME: 88, EDIT: 92 }

function tierScore(items, entry, tier, penalty) {
  var adjust = 0
  if (entry.kind === "menu" || entry.kind === "link") adjust = -2
  // App rows sort after all menu items, so they lose the tiebreak below to an
  // equal match. Outrank those, but stay inside the tier so better ones win.
  if (entry.kind === "app") adjust = -5
  return tier * 100000 + (adjust + (penalty || 0)) * 1000 + depthFor(items, entry.id) * 25 + Math.min(entry.order || 0, 999)
}

// Word starts of the label, camelCase humps included: "Visual Studio Code"
// → "vsc", "LibreOffice Calc" → "loc".
function labelWords(entry) {
  if (entry._labelWords && entry._nameLabel === entry.label) return entry._labelWords
  nameSearchText(entry)
  var words = String(entry.label || "").replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase().split(/[^a-z0-9]+/).filter(function(w) { return w })
  entry._labelWords = words
  entry._acronym = words.map(function(w) { return w.charAt(0) }).join("")
  return words
}
function acronymOf(entry) { labelWords(entry); return entry._acronym }
function laterWordStarts(entry, needle) {
  var words = labelWords(entry)
  for (var i = 1; i < words.length; i++) if (words[i].indexOf(needle) === 0) return true
  return false
}

// Which characters of a text start a word (after a space, dash, dot...).
function startsOf(text) {
  var starts = []
  for (var i = 0; i < text.length; i++) starts.push(i === 0 || !/[a-z0-9]/.test(text.charAt(i - 1)) ? 1 : 0)
  return starts
}
// The letters that start its words, in order: "visual studio code" → "vsc".
function headsOf(text, starts) {
  var heads = ""
  for (var i = 0; i < text.length; i++) if (starts[i]) heads += text.charAt(i)
  return heads
}
// The lowercase label and the full name (label, id, aliases), each with its
// word starts, cached on the entry.
function fuzzyTexts(entry) {
  var name = nameSearchText(entry)
  if (entry._fz && entry._fz.name === name) return entry._fz
  var label = String(entry.label || "").toLowerCase()
  var labelStarts = startsOf(label)
  var nameStarts = startsOf(name)
  entry._fz = { label: label, labelStarts: labelStarts, labelHeads: headsOf(label, labelStarts),
    name: name, nameStarts: nameStarts, nameHeads: headsOf(name, nameStarts) }
  return entry._fz
}

// Best in-order placement of `q` in `text`: each letter 1, on a word start
// +2, right after the previous letter +2; every skipped character -0.3. The
// first letter must sit on a word start. A two-letter query also needs its
// second letter adjacent or on a word start ("st" is not s…t anywhere).
// Returns the score (at most 3 per letter); below zero, the gaps outweigh
// the hits (letters scattered across a long name) and it is no match.
var GAP = 0.3
var NEG = -1e9
var _prev = []
var _cur = []
function subsequenceScore(q, text, starts, heads) {
  var n = text.length
  var m = q.length
  // Most names fail here, before any table: no word starts with the letter.
  if (heads !== undefined && heads.indexOf(q.charAt(0)) < 0) return -1
  // Two letters (adjacent pairs already matched as plain text): both on word
  // starts, in order, e.g. "gc" in "google chrome".
  if (m === 2 && heads !== undefined) {
    var h = heads.indexOf(q.charAt(0))
    return h >= 0 && heads.indexOf(q.charAt(1), h + 1) >= 0 ? 6 : -1
  }
  var pos = -1
  for (var g = 0; g < m; g++) {
    pos = text.indexOf(q.charAt(g), pos + 1)
    if (pos < 0) return -1
  }
  var prev = _prev
  var cur = _cur
  var c0 = q.charCodeAt(0)
  for (var j = 0; j < n; j++) prev[j] = text.charCodeAt(j) === c0 && starts[j] ? 3 : NEG
  for (var i = 1; i < m; i++) {
    var c = q.charCodeAt(i)
    var run = NEG
    var alive = false
    for (j = 0; j < n; j++) {
      var v = NEG
      if (j > 0 && text.charCodeAt(j) === c) {
        if (prev[j - 1] > NEG / 2) v = prev[j - 1] + 3
        if (run > NEG / 2 && (m > 2 || starts[j])) v = Math.max(v, run + 1 + (starts[j] ? 2 : 0))
      }
      cur[j] = v
      if (v > NEG / 2) alive = true
      if (j >= 1) run = Math.max(run - GAP, prev[j - 1] - GAP)
    }
    if (!alive) return -1
    var t = prev; prev = cur; cur = t
  }
  var best = NEG
  for (j = 0; j < n; j++) if (prev[j] > best) best = prev[j]
  return best > NEG / 2 ? best : -1
}

// In order from some word start, found with indexOf only (no table): for
// the long hidden text, whose hits rank in their own lower tier anyway. The
// same limit as the table: no more skipped letters than the hits can carry.
function inOrderFromWordStart(q, text, starts, heads) {
  if (heads.indexOf(q.charAt(0)) < 0) return false
  var m = q.length
  var maxSkipped = Math.floor((m + 2) / GAP)
  var from = 0
  while (true) {
    var p = text.indexOf(q.charAt(0), from)
    if (p < 0) return false
    from = p + 1
    if (!starts[p]) continue
    var pos = p
    for (var i = 1; i < m && pos >= 0; i++) pos = text.indexOf(q.charAt(i), pos + 1)
    if (pos < 0) return false
    if (pos - p + 1 - m <= maxSkipped) return true
  }
}

// Edit distance (missing, extra, wrong or swapped letter) from `term` to the
// closest start of `word`, if it is at most `k`; else -1.
var _d0 = []
var _d1 = []
var _d2 = []
function prefixDistance(term, word, k) {
  var n = term.length
  var m = Math.min(word.length, n + k)
  if (m < n - k) return -1
  // Three rolling rows, reused: no allocation per word.
  var prev2 = _d0
  var prev = _d1
  var cur = _d2
  for (var j = 0; j <= m; j++) prev[j] = j
  for (var i = 1; i <= n; i++) {
    cur[0] = i
    var rowMin = i
    var a = term.charCodeAt(i - 1)
    for (j = 1; j <= m; j++) {
      var b = word.charCodeAt(j - 1)
      var v = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a === b ? 0 : 1))
      if (i > 1 && j > 1 && a === word.charCodeAt(j - 2) && term.charCodeAt(i - 2) === b) v = Math.min(v, prev2[j - 2] + 1)
      cur[j] = v
      if (v < rowMin) rowMin = v
    }
    if (rowMin > k) return -1
    var spare = prev2
    prev2 = prev
    prev = cur
    cur = spare
  }
  var best = -1
  for (j = Math.max(0, n - k); j <= m; j++) if (prev[j] <= k && (best < 0 || prev[j] < best)) best = prev[j]
  return best
}
function nearPrefix(term, word) { return prefixDistance(term, word, 1) >= 0 }

// The score of an entry that failed the plain match (matchesQuery), or -1.
// Each word of the query must land somehow; the weakest decides the tier.
// One keystroke asks this of every entry with the same query: split it once.
var _termsFor = null
var _terms = []
function queryTerms(query) {
  if (query !== _termsFor) {
    _termsFor = query
    _terms = String(query || "").toLowerCase().trim().split(/\s+/).filter(function(t) { return t })
  }
  return _terms
}

function fuzzyScore(items, entry, query, visible) {
  if (!entry || entry.id === "root" || !visible) return -1
  var terms = queryTerms(query)
  if (terms.length === 0) return -1
  if (terms.length === 1 && terms[0].length >= 2 && acronymOf(entry).indexOf(terms[0]) === 0) return tierScore(items, entry, TIER.WORD, 0)
  var nameText = nameSearchText(entry)
  var tier = 0
  var penalty = 0
  for (var i = 0; i < terms.length; i++) {
    var t = terms[i]
    if (nameText.indexOf(t) >= 0) { tier = Math.max(tier, TIER.NAME); continue }
    if (t.length >= 2) {
      // The visible label first: a hit hidden in an id or alias ranks lower.
      var fz = fuzzyTexts(entry)
      var inLabel = true
      var sq = subsequenceScore(t, fz.label, fz.labelStarts, fz.labelHeads)
      if (sq < 0 && t.length >= 3 && inOrderFromWordStart(t, fz.name, fz.nameStarts, fz.nameHeads)) { inLabel = false; sq = 1.5 * t.length }
      if (sq >= 0) {
        tier = Math.max(tier, inLabel ? TIER.SUBSEQ : TIER.SUBSEQ_NAME)
        penalty = Math.max(penalty, Math.round((1 - Math.min(1, sq / (3 * t.length))) * 9))
        continue
      }
    }
    var k = t.length >= 7 ? 2 : t.length >= 4 ? 1 : 0
    if (!k) return -1
    var words = nameWords(entry)
    var best = -1
    for (var w = 0; w < words.length; w++) {
      var word = words[w]
      if (word.length < t.length - k) continue
      // Cheap gate before the table: the first letter is right, dropped
      // ("potify") or doubled up front; a wrong first letter is rare.
      var w0 = word.charCodeAt(0), t0 = t.charCodeAt(0)
      if (w0 !== t0 && word.charCodeAt(1) !== t0 && w0 !== t.charCodeAt(1)) continue
      var d = prefixDistance(t, word, k)
      if (d >= 0 && (best < 0 || d < best)) best = d
    }
    if (best < 0) return -1
    tier = Math.max(tier, TIER.EDIT)
    penalty = Math.max(penalty, best * 3)
  }
  return tierScore(items, entry, tier, penalty)
}

function searchScore(items, entry, query) {
  var needle = String(query || "").toLowerCase().trim()
  var label = entry.label.toLowerCase()
  var nameText = nameSearchText(entry)
  var descriptionText = String(entry.description || "").toLowerCase()
  var tier = TIER.OTHER

  if (label === needle) tier = entry.parent === "root" ? 2 : 0
  // An installed app whose name contains the query as a whole word ("zen"
  // for Zen Browser) beats exact-labeled menu entries like Install > Zen.
  else if (entry.kind === "app" && label.split(/\s+/).indexOf(needle) >= 0) tier = 0
  else if (label.indexOf(needle) === 0) tier = TIER.PREFIX
  else if (laterWordStarts(entry, needle) || (needle.length >= 2 && acronymOf(entry).indexOf(needle) === 0)) tier = TIER.WORD
  else if (label.indexOf(needle) >= 0) tier = TIER.CONTAINS
  else if (nameText.indexOf(needle) >= 0) tier = TIER.NAME
  else if (descriptionTextMatches(needle, descriptionText)) tier = TIER.DESC

  return tierScore(items, entry, tier, 0)
}

function displayRow(items, itemOrder, checkedResults, entry, detail, score, section) {
  var target = entry.kind === "link" ? entry.target : entry.id
  return {
    itemId: entry.id,
    kind: entry.kind,
    icon: entry.icon,
    iconFont: entry.iconFont || "",
    appIcon: entry.appIcon || "",
    appId: entry.appId || "",
    label: labelFor(entry, checkedResults),
    target: target,
    detail: detail || "",
    path: pathFor(items, entry.id),
    childCount: (entry.kind === "menu" || entry.kind === "link") ? childCount(items, itemOrder, target) : 0,
    action: entry.action || "",
    provider: entry.provider || "",
    score: score || 0,
    section: section || ""
  }
}

// Commands a `checked:` expression reads a value out of. Every sibling row
// asks the same one -- Defaults > Browser has seven rows all comparing
// against `omarchy-default-browser` -- so the batch runs it once and the rows
// read the captured answer.
//
// The capture has to be eager. These are read inside `$(...)`, and a value
// cached while one expression runs lives in that subshell only, so a lazy
// memo never survives to the expression after it.
var GUARD_READERS = [
  "omarchy-channel-current",
  "omarchy-default-agent",
  "omarchy-default-browser",
  "omarchy-default-editor",
  "omarchy-default-terminal",
  "omarchy-dns"
]

// Package and command presence account for most of what the guards ask, and
// asked one at a time they are almost all fork: the shipped menu spends over
// a second on them. Answer them inside the guard process instead. These
// shadow the real commands for the batch only, so they have to agree with
// them everywhere, including for no arguments at all (present is true of
// nothing, missing is not).
//
// `pacman -Q` resolves a name through what installed packages provide, not
// just what they are called -- with gvim installed it reports `vim` as
// present -- so the set has to carry provides too, or `install.editor.vim`
// comes back and offers to install what is already there. A version
// constraint (`bash>=1`) is not a name any set can answer, so it goes to
// pacman itself; no shipped guard writes one.
//
// `pacman -Qi` wraps a long list across continuation lines whenever COLUMNS
// is set in the environment, which a login shell may well have done, so the
// parser follows the indented lines rather than reading the first one and
// dropping half of what is installed.
function guardHelpers() {
  return 'declare -A __omarchy_pkgs=()\n'
    + 'mapfile -t __omarchy_pkg_names < <({ pacman -Qq; LC_ALL=C pacman -Qi'
    + " | awk '/^[A-Za-z]/ { provides = ($0 ~ /^Provides/); sub(/^[^:]*: /, \"\") }"
    + ' provides && $0 != "None" { n = split($0, p, " ");'
    + ' for (i = 1; i <= n; i++) { sub(/[<>=].*/, "", p[i]); print p[i] } }\'; } 2>/dev/null)\n'
    + 'for __omarchy_pkg in "${__omarchy_pkg_names[@]}"; do __omarchy_pkgs[$__omarchy_pkg]=1; done\n'
    + '__omarchy_pkg_has() { [[ -n ${__omarchy_pkgs[$1]-} ]] && return 0; '
    + '[[ $1 == *[\\<\\>=]* ]] && { pacman -Q "$1" &>/dev/null; return; }; return 1; }\n'
    + 'omarchy-pkg-present() { local p; for p in "$@"; do __omarchy_pkg_has "$p" || return 1; done; return 0; }\n'
    + 'omarchy-pkg-missing() { local p; for p in "$@"; do __omarchy_pkg_has "$p" || return 0; done; return 1; }\n'
    + 'omarchy-cmd-present() { local c; for c in "$@"; do command -v "$c" &>/dev/null || return 1; done; return 0; }\n'
    + 'omarchy-cmd-missing() { local c; for c in "$@"; do command -v "$c" &>/dev/null || return 0; done; return 1; }\n'
}

// Substitute the captured answer into the expression rather than shadowing
// the reader with a function. `$(reader)` and the variable holding what it
// printed are interchangeable -- both strip trailing newlines, both split the
// same way unquoted -- while a function would also catch `command -v reader`,
// `VAR=x reader`, and every other form, and answer those wrong. Anything but
// the plain substitution is left alone to run the real command.
function guardPrelude(guards) {
  var prelude = guardHelpers()

  for (var i = 0; i < GUARD_READERS.length; i++) {
    // The guards arrive already substituted, so what marks a reader as wanted
    // is the slot standing in for it, not the call it replaced.
    if (guards.indexOf(guardReaderSlot(i)) < 0) continue
    // `|| :` so a reader that exits nonzero cannot take the batch down with
    // it under a login shell that turned on errexit.
    prelude += "__omarchy_read_" + i + "=$(" + GUARD_READERS[i] + " 2>/dev/null) || :\n"
  }

  return prelude
}

function guardReaderSlot(index) {
  return "${__omarchy_read_" + index + "}"
}

function substituteGuardReaders(expression) {
  for (var i = 0; i < GUARD_READERS.length; i++)
    expression = expression.split("$(" + GUARD_READERS[i] + ")").join(guardReaderSlot(i))

  return expression
}

function guardLine(id, tag, expression) {
  return "if { " + substituteGuardReaders(expression) + "; } >/dev/null 2>&1; then echo "
    + id + ":" + tag + ":1; else echo " + id + ":" + tag + ":0; fi\n"
}

// One bash script for every `when:` and `checked:` in the menu, reporting
// `<id>:<w|c>:<0|1>` per line. Speed is the whole point: the menu opens on
// the last evaluation's answers, so however long this takes is how long a row
// can contradict the state it describes.
// Every open re-evaluates the guards, and the script only depends on the items
// map, which is replaced (never edited for guards) when the menu changes.
var _guardItems = null
var _guardText = ""
function guardScript(items) {
  if (items && items === _guardItems) return _guardText
  _guardText = buildGuardScript(items)
  _guardItems = items || null
  return _guardText
}

function buildGuardScript(items) {
  var guards = ""
  var ids = Object.keys(items || {})

  for (var i = 0; i < ids.length; i++) {
    var entry = items[ids[i]]
    if (!entry) continue
    if (entry.when) guards += guardLine(ids[i], "w", entry.when)
    if (entry.checked) guards += guardLine(ids[i], "c", entry.checked)
  }

  return guards ? guardPrelude(guards) + guards : ""
}

if (typeof module !== "undefined") {
  module.exports = {
    nearPrefix: nearPrefix, prefixDistance: prefixDistance, subsequenceScore: subsequenceScore, fuzzyScore: fuzzyScore, TIER: TIER,
    guardReaders: GUARD_READERS,
    guardScript: guardScript,
    stripJsonc: stripJsonc,
    normalizeAliases: normalizeAliases,
    normalizeItem: normalizeItem,
    parseMenuJsonc: parseMenuJsonc,
    mergeMenuSources: mergeMenuSources,
    mergeAppRows: mergeAppRows,
    swapProviderRows: swapProviderRows,
    item: item,
    resolveRoute: resolveRoute,
    slugify: slugify,
    depthFor: depthFor,
    pathFor: pathFor,
    parentPathFor: parentPathFor,
    isDescendantOf: isDescendantOf,
    childCount: childCount,
    invalidate: invalidate,
    isVisible: isVisible,
    labelFor: labelFor,
    searchableToken: searchableToken,
    leafIdFor: leafIdFor,
    nameSearchText: nameSearchText,
    termInSearchWords: termInSearchWords,
    descriptionTextMatches: descriptionTextMatches,
    matchesQuery: matchesQuery,
    searchScore: searchScore,
    displayRow: displayRow
  }
}
