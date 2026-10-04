extends SceneTree

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var map := MapScene2D.new()
	var composite := Node2D.new()
	composite.name = "ColorComposite"
	map.add_child(composite)
	for name in ["bg", "mg", "world", "fg"]:
		var layer := Node2D.new()
		layer.name = name
		composite.add_child(layer)
	var sprites: Array[Sprite2D] = []
	for entity in ["a", "a", "b"]:
		var sprite := Sprite2D.new()
		sprite.set_meta("authored_color", [1,1,1,1,0,0,0,0])
		sprite.set_meta("entity",entity)
		composite.get_node("world").add_child(sprite)
		sprites.append(sprite)
	root.add_child(map)
	var failures := 0
	if sprites[0].material != sprites[1].material or sprites[0].material == sprites[2].material:
		failures += 1
	map.set_entity_color_transform("a", Color(0.5,1,1,1))
	if sprites[1].material.get_shader_parameter("entity_multiplier") != Color(0.5,1,1,1) or sprites[2].material.get_shader_parameter("entity_multiplier") != Color.WHITE:
		failures += 1
	print("MATERIAL_SHARING: %s (%d failures)" % ["PASS" if failures == 0 else "FAIL", failures])
	quit(0 if failures == 0 else 1)
