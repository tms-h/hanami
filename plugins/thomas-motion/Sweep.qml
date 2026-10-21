import QtQuick
import "Motion.js" as M

// One soft band of light across a card, on open only (never on close, never
// looping). It travels diagonally, top-left to bottom-right, M.sweepAngle
// degrees below horizontal. Fill the card with it; the card must clip (or
// round-clip) it.
Item {
  id: s
  anchors.fill: parent
  visible: band.x > -band.width && band.x < track.width
  clip: true
  property color tint: "white"

  // The card's extent along the travel direction and across it: the band
  // starts just off the top-left corner and ends just past the bottom-right.
  readonly property real rad: M.sweepAngle * Math.PI / 180
  readonly property real along: s.width * Math.cos(rad) + s.height * Math.sin(rad)
  readonly property real across: s.width * Math.sin(rad) + s.height * Math.cos(rad)

  function play() { if (width <= 0) return; anim.stop(); band.x = -band.width; anim.restart() }
  // Starts just after the card is readable (Motion.sweepDelay), every open.

  // A track centred on the card and turned to the travel direction; the band
  // slides along its x axis.
  Item {
    id: track
    width: s.along
    height: s.across
    x: (s.width - width) / 2
    y: (s.height - height) / 2
    rotation: M.sweepAngle

    Rectangle {
      id: band
      x: -width
      width: Math.max(1, s.along * 0.38)
      height: parent.height
      opacity: M.sweepAlpha
      gradient: Gradient {
        orientation: Gradient.Horizontal
        GradientStop { position: 0.0; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 0) }
        GradientStop { position: 0.5; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 1) }
        GradientStop { position: 1.0; color: Qt.rgba(s.tint.r, s.tint.g, s.tint.b, 0) }
      }
    }
  }
  SequentialAnimation {
    id: anim
    PauseAnimation { duration: M.sweepDelay }
    NumberAnimation { target: band; property: "x"; to: track.width; duration: M.sweep; easing.type: Easing.BezierSpline; easing.bezierCurve: M.flow }
  }
}
