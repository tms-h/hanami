.pragma library

// Tiny, safe calculator for the launcher's instant-answer row. A recursive
// descent parser (no eval), so arbitrary search text can never run code.
//   numbers: 12, 1.5, .5, 1e3, 1_000, 1,000
//   ops:     + - * x × / ÷ % (modulo, or percent when trailing: 20% → 0.2) ^ **
//   funcs:   sqrt cbrt abs round floor ceil sin cos tan asin acos atan ln log log2 exp
//   consts:  pi π e tau
// Returns null unless the text clearly reads as math: a bare "42" or a word
// like "e" stays a search, not an answer.

var FUNCS = {
  sqrt: Math.sqrt, cbrt: Math.cbrt, abs: Math.abs, round: Math.round,
  floor: Math.floor, ceil: Math.ceil, sin: Math.sin, cos: Math.cos,
  tan: Math.tan, asin: Math.asin, acos: Math.acos, atan: Math.atan,
  ln: Math.log, log: Math.log10, log2: Math.log2, exp: Math.exp
}
var CONSTS = { pi: Math.PI, "π": Math.PI, e: Math.E, tau: Math.PI * 2 }

function tokenize(src) {
  var tokens = []
  var i = 0
  while (i < src.length) {
    var c = src[i]
    if (/\s/.test(c)) { i++; continue }
    var num = /^(\d[\d_,]*(\.\d*)?|\.\d+)([eE][+-]?\d+)?/.exec(src.slice(i))
    if (num) {
      var raw = num[0]
      // "1,000" is a thousands separator; "1,5" isn't math we understand.
      if (raw.indexOf(",") >= 0 && !/^\d{1,3}(,\d{3})+(\.\d*)?([eE][+-]?\d+)?$/.test(raw)) return null
      tokens.push({ t: "num", v: parseFloat(raw.replace(/[_,]/g, "")) })
      i += raw.length
      continue
    }
    var word = /^log2|^[a-zA-Zπ]+/.exec(src.slice(i))
    if (word) {
      var w = word[0].toLowerCase()
      if (w === "x") tokens.push({ t: "op", v: "*" })
      else if (FUNCS[w]) tokens.push({ t: "fn", v: w })
      else if (CONSTS[w] !== undefined) tokens.push({ t: "num", v: CONSTS[w], c: true })
      else return null
      i += word[0].length
      continue
    }
    if (src.substr(i, 2) === "**") { tokens.push({ t: "op", v: "^" }); i += 2; continue }
    if ("+-*/%^()".indexOf(c) >= 0) { tokens.push({ t: "op", v: c }); i++; continue }
    if (c === "×") { tokens.push({ t: "op", v: "*" }); i++; continue }
    if (c === "÷") { tokens.push({ t: "op", v: "/" }); i++; continue }
    if (c === "−") { tokens.push({ t: "op", v: "-" }); i++; continue }
    return null
  }
  return tokens
}

function parse(tokens) {
  var pos = 0
  function peek() { return tokens[pos] }
  function isOp(v) { var t = tokens[pos]; return t && t.t === "op" && t.v === v }
  function fail() { throw new Error("parse") }

  function expr() {
    var v = term()
    while (isOp("+") || isOp("-")) {
      var op = tokens[pos++].v
      var r = term()
      v = op === "+" ? v + r : v - r
    }
    return v
  }
  function term() {
    var v = unary()
    while (true) {
      if (isOp("*") || isOp("/")) {
        var op = tokens[pos++].v
        var r = unary()
        v = op === "*" ? v * r : v / r
      } else if (isOp("%")) {
        // Trailing or followed by an operator/paren-close: percent. Otherwise modulo.
        var next = tokens[pos + 1]
        if (!next || (next.t === "op" && next.v !== "(" && next.v !== "-")) { pos++; v = v / 100 }
        else { pos++; v = v % unary() }
      } else if (peek() && (peek().t === "num" || peek().t === "fn" || isOp("("))) {
        // Implicit multiplication: 2pi, 3(4+1), 2sqrt(2)
        v = v * unary()
      } else break
    }
    return v
  }
  function unary() {
    if (isOp("-")) { pos++; return -unary() }
    if (isOp("+")) { pos++; return unary() }
    return power()
  }
  function power() {
    var b = atom()
    if (isOp("^")) { pos++; return Math.pow(b, unary()) }
    return b
  }
  function atom() {
    var t = tokens[pos]
    if (!t) fail()
    if (t.t === "num") { pos++; return t.v }
    if (t.t === "fn") {
      pos++
      var arg = isOp("(") ? atom() : unary()
      return FUNCS[t.v](arg)
    }
    if (isOp("(")) {
      pos++
      var v = expr()
      if (isOp(")")) pos++   // forgive a missing close paren while typing
      return v
    }
    fail()
  }

  var result = expr()
  if (pos !== tokens.length) fail()
  return result
}

function format(value) {
  if (!isFinite(value)) return null
  if (Math.abs(value) >= 1e15 || (value !== 0 && Math.abs(value) < 1e-9)) return value.toExponential(6).replace(/\.?0+e/, "e")
  var rounded = parseFloat(value.toPrecision(12))
  var parts = String(rounded).split(".")
  parts[0] = parts[0].replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  return parts.join(".")
}

// Plain-digit form for the clipboard (no thousands separators).
function plain(value) {
  return String(parseFloat(value.toPrecision(12)))
}

// Each keystroke asks twice (is it a file query? is there an answer row?);
// the answer for the same text is the same, so the last one is kept.
var _lastText = null
var _lastResult = null
function evaluate(text) {
  if (text === _lastText) return _lastResult
  _lastResult = compute(text)
  _lastText = text
  return _lastResult
}

function compute(text) {
  var src = String(text || "").trim().replace(/^=/, "").replace(/=$/, "").trim()
  if (!src) return null
  var tokens = tokenize(src)
  if (!tokens || tokens.length === 0) return null

  // Needs an operator, function or constant to count as math.
  var mathy = tokens.some(function(t) {
    return t.t === "fn" || t.c || (t.t === "op" && t.v !== "(" && t.v !== ")")
  })
  if (!mathy) return null
  // A lone constant ("e", "pi") or a lone sign is still just search text.
  if (tokens.length === 1) return null
  if (tokens.length === 2 && tokens[0].t === "op" && tokens[1].t === "num" && !tokens[1].c) return null

  var value
  try { value = parse(tokens) } catch (e) { return null }
  var shown = format(value)
  if (shown === null) return null
  return { value: value, display: shown, copy: plain(value), expression: src }
}
