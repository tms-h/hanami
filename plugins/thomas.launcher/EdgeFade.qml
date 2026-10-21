import QtQuick

// Layer effect for a scrolling view on the see-through card: content fades to
// transparent at an edge that has more content past it, instead of being cut
// off by a hard clip (a colour overlay would only paint a darker band on
// glass). Strength tracks how much is still hidden past each edge, so a jump
// lands with the fade already right.
//   Flickable { layer.enabled: overflows; layer.effect: EdgeFade { view: myList; length: 28 } }
ShaderEffect {
  required property Flickable view
  property real length: 28
  readonly property bool overflows: view.contentHeight > view.height + 1
  readonly property real px: Math.min(length, view.height / 2)
  property real fadeLen: px / Math.max(1, view.height)
  property real fadeTop: overflows ? Math.max(0, Math.min(1, (view.contentY - view.originY) / px)) : 0
  property real fadeBottom: overflows ? Math.max(0, Math.min(1, (view.originY + view.contentHeight - view.height - view.contentY) / px)) : 0
  fragmentShader: Qt.resolvedUrl("shaders/edgefade.frag.qsb")
}
