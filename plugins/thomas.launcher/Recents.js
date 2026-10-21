.pragma library

// Recents and frecency for the launcher.
//
// Every row that gets opened (app, file, menu action, submenu, Claude chat)
// is remembered as one entry: what it was (a snapshot to redraw the row even
// if its source is gone), how many times it was opened, and the times of the
// last few opens. The empty search shows the newest few; typed searches use
// frecency (Firefox's scheme: each recent open is worth more the newer it is,
// scaled up by the total count) to order equal text matches.

var MAX_TIMES = 10      // opens remembered per entry, for the recency weights
var MAX_ENTRIES = 300   // entries kept; the lowest frecency goes first

var HOUR = 3600 * 1000
var DAY = 24 * HOUR
// Age of one open -> its weight. Older than the last bucket counts 5.
var BUCKETS = [[4 * HOUR, 100], [DAY, 80], [3 * DAY, 60], [7 * DAY, 40], [30 * DAY, 20], [90 * DAY, 10]]

// Stable identity of a row across sessions, or "" when it is not worth
// remembering (calculator answers, the Ask row, dmenu picks).
function keyFor(row) {
  if (!row) return ""
  switch (row.kind) {
  case "app": return row.appId ? "app:" + row.appId : ""
  case "file": return row.target ? "file:" + row.target : ""
  case "chat": return row.target ? "chat:" + row.target : ""
  case "action": case "menu": case "link": return row.itemId ? "item:" + row.itemId : ""
  default: return ""
  }
}

function snapshot(row) {
  return {
    kind: String(row.kind || ""), itemId: String(row.itemId || ""), label: String(row.label || ""),
    icon: String(row.icon || ""), iconFont: String(row.iconFont || ""), appIcon: String(row.appIcon || ""),
    appId: String(row.appId || ""), target: String(row.target || ""), action: String(row.action || ""),
    detail: String(row.detail || "")
  }
}

function weight(age) {
  for (var i = 0; i < BUCKETS.length; i++) if (age <= BUCKETS[i][0]) return BUCKETS[i][1]
  return 5
}

function frecency(entry, now) {
  var times = (entry && entry.times) || []
  if (times.length === 0) return 0
  var sum = 0
  for (var i = 0; i < times.length; i++) sum += weight(Math.max(0, now - times[i]))
  return sum * Math.max(1, Number(entry.count) || times.length) / times.length
}

// Returns a new list with `row` recorded as opened at `now`.
function record(list, row, now) {
  var key = keyFor(row)
  if (!key) return list
  var old = null
  var rest = []
  for (var i = 0; i < (list || []).length; i++) {
    if (list[i].key === key) old = list[i]
    else rest.push(list[i])
  }
  var entry = snapshot(row)
  entry.key = key
  entry.count = (old ? Number(old.count) || 0 : 0) + 1
  entry.times = [now].concat(old && old.times ? old.times : []).slice(0, MAX_TIMES)
  entry.last = now
  rest.unshift(entry)
  if (rest.length > MAX_ENTRIES) {
    var keep = rest.slice(1).sort(function(a, b) { return frecency(b, now) - frecency(a, now) })
    rest = [entry].concat(keep.slice(0, MAX_ENTRIES - 1))
    rest.sort(function(a, b) { return b.last - a.last })
  }
  return rest
}

function remove(list, key) {
  return (list || []).filter(function(e) { return e.key !== key })
}

// Newest first (the list is kept in that order already, but a hand-edited or
// merged file may not be).
function newest(list) {
  return (list || []).slice().sort(function(a, b) { return (b.last || 0) - (a.last || 0) })
}

// key -> frecency, for ranking typed searches.
function scoreMap(list, now) {
  var out = ({})
  for (var i = 0; i < (list || []).length; i++) out[list[i].key] = frecency(list[i], now)
  return out
}

// How far a frecency moves a row up inside its text-match tier. Menu scores
// step by 10000 between tiers (MenuModel.searchScore), so this stays below
// one step: an exact name still beats a frequent partial match.
function boost(score) {
  if (!(score > 0)) return 0
  return Math.round(9000 * score / (score + 300))
}

if (typeof module !== "undefined")
  module.exports = { keyFor: keyFor, snapshot: snapshot, weight: weight, frecency: frecency, record: record, remove: remove, newest: newest, scoreMap: scoreMap, boost: boost, MAX_TIMES: MAX_TIMES }
