.pragma library

// Spotlight/Raycast-style file results for the launcher. `fd` walks $HOME
// (hidden paths and EXCLUDES skipped; gitignored output like out/ is kept so
// generated files are findable) and pipes every hit through stat, so
// each line arrives as "<mtime>\t<type>\t<path>". Ranking is done here: how
// well the name matches first, then the most recently modified.

var EXCLUDES = ["node_modules", "__pycache__", "target", "venv", ".venv", "build", "_build", "dist"]

// Paths pasted from chat or notes: drop wrapping quotes/backticks, trailing
// sentence punctuation, and a leading "~" or "$HOME" (fd matches the full
// /home/... path, so the rest still matches as a substring).
function clean(query) {
  var q = String(query || "").trim()
  q = q.replace(/^[`'"]+|[`'"]+$/g, "")
  q = q.replace(/[.,;:!?)\]]+$/, "")
  q = q.replace(/^(~|\$HOME)(?=\/|$)/, "")
  return q.trim()
}

function terms(query) {
  return clean(query).toLowerCase().split(/\s+/).filter(function(t) { return t })
}

function escapeRegex(text) {
  return text.replace(/[.*+?^${}()|[\]\\\/]/g, "\\$&")
}

// Terms must appear in order within the name: "deque bench" finds
// deque_benchmark_report.pdf.
function pattern(query) {
  return terms(query).map(escapeRegex).join(".*")
}

// A "/" in the query means a path: "reels/out/voices/" lists that folder.
function isPath(query) {
  return clean(query).indexOf("/") >= 0
}

function command(query, limit) {
  var excludes = EXCLUDES.map(function(e) { return "-E " + e }).join(" ")
  var script = 'fd -i -0 --no-ignore-vcs --color never --max-results ' + (limit || 300) + ' ' + excludes
    + (isPath(query) ? ' --full-path' : '')
    + ' -- "$1" "$HOME" 2>/dev/null | xargs -0 -r stat -c "%Y\t%F\t%n" -- 2>/dev/null'
  return ["bash", "-c", script, "thomas-file-search", pattern(query)]
}

function baseName(path) {
  var parts = String(path).split("/")
  return parts[parts.length - 1]
}

function parseLine(line) {
  var parts = String(line || "").split("\t")
  if (parts.length < 3) return null
  // fd prints directories with a trailing slash.
  var path = parts.slice(2).join("\t").replace(/\/+$/, "")
  if (!path) return null
  // The helper sends "file:<tier>" / "directory:<tier>" (its ranking, see
  // files.rs); fd's stat sends "regular file" / "directory" with no tier.
  var kind = /^(.*?)(?::(\d+))?$/.exec(parts[1])
  return { mtime: Number(parts[0]) || 0, dir: kind[1] === "directory", path: path, name: baseName(path),
           tier: kind[2] !== undefined ? Number(kind[2]) : null }
}

// 0 = exact name, 1 = exact stem, 2 = prefix, 3 = starts a word, 4 = elsewhere.
function tier(name, query, path) {
  var needle = terms(query).join(" ")
  if (isPath(query)) {
    var tail = needle.replace(/\/+$/, "")
    return (path || "").toLowerCase().slice(-tail.length) === tail ? 0 : 4
  }
  var lower = name.toLowerCase()
  var spaced = lower.replace(/[._\-]+/g, " ")
  var stem = lower.replace(/\.[^.]+$/, "")
  if (lower === needle) return 0
  if (stem === needle || stem.replace(/[._\-]+/g, " ") === needle) return 1
  if (lower.indexOf(needle) === 0 || spaced.indexOf(needle) === 0) return 2
  if ((" " + spaced).indexOf(" " + needle) >= 0) return 3
  return 4
}

function matches(name, query) {
  var re
  try { re = new RegExp(pattern(query), "i") } catch (e) { return false }
  return re.test(name)
}

// "dotfiles rec": the last word is about the name, earlier words may name a
// folder above it. Ranked FOLDER_WORDS below the same fit on the name alone
// (as in files.rs), so the real folder beats junk whose name has both words.
var FOLDER_WORDS = 2
function folderWordsTier(e, query) {
  var ts = terms(query)
  if (ts.length < 2 || isPath(query)) return -1
  var last = ts[ts.length - 1]
  if (e.name.toLowerCase().indexOf(last) < 0) return -1
  var parent = e.path.slice(0, e.path.length - e.name.length).toLowerCase()
  var re = new RegExp(ts.slice(0, -1).map(escapeRegex).join(".*"))
  return re.test(parent.replace(/^\/home\/[^\/]+/, "")) ? FOLDER_WORDS + tier(e.name, last, e.path) : -1
}

function rank(entries, query) {
  var scored = []
  for (var i = 0; i < entries.length; i++) {
    var e = entries[i]
    if (!e) continue
    if (matches(isPath(query) ? e.path : e.name, query)) scored.push({ entry: e, tier: tier(e.name, query, e.path) })
    else {
      var t = folderWordsTier(e, query)
      if (t >= 0) scored.push({ entry: e, tier: t })
    }
  }
  scored.sort(function(a, b) {
    if (a.tier !== b.tier) return a.tier - b.tier
    return b.entry.mtime - a.entry.mtime
  })
  return scored.map(function(s) { return s.entry })
}

var ICONS = {
  pdf: "󰈦", png: "󰈟", jpg: "󰈟", jpeg: "󰈟", gif: "󰈟", webp: "󰈟", svg: "󰈟",
  mp4: "󰈫", mkv: "󰈫", webm: "󰈫", mov: "󰈫", mp3: "󰈣", flac: "󰈣", wav: "󰈣", ogg: "󰈣",
  zip: "󰗄", tar: "󰗄", gz: "󰗄", xz: "󰗄", zst: "󰗄", "7z": "󰗄",
  md: "󰍔", txt: "󰈙", doc: "󰈬", docx: "󰈬", odt: "󰈬", xls: "󰈛", xlsx: "󰈛", csv: "󰈛",
  ppt: "󰈧", pptx: "󰈧",
  c: "󰈮", h: "󰈮", cpp: "󰈮", py: "󰈮", js: "󰈮", ts: "󰈮", qml: "󰈮", ml: "󰈮", rs: "󰈮",
  go: "󰈮", java: "󰈮", sh: "󰈮", lua: "󰈮", json: "󰈮", toml: "󰈮", yaml: "󰈮", yml: "󰈮", html: "󰈮", css: "󰈮"
}

function icon(entry) {
  if (entry.dir) return "󰉋"
  var m = /\.([^.]+)$/.exec(entry.name.toLowerCase())
  return (m && ICONS[m[1]]) || "󰈔"
}

// Where it lives, with $HOME shortened to ~.
function location(path, home) {
  var dir = String(path).replace(/\/[^\/]*$/, "") || "/"
  if (home && (dir === home || dir.indexOf(home + "/") === 0)) dir = "~" + dir.slice(home.length)
  return dir
}

if (typeof module !== "undefined") {
  module.exports = { folderWordsTier: folderWordsTier, clean: clean, terms: terms, isPath: isPath, pattern: pattern, command: command, parseLine: parseLine, tier: tier, matches: matches, rank: rank, icon: icon, location: location }
}
