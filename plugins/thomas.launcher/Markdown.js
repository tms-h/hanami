.pragma library

// Small Markdown → Qt rich-text converter for Claude's answers. Qt's own
// MarkdownText ignores paragraph spacing and draws code like body text in a
// monospace UI, so code blocks get a shaded box and inline code an accent.
// Handles: fenced code, headings, bullet/numbered lists, blockquotes,
// paragraphs, tables, **bold**, *italic*, ~~strike~~, `code`, [links](url), and a trailing
// unterminated fence while the answer is still streaming.
//
// Colours come from the Omarchy theme palette (c.palette): code blocks get a
// light syntax highlight, and Claude may colour words with {red}…{/red}
// (red, orange, yellow, green, cyan, blue, magenta, muted).

var COLOR_NAMES = ["red", "orange", "yellow", "green", "cyan", "blue", "magenta", "muted"]

function pal(c, name, fallback) {
  return (c.palette && c.palette[name]) || fallback || c.accent
}

function span(color, html, bold) {
  return "<span style=\"color:" + color + (bold ? ";font-weight:600" : "") + "\">" + html + "</span>"
}

var SHELL_LANGS = ["", "sh", "bash", "zsh", "shell", "console", "fish"]
var KEYWORDS = /^(if|then|else|elif|fi|for|do|done|while|case|esac|function|return|const|let|var|def|class|import|from|export|sudo|in|not|and|or|true|false|null|None|True|False)$/

// One line of code → highlighted HTML. Deliberately simple: comments,
// strings, --flags, numbers, keywords, and (for shells) the command words.
function highlightLine(line, lang, c) {
  var shell = SHELL_LANGS.indexOf(lang) >= 0
  var re = /((?:^|\s)(?:#|\/\/).*$)|("(?:[^"\\]|\\.)*"|'[^']*')|((?:^|\s)--?[A-Za-z][\w-]*)|(\b\d+(?:\.\d+)?\b)|([A-Za-z_][\w.\/-]*)|(\||&&|;)/g
  var out = ""
  var last = 0
  var expectCommand = shell
  var m
  // Shell prompt prefix "$ " stays muted.
  var prompt = shell ? /^(\s*\$\s+)/.exec(line) : null
  if (prompt) { out += span(pal(c, "muted"), esc(prompt[1])); last = prompt[1].length; re.lastIndex = last }
  while ((m = re.exec(line)) !== null) {
    if (m[0].length === 0) { re.lastIndex++; continue }
    out += esc(line.slice(last, m.index))
    var t = m[0]
    if (m[1]) out += span(pal(c, "muted"), esc(t))
    else if (m[2]) out += span(pal(c, "green"), esc(t))
    else if (m[3]) out += span(pal(c, "yellow"), esc(t))
    else if (m[4]) out += span(pal(c, "magenta"), esc(t))
    else if (m[5]) {
      if (KEYWORDS.test(t)) { out += span(pal(c, "red"), esc(t)); if (t === "sudo") { last = re.lastIndex; continue } }
      else if (expectCommand) out += span(pal(c, "blue"), esc(t), true)
      else out += esc(t)
      expectCommand = false
      last = re.lastIndex
      continue
    }
    else if (m[6]) { out += span(pal(c, "orange"), esc(t)); if (shell) expectCommand = true; last = re.lastIndex; continue }
    if (!m[3]) expectCommand = false
    last = re.lastIndex
  }
  out += esc(line.slice(last))
  return out
}

function esc(text) {
  return String(text).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
}

function inline(text, c) {
  // Pull `code` spans out first so bold/italic may wrap them and their
  // contents are never formatted; they come back in at the end.
  var codes = []
  var src = String(text).replace(/(`+)([\s\S]*?[^`])\1(?!`)/g, function(_, ticks, body) {
    codes.push("<span style=\"background-color:" + c.codeBg + ";color:" + pal(c, "green") + "\">&nbsp;" + esc(body.trim()) + "&nbsp;</span>")
    return "\u0001" + (codes.length - 1) + "\u0002"
  })
  var seg = esc(src)
  seg = seg.replace(/\{(red|orange|yellow|green|cyan|blue|magenta|muted)\}([\s\S]*?)\{\/\1\}/g, function(_, name, body) {
    return span(pal(c, name), body)
  })
  seg = seg.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, "<a href=\"$2\" style=\"color:" + c.accent + "\">$1</a>")
  var bold = "<b style=\"color:" + pal(c, "orange", c.codeFg) + "\">$1</b>"
  seg = seg.replace(/\*\*\*(?!\s)([\s\S]+?)\*\*\*/g, "<i>" + bold + "</i>")
  seg = seg.replace(/\*\*(?!\s)([\s\S]+?)\*\*/g, bold)
  seg = seg.replace(/(^|[^\w])__(?!\s)([\s\S]+?)__(?!\w)/g, function(_, pre, body) { return pre + bold.replace("$1", body) })
  seg = seg.replace(/~~(?!\s)([\s\S]+?)~~/g, "<s>$1</s>")
  seg = seg.replace(/(^|[^*\w])\*(?![\s*])([^*]+?)\*(?![*\w])/g, "$1<i>$2</i>")
  seg = seg.replace(/(^|\W)_(?![\s_])([^_]+?)_(?!\w)/g, "$1<i>$2</i>")
  return seg.replace(/\u0001(\d+)\u0002/g, function(_, n) { return codes[Number(n)] })
}

// GFM table helpers: a row is "| a | b |" (outer pipes optional); pipes inside
// `code` or escaped as \| don't split cells.
function tableCells(line) {
  var s = line.trim()
  if (s.charAt(0) === "|") s = s.slice(1)
  if (s.slice(-1) === "|" && s.slice(-2) !== "\\|") s = s.slice(0, -1)
  var cells = []
  var cur = ""
  var inCode = false
  for (var i = 0; i < s.length; i++) {
    var ch = s.charAt(i)
    if (ch === "\\" && s.charAt(i + 1) === "|") { cur += "|"; i++; continue }
    if (ch === "`") inCode = !inCode
    if (ch === "|" && !inCode) { cells.push(cur.trim()); cur = ""; continue }
    cur += ch
  }
  cells.push(cur.trim())
  return cells
}

function isTableSep(line) {
  return /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(line) && line.indexOf("-") >= 0
}

// The fenced code blocks of an answer, in order, ready for the clipboard:
// shell prompts ("$ ") are dropped so a copied command runs as-is.
function codeBlocks(md) {
  var lines = String(md || "").replace(/\r/g, "").split("\n")
  var blocks = []
  for (var i = 0; i < lines.length; i++) {
    var fence = /^\s*(```|~~~)/.exec(lines[i])
    if (!fence) continue
    var code = []
    i++
    while (i < lines.length && lines[i].trim().indexOf(fence[1]) !== 0) code.push(lines[i++])
    blocks.push(code.map(function(l) { return l.replace(/^(\s*)\$\s+/, "$1") }).join("\n").replace(/\n+$/, ""))
  }
  return blocks
}

function toHtml(md, c) {
  var lines = String(md || "").replace(/\r/g, "").split("\n")
  var html = ""
  var para = []
  var list = null   // "ul" | "ol"
  var i = 0
  var blockIndex = 0

  function flushPara() {
    if (para.length) html += "<p style=\"margin-bottom:8px\">" + inline(para.join(" "), c) + "</p>"
    para = []
  }
  function closeList() {
    if (list) html += "</" + list + ">"
    list = null
  }

  while (i < lines.length) {
    var line = lines[i]
    var fence = /^\s*(```|~~~)\s*([\w+-]*)/.exec(line)
    if (fence) {
      flushPara(); closeList()
      var code = []
      i++
      while (i < lines.length && lines[i].trim().indexOf(fence[1]) !== 0) code.push(lines[i++])
      i++
      // Header row: language on the left, a Copy link (copy:<n>) on the right.
      html += "<table width=\"100%\" cellspacing=\"0\" cellpadding=\"8\" style=\"margin-top:2px;margin-bottom:10px\" bgcolor=\"" + c.codeBg + "\">"
        + "<tr><td style=\"padding-bottom:0px\">" + span(pal(c, "muted"), "<small>" + esc(fence[2] || "code") + "</small>") + "</td>"
        + "<td align=\"right\" style=\"padding-bottom:0px\"><a href=\"copy:" + (blockIndex++) + "\" style=\"color:" + c.accent + ";text-decoration:none\"><small>⧉ Copy</small></a></td></tr>"
        + "<tr><td colspan=\"2\">"
        + "<pre style=\"font-family:'" + c.mono + "';color:" + c.codeFg + "\">"
        + code.map(function(l) { return highlightLine(l, (fence[2] || "").toLowerCase(), c) }).join("\n")
        + "</pre></td></tr></table>"
      continue
    }

    if (line.indexOf("|") >= 0 && i + 1 < lines.length && isTableSep(lines[i + 1])) {
      flushPara(); closeList()
      var head = tableCells(line)
      var aligns = tableCells(lines[i + 1]).map(function(a) {
        return /^:-+:$/.test(a) ? "center" : /-+:$/.test(a) ? "right" : "left"
      })
      i += 2
      html += "<table cellspacing=\"0\" cellpadding=\"6\" border=\"1\" style=\"margin-top:2px;margin-bottom:10px;border-collapse:collapse;border-color:" + pal(c, "muted") + "\">"
      html += "<tr>" + head.map(function(h, k) {
        return "<th align=\"" + (aligns[k] || "left") + "\" bgcolor=\"" + c.codeBg + "\" style=\"color:" + pal(c, "blue") + "\">" + inline(h, c) + "</th>"
      }).join("") + "</tr>"
      while (i < lines.length && lines[i].trim() && lines[i].indexOf("|") >= 0) {
        var cells = tableCells(lines[i++])
        html += "<tr>" + head.map(function(_, k) {
          return "<td align=\"" + (aligns[k] || "left") + "\">" + inline(cells[k] || "", c) + "</td>"
        }).join("") + "</tr>"
      }
      html += "</table>"
      continue
    }

    var heading = /^\s*(#{1,6})\s+(.*)$/.exec(line)
    var bullet = /^\s*[-*+]\s+(.*)$/.exec(line)
    var numbered = /^\s*\d+[.)]\s+(.*)$/.exec(line)
    var quote = /^\s*>\s?(.*)$/.exec(line)

    if (!line.trim()) {
      flushPara(); closeList()
    } else if (/^\s*([-*_])\s*\1\s*\1[\s\-*_]*$/.test(line)) {
      flushPara(); closeList()
      html += "<hr/>"
    } else if (heading) {
      flushPara(); closeList()
      html += "<p style=\"margin-top:6px;margin-bottom:6px\"><b style=\"color:" + pal(c, "blue") + "\">" + inline(heading[2], c) + "</b></p>"
    } else if (bullet || numbered) {
      flushPara()
      var kind = bullet ? "ul" : "ol"
      if (list !== kind) { closeList(); html += "<" + kind + " style=\"margin-top:0px;margin-bottom:8px\">"; list = kind }
      html += "<li>" + inline((bullet || numbered)[1], c) + "</li>"
    } else if (quote) {
      flushPara(); closeList()
      html += "<p style=\"margin-bottom:8px;color:" + c.muted + "\">" + span(pal(c, "cyan"), "▎") + " " + inline(quote[1], c) + "</p>"
    } else if (list && /^\s{2,}\S/.test(line)) {
      // continuation of a list item
      html = html.replace(/<\/li>$/, " " + inline(line.trim(), c) + "</li>")
    } else {
      closeList()
      para.push(line.trim())
    }
    i++
  }
  flushPara(); closeList()
  return html
}
