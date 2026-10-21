import QtQuick

// Soft accent halo drawn only OUTSIDE an item's edge (see-through cards would
// show a filled shadow through their middle). Five thin rings fading outward;
// drive `level` with a GlowOnce. Hidden (no cost) at level 0.
Item {
  id: h
  property Item target: parent
  property real level: 0
  property color tint: "white"
  property real radius: 0
  anchors.fill: target
  visible: level > 0.002

  Repeater {
    model: [[1, 1.0], [3, 0.62], [5, 0.38], [7, 0.2], [9, 0.09]]
    delegate: Rectangle {
      required property var modelData
      anchors.fill: parent
      anchors.margins: -modelData[0]
      radius: h.radius + modelData[0]
      color: "transparent"
      border.width: 2
      border.color: h.tint
      opacity: h.level * modelData[1]
    }
  }
}
