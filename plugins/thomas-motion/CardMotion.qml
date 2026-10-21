import QtQuick
import Quickshell
import Quickshell.Hyprland
import "Motion.js" as M

// Bloom-in / leave-out for one popup card, on the shared tokens.
// Usage on the card:  transform: [motion.zoom, motion.shift]
// and on the window:  visible: motion.mapped
// Set originX/originY (card coordinates) to grow out of a trigger point,
// and dx/dy (see M.toward) for the 12 px start offset toward it.
Item {
  id: m
  visible: false
  width: 0; height: 0

  property Item target: null
  property bool open: false
  // A probed (test-copy) card never maps unless the hidden output exists.
  readonly property bool mapped: shown && (!probe || probeScreen !== null)
  // Warm: keep the window mapped between opens (transparent, click-through via
  // `noInput`, no keyboard) so opening skips surface and scene setup. Dropped
  // while that screen shows a fullscreen window, so games keep direct scanout.
  // Window: visible: motion.windowVisible; mask: motion.shown ? null : motion.noInput
  property bool warm: false
  property var warmScreen: null
  readonly property bool fullscreenBelow: {
    var mon = warmScreen ? Hyprland.monitorFor(warmScreen) : Hyprland.focusedMonitor
    return !!(mon && mon.activeWorkspace && mon.activeWorkspace.hasFullscreen)
  }
  readonly property bool windowVisible: mapped || (warm && !fullscreenBelow && (!probe || probeScreen !== null))
  readonly property Region noInput: Region {}
  onWindowVisibleChanged: if (probe) console.warn("PROBE", probeName, "window", windowVisible ? "mapped" : "unmapped", Date.now())
  property bool shown: false
  // True while the card is opening: Ripple items created now still ripple.
  property bool rippling: false
  property bool anchored: false
  // Panel hand-off (one bar panel straight to another): show/hide at once.
  property bool instant: false
  property real fromScale: anchored ? M.edgeFrom : M.startScale(target ? target.width : 0)
  property real originX: target ? target.width / 2 : 0
  property real originY: target ? target.height / 2 : 0
  property real dx: 0
  property real dy: 0
  property real leaveDx: 0
  property real leaveDy: 0

  // Probe (measurement only): a separate TEST copy of the shell started with
  // THOMAS_MOTION_PROBE=1 logs every frame of an open/close ("PROBE <name> ...")
  // and puts probed popups on the hidden SHANIM1 output without keyboard focus.
  // The live shell never has that variable, so its popups never move.
  property string probeName: target ? String(target) : "card"
  readonly property bool probe: Quickshell.env("THOMAS_MOTION_PROBE") === "1"
  readonly property var probeScreen: {
    if (!probe) return null
    var s = Quickshell.screens
    for (var i = 0; i < s.length; i++) if (s[i].name === "SHANIM1") return s[i]
    return null
  }
  property bool probing: false
  property real probeT0: 0
  function probeMark(what) {
    if (!probe) return
    probeT0 = Date.now(); probing = true; probeStop.restart()
    console.warn("PROBE", probeName, what, probeT0)
  }
  Timer { id: probeStop; interval: 700; onTriggered: m.probing = false }
  FrameAnimation {
    running: m.probing
    onTriggered: console.warn("PROBE", m.probeName, "f", Date.now() - m.probeT0, Math.round(frameTime * 1000), m.target ? m.target.opacity.toFixed(3) : -1, m.zoom.xScale.toFixed(4))
  }

  signal opening()
  signal closed()

  readonly property Scale zoom: Scale { origin.x: m.originX; origin.y: m.originY }
  readonly property Translate shift: Translate {}

  onOpenChanged: open ? play() : finish()
  // A card created already open (lazy loaders) blooms too.
  // A card created closed starts invisible: a warm window is mapped before its
  // first open, so it must not show the card at its default opacity.
  Component.onCompleted: { if (open) Qt.callLater(play); else if (target) target.opacity = 0 }
  onTargetChanged: if (target && !shown) target.opacity = 0

  function play() {
    if (!target) return
    if (instant) { snapOpen(); return }
    closeAnim.stop()
    zoom.xScale = fromScale; zoom.yScale = fromScale
    shift.x = dx; shift.y = dy
    target.opacity = 0
    rippling = true
    shown = true
    openAnim.restart()
    probeMark("open")
    opening()
  }
  function finish() {
    if (!shown) return
    if (instant) { snapClosed(); return }
    openAnim.stop()
    rippling = false
    closeAnim.restart()
    probeMark("close")
  }
  // Skip the motion (e.g. a handoff between panels).
  function snapOpen() { openAnim.stop(); closeAnim.stop(); zoom.xScale = 1; zoom.yScale = 1; shift.x = 0; shift.y = 0; if (target) target.opacity = 1; rippling = false; shown = true }
  function snapClosed() { openAnim.stop(); closeAnim.stop(); if (target) target.opacity = 0; rippling = false; shown = false; closed() }

  ParallelAnimation {
    id: openAnim
    NumberAnimation { target: m.zoom; properties: "xScale,yScale"; to: 1; duration: M.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: M.bloom }
    NumberAnimation { target: m.shift; properties: "x,y"; to: 0; duration: M.inMs; easing.type: Easing.BezierSpline; easing.bezierCurve: M.bloom }
    NumberAnimation { target: m.target; property: "opacity"; to: 1; duration: M.inFade; easing.type: Easing.BezierSpline; easing.bezierCurve: M.glow }
    onFinished: m.rippling = false
  }
  ParallelAnimation {
    id: closeAnim
    NumberAnimation { target: m.zoom; properties: "xScale,yScale"; to: M.leaveTo; duration: M.out; easing.type: Easing.BezierSpline; easing.bezierCurve: M.leave }
    NumberAnimation { target: m.shift; property: "x"; to: m.leaveDx; duration: M.out; easing.type: Easing.BezierSpline; easing.bezierCurve: M.leave }
    NumberAnimation { target: m.shift; property: "y"; to: m.leaveDy; duration: M.out; easing.type: Easing.BezierSpline; easing.bezierCurve: M.leave }
    NumberAnimation { target: m.target; property: "opacity"; to: 0; duration: M.outFade; easing.type: Easing.BezierSpline; easing.bezierCurve: M.leave }
    onFinished: { m.shown = false; m.closed() }
  }
}
