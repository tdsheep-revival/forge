extends Node2D
## A small expedition figure; its origin is the contact point of its boots.
func _draw() -> void:
	draw_ellipse(Vector2(0, -1), 13, 4, Color(0.08, 0.2, 0.3, 0.28))
	draw_line(Vector2(-4, -8), Vector2(-5, -1), Color("203b50"), 5)
	draw_line(Vector2(4, -8), Vector2(5, -1), Color("203b50"), 5)
	draw_style_box(_coat(), Rect2(-9, -27, 18, 20))
	draw_circle(Vector2(0, -33), 10, Color("c5dce3"))
	draw_circle(Vector2(0, -33), 7, Color("354e62"))
	draw_line(Vector2(-3, -34), Vector2(-1, -34), Color("f0d8b0"), 2)
	draw_line(Vector2(3, -34), Vector2(5, -34), Color("f0d8b0"), 2)
	draw_line(Vector2(-9, -25), Vector2(9, -25), Color("e99162"), 5)
	draw_line(Vector2(8, -24), Vector2(15, -15), Color("df7958"), 4)
	draw_line(Vector2(-10, -22), Vector2(-13, -12), Color("638da0"), 5)
	draw_line(Vector2(10, -22), Vector2(12, -12), Color("638da0"), 5)

func _coat() -> StyleBoxFlat:
	var style := StyleBoxFlat.new()
	style.bg_color = Color("52788e")
	style.corner_radius_top_left = 6
	style.corner_radius_top_right = 6
	return style
