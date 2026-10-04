extends SceneTree
## Run with a real renderer; headless's dummy renderer cannot verify pixels.

var failures := 0

func check(condition: bool, message: String) -> void:
	if not condition:
		failures += 1
		push_error(message)

func frame() -> void:
	await process_frame
	await RenderingServer.frame_post_draw
	await process_frame
	await RenderingServer.frame_post_draw

func sprite(color: Color, position: Vector2, extent := Vector2i(16, 16)) -> Sprite2D:
	var image := Image.create(extent.x, extent.y, false, Image.FORMAT_RGBA8)
	image.fill(color)
	var item := Sprite2D.new()
	item.texture = ImageTexture.create_from_image(image)
	item.centered = false
	item.position = position
	return item

func close_color(actual: Color, expected: Color, message: String) -> void:
	check(absf(actual.r - expected.r) < 0.025 and absf(actual.g - expected.g) < 0.025 and absf(actual.b - expected.b) < 0.025 and absf(actual.a - expected.a) < 0.025, message + ": " + str(actual) + " expected " + str(expected))

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	if DisplayServer.get_name() == "headless":
		push_error("This test requires Godot's real renderer")
		quit(1)
		return
	var viewport := SubViewport.new()
	viewport.size = Vector2i(128, 96)
	viewport.transparent_bg = true
	viewport.world_2d = World2D.new()
	viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(viewport)
	var map := MapScene2D.new()
	var composite := Node2D.new()
	composite.name = "ColorComposite"
	map.add_child(composite)
	var colors := [Color.RED, Color.GREEN, Color.BLUE, Color(1, 0.5, 0, 1)]
	for index in 4:
		var layer := Node2D.new()
		layer.name = ["bg", "mg", "world", "fg"][index]
		# Match the generated layer contract, including its Z indices.
		layer.z_index = [-20, -10, 0, 20][index]
		layer.y_sort_enabled = index == 2
		composite.add_child(layer)
		if index == 2:
			var source_prop := CanvasGroup.new()
			source_prop.set_meta("entity_anchor", "source_prop")
			source_prop.set_meta("source_path", "root/2")
			source_prop.add_child(sprite(colors[index], Vector2(index * 24, 0)))
			layer.add_child(source_prop)
		else:
			layer.add_child(sprite(colors[index], Vector2(index * 24, 0)))
	var entity := CanvasGroup.new()
	entity.set_meta("entity_anchor", "probe")
	entity.set_meta("source_path", "root/3")
	entity.position = Vector2(8, 48)
	composite.get_node("world").add_child(entity)
	entity.add_child(sprite(Color(1, 0, 0, 0.5), Vector2(0, -16)))
	entity.add_child(sprite(Color(0, 0, 1, 0.5), Vector2(8, -16)))
	map.clip_rect = Rect2(0, 0, 96, 64)
	var existing_actor := sprite(Color.GREEN, Vector2(100, 0))
	var own_material := CanvasItemMaterial.new()
	existing_actor.material = own_material
	map.get_node("ColorComposite/world").add_child(existing_actor)
	viewport.add_child(map)
	await frame()
	var image := viewport.get_texture().get_image()
	for index in 4:
		close_color(image.get_pixel(index * 24 + 8, 8), colors[index], "Neutral layer %d" % index)
	map.set_adjust_color(0, -100, 0, 0)
	await frame()
	image = viewport.get_texture().get_image()
	for index in 4:
		var luminance: float = colors[index].r * 0.3086 + colors[index].g * 0.6094 + colors[index].b * 0.082
		close_color(image.get_pixel(index * 24 + 8, 8), Color(luminance, luminance, luminance, 1), "Grayscale covers layer %d" % index)
	close_color(image.get_pixel(120, 80), Color(0, 0, 0, 0), "Group padding remains transparent")
	close_color(image.get_pixel(108, 8), Color.GREEN, "Actor already present at map initialization remains untinted")
	check(existing_actor.material == own_material, "Map initialization must retain actor's own material")
	# The overlap must be adjusted after compositing, preserving its 0.75 alpha.
	var overlap := image.get_pixel(20, 40)
	check(absf(overlap.r - overlap.g) < 0.02 and absf(overlap.g - overlap.b) < 0.02 and absf(overlap.a - 0.75) < 0.025, "Nested entity overlap must receive whole-map grayscale: " + str(overlap))
	close_color(overlap, Color(0.11815, 0.11815, 0.11815, 0.75), "Grayscale of composed translucent overlap")
	map.set_adjust_color(0, 0, 0, 0)
	map.set_entity_adjust_color("probe", 0, -100, 0, 0)
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(8, 8), Color.RED, "Entity adjustment must not affect background")
	overlap = image.get_pixel(20, 40)
	check(absf(overlap.r - overlap.g) < 0.02 and absf(overlap.g - overlap.b) < 0.02, "Entity adjustment covers composed entity")
	map.position = Vector2(12, 16)
	map.scale = Vector2(0.75, 0.75)
	map.set_adjust_color(0, -100, 0, 0)
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(18, 22), Color(0.3086, 0.3086, 0.3086, 1), "Color pass follows map transform")
	map.position = Vector2.ZERO
	map.scale = Vector2.ONE
	map.set_adjust_color(0, 0, 0, 0)
	map.set_entity_adjust_color("probe", 0, 0, 0, 0)
	map.set_color_transform(Color(1, 1, 1, 0.5))
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(20, 40), Color(0.125, 0, 0.25, 0.375), "Map opacity is applied once after translucent layers overlap")
	map.set_color_transform()
	# Per-leaf authored offsets operate on straight colors even at half alpha.
	var partial := sprite(Color(0.2, 0.4, 0.6, 0.5), Vector2(4, 64))
	partial.set_meta("authored_color", [1, 1, 1, 1, 0.2, 0, 0, 0])
	map.get_sorting_root().add_child(partial)
	map._collect(partial)
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(8, 72), Color(0.2, 0.2, 0.3, 0.5), "Flash offset is independent of alpha")
	# Moving content beyond the authored viewport must expand rendering, not clip.
	partial.position = Vector2(108, 64)
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(112, 72), Color(0.2, 0.2, 0.3, 0.5), "Actor outside MapMc bounds remains visible")
	partial.queue_free()
	# Runtime actors participate in the same Y sort but never inherit map tint.
	var actor := Node2D.new()
	actor.position = Vector2(20, 40)
	actor.add_child(sprite(Color.GREEN, Vector2(-4, -16)))
	map.get_sorting_root().add_child(actor)
	map.set_adjust_color(0, -100, 0, 0)
	await frame()
	image = viewport.get_texture().get_image()
	# Behind the translucent prop: the green actor is visible through it.
	var behind := image.get_pixel(20, 36)
	check(behind.g > behind.r + 0.2 and behind.g > behind.b + 0.2, "Untinted actor must remain green behind a tinted translucent prop: " + str(behind))
	actor.position.y = 52
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(20, 40), Color.GREEN, "Untinted runtime actor Y-sorts in front of map prop")
	map.set_color_transform(Color(0.5, 0.5, 0.5, 0.5))
	await frame()
	image = viewport.get_texture().get_image()
	close_color(image.get_pixel(20, 40), Color.GREEN, "Map opacity and tint must not affect runtime actor")
	viewport.queue_free()
	await frame()
	print("MAP_RENDERING: ", "PASS" if failures == 0 else "FAIL", " (", failures, " failures)")
	quit(1 if failures else 0)
