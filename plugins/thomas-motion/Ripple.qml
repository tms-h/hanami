import QtQuick
import "Motion.js" as M

// One staggered item inside a blooming card: fades in with `glow` and rises
// 6 px with `flow`, `step` x 18 ms after the card starts (max 6 steps).
// Put it inside the item it animates and give that item  transform: ripple.shift
// The item's own opacity must be free (no other binding).
Item {
  id: r
  visible: false
  width: 0; height: 0

  property Item target: parent
  property var motion: null   // a CardMotion
  property int step: 0
  property real rise: M.rise
  property real dx: 0
  readonly property Translate shift: Translate {}

  function play() {
    if (!target) return
    anim.stop()
    target.opacity = 0
    shift.x = dx; shift.y = rise
    anim.restart()
  }

  Connections {
    target: r.motion
    ignoreUnknownSignals: true
    function onOpening() { r.play() }
  }
  Component.onCompleted: if (motion && motion.rippling) play()

  SequentialAnimation {
    id: anim
    PauseAnimation { duration: M.delay(r.step) }
    ParallelAnimation {
      NumberAnimation { target: r.target; property: "opacity"; to: 1; duration: M.inFade; easing.type: Easing.BezierSpline; easing.bezierCurve: M.glow }
      NumberAnimation { target: r.shift; properties: "x,y"; to: 0; duration: M.move; easing.type: Easing.BezierSpline; easing.bezierCurve: M.flow }
    }
  }
}
