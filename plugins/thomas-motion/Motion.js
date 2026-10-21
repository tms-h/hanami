.pragma library
// Shared motion tokens for every thomas.* popup, the bar and the lyrics card.
// Source of truth: ~/Work/prompts/motion-tokens.md (v1.3: responsive pass). Change values here
// only together with that file. No popup may use its own curve or duration.
// QML: easing.type: Easing.BezierSpline; easing.bezierCurve: Motion.bloom

// Curves (x1, y1, x2, y2, 1, 1)
var bloom = [0.12, 0.92, 0.22, 1.04, 1, 1]   // anything appearing (scale, position)
var flow  = [0.16, 1.00, 0.30, 1.00, 1, 1]   // moves, resizes, highlight slides
var glow  = [0.30, 0.00, 0.20, 1.00, 1, 1]   // opacity, colour, glow
var leave = [0.40, 0.00, 0.80, 0.30, 1, 1]   // anything disappearing

// Durations (ms)
var inMs = 130      // scale/geometry of an appearing thing
var inFade = 80     // its opacity
var out = 90        // scale of a leaving thing
var outFade = 80    // its opacity
var move = 90       // moves, resizes, selection highlight
var space = 180     // big panel slides
var light = 200     // border colour, dim, glow changes
var sweep = 420     // one light band across a card, on open only

// Bloom geometry
var centredFrom = 0.96   // centred cards start here
var wideFrom = 0.97      // ...unless wider than wideMin px
var wideMin = 1000
var edgeFrom = 0.96      // cards grown out of a trigger/edge
var edgeOffset = 8       // px toward the trigger at the start
var leaveTo = 0.98       // every card leaves to this scale
var leaveOffset = 4      // px back toward the trigger on leave

// Stagger
var stagger = 8          // ms per item
var steps = 6            // max steps (last item starts <= 48 ms after the card)
var rise = 4             // px each item rises

// Light
var glowPeakAt = 0.45    // fraction of `light` where a glow peaks
var glowPeak = 0.55      // glow opacity at its peak
var glowRest = 0.22      // glow opacity at rest
var sweepAlpha = 0.22    // light sweep band opacity (soft but visible)
var sweepDelay = 60      // sweep starts once the card is readable (~50 ms)
var sweepAngle = 35      // sweep travels top-left to bottom-right, this many degrees below horizontal

// Timing
var holdDelay = 60       // Alt+Tab: card shows once Tab is held this long

function delay(i) { return Math.min(Math.max(0, i), steps) * stagger }
function startScale(width) { return width > wideMin ? wideFrom : centredFrom }
// Centre-out step for column i of n (middle first, neighbours in pairs).
function centreOut(i, n) { return Math.floor(Math.abs(i - (n - 1) / 2)) }
// Unit offset of length len from (fx, fy) toward (tx, ty).
function toward(fx, fy, tx, ty, len) {
  var vx = tx - fx, vy = ty - fy, m = Math.sqrt(vx * vx + vy * vy) || 1
  return { x: vx / m * len, y: vy / m * len }
}
