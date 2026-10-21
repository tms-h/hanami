import QtQuick
import "Motion.js" as M

// One light accent: rises with `glow` over `light`, peaks once, rests low.
// Drive any glow item's opacity with `level`. Never loops.
Item {
  id: g
  visible: false
  width: 0; height: 0

  property real level: 0
  function play() { off.stop(); up.restart() }       // peak, then rest
  function rest() { up.stop(); off.stop(); level = M.glowRest }
  function fade() { up.stop(); off.restart() }        // back to 0 with the card's leave

  SequentialAnimation {
    id: up
    NumberAnimation { target: g; property: "level"; to: M.glowPeak; duration: M.light * M.glowPeakAt; easing.type: Easing.BezierSpline; easing.bezierCurve: M.glow }
    NumberAnimation { target: g; property: "level"; to: M.glowRest; duration: M.light * (1 - M.glowPeakAt); easing.type: Easing.BezierSpline; easing.bezierCurve: M.glow }
  }
  NumberAnimation { id: off; target: g; property: "level"; to: 0; duration: M.outFade; easing.type: Easing.BezierSpline; easing.bezierCurve: M.leave }
}
