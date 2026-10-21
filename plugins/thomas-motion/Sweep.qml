import QtQuick
import "Motion.js" as M

// One soft band of light across a card, on open only (never on close, never
// looping). Fill the card with it; the card must clip (or round-clip) it.
Item {
  id: s
  anchors.fill: parent
  visible: band.x > -band.width && band.x < s.width
  clip: true
  property color tint: "white"

  function play() { if (width <= 0) return; anim.stop(); band.x = -band.width; anim.restart() }
  // Starts just after the card is readable (Motion.sweepDelay), every open.

  Rectangle {
    id: band
    x: -width
    width: Math.max(1, s.width * 0.45)
    height: s.height
    opacity: M.sweepAlpha
    gradient: Gradient {
      orientation: Gradient.Horizontal
      GradientStop { position: 0.0; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 0) }
      GradientStop { position: 0.5; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 1) }
      GradientStop { position: 1.0; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 0) }
    }
  }
  SequentialAnimation {
    id: anim
    PauseAnimation { duration: M.sweepDelay }
    NumberAnimation { target: band; property: "x"; to: s.width; duration: M.sweep; easing.type: Easing.BezierSpline; easing.bezierCurve: M.flow }
  }
}
