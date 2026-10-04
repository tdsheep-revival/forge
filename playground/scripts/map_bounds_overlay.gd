extends Node2D
## Playground-only outline of the source MapMc viewport.

var bounds := Rect2()

func _draw() -> void:
	if bounds.size.x > 0.0 and bounds.size.y > 0.0:
		draw_rect(bounds, Color("7bc9ce"), false, 1.5, true)
