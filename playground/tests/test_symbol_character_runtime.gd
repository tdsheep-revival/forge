extends SceneTree

const CATALOG_PATH := "res://framewright/monsters/catalog.zip"
const PLAYER_SCRIPT := preload("res://framewright/scripts/symbol_character_2d.gd")


## Package paths come from the built catalog; no resource is named here.
func _packages() -> PackedStringArray:
	var reader := ZIPReader.new()
	if reader.open(CATALOG_PATH) != OK:
		return PackedStringArray()
	var payload := reader.read_file("manifest.json")
	reader.close()
	var manifest: Variant = JSON.parse_string(payload.get_string_from_utf8())
	var paths := PackedStringArray()
	if manifest is Dictionary and manifest.get("entries") is Dictionary:
		for key in manifest.entries.keys():
			paths.append(str(manifest.entries[key]["package"]))
	paths.sort()
	return paths


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var packages := _packages()
	if packages.is_empty():
		push_error("No monster packages in the catalog; run `tdsheep-forge build monsters` first.")
		quit(1)
		return
	SymbolCharacter2D.clear_animation_data_cache()
	var character: SymbolCharacter2D = PLAYER_SCRIPT.new()
	character.playing = false
	root.add_child(character)
	await process_frame
	if not character.load_animation_data(packages[0]):
		push_error("Could not load runtime regression package: %s" % packages[0])
		quit(1)
		return
	if SymbolCharacter2D.get_cached_animation_data_count() != 1:
		push_error("The first player did not populate the shared package cache.")
		quit(1)
		return
	# A distinct package must enter the shared cache once, and an identical
	# player must reuse that entry instead of decoding the package again.
	var last_package := packages[packages.size() - 1]
	var expected_packages := 2 if last_package != packages[0] else 1
	var second: SymbolCharacter2D = PLAYER_SCRIPT.new()
	second.playing = false
	root.add_child(second)
	if not second.load_animation_data(last_package):
		push_error("A second player could not load a package from the catalog.")
		quit(1)
		return
	var third: SymbolCharacter2D = PLAYER_SCRIPT.new()
	third.playing = false
	root.add_child(third)
	if not third.load_animation_data(packages[0]):
		push_error("A third player could not reuse a cached package.")
		quit(1)
		return
	var cached_packages := SymbolCharacter2D.get_cached_animation_data_count()
	if cached_packages != expected_packages:
		push_error(
			"The shared package cache holds %d packages, expected %d."
			% [cached_packages, expected_packages]
		)
		quit(1)
		return
	second.free()
	third.free()

	var schema_version := int(character.get("_schema_version"))
	var checked_frames := 0
	for direction in character.get_available_directions():
		for action in character.get_available_actions(direction):
			character.play(direction, action)
			var frames: Array = character.get("_frames")
			var fps := float(character.get("_animation_fps"))
			if fps <= 0.0:
				push_error("Invalid FPS for %s/%s" % [direction, action])
				quit(1)
				return
			for frame_index in range(frames.size()):
				character.set("_time", float(frame_index) / fps)
				character.call("_render_pose")
				var expected: Array[String] = []
				if schema_version >= 4:
					for slot_index in range(frames[frame_index].size() / 3):
						expected.append("Slot_%d" % slot_index)
				else:
					for item in frames[frame_index]:
						expected.append("Track_%s" % str(item["track"]))
				var actual: Array[String] = []
				var visuals: Node2D = character.get("_visuals")
				for child in visuals.get_children():
					if child.visible:
						actual.append(str(child.name))
						if child.z_index != 0:
							push_error("Visible sprite escaped the shared z-index")
							quit(1)
							return
				if actual != expected:
					push_error(
						"Draw-order mismatch at %s/%s frame %d: expected %s, got %s"
						% [direction, action, frame_index, expected, actual]
					)
					quit(1)
					return
				checked_frames += 1

	var normal_visuals := character.get_node("Visuals")
	if normal_visuals is CanvasGroup:
		push_error("Neutral characters still pay the CanvasGroup render cost.")
		quit(1)
		return
	var normal_child_count := normal_visuals.get_child_count()
	var base_bounds := character.get_active_content_bounds()
	character.set_outline_glow(Color.WHITE, 2.0, 9.0, 0.5, Color.WHITE)
	var effect_visuals := character.get_node_or_null("EffectVisuals") as CanvasGroup
	if effect_visuals == null or character.get("_visuals") != effect_visuals:
		push_error("Whole-character effects did not activate the CanvasGroup.")
		quit(1)
		return
	if effect_visuals.get_child_count() != normal_child_count:
		push_error("Effect activation did not preserve the draw-slot pool.")
		quit(1)
		return
	if character.get_visual_effect_margin() != 11.0:
		push_error("Unexpected outline/glow margin.")
		quit(1)
		return
	if character.get_active_render_bounds().size.x <= base_bounds.size.x:
		push_error("Effect-aware bounds did not reserve shader margin.")
		quit(1)
		return
	character.clear_visual_effects()
	if character.get("_visuals") != normal_visuals:
		push_error("Clearing effects did not restore the direct Node2D path.")
		quit(1)
		return
	if normal_visuals.get_child_count() != normal_child_count:
		push_error("Effect removal did not preserve the draw-slot pool.")
		quit(1)
		return

	# Compiled color transforms must share one immutable material per transform,
	# and configuring one slot must not disturb another slot's material.
	if not character.load_animation_data(packages[0]):
		push_error("Could not reload the runtime regression package.")
		quit(1)
		return
	var data: Dictionary = character.get("_data")
	var colors: Array = data.get("colors", [])
	colors.append([0.5, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0])
	var first_slot := Sprite2D.new()
	var second_slot := Sprite2D.new()
	var first_index := colors.size() - 1
	character._configure_compact_color_transform(first_slot, first_index)
	if first_slot.material == null:
		push_error("A tinted slot did not receive a color-transform material.")
		quit(1)
		return
	var shared_material := first_slot.material as ShaderMaterial
	var shared_multiplier = shared_material.get_shader_parameter("color_multiplier")
	character._configure_compact_color_transform(second_slot, first_index)
	if second_slot.material != shared_material:
		push_error("Slots of one transform did not share their material.")
		quit(1)
		return
	colors.append([0.25, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0])
	character._configure_compact_color_transform(second_slot, colors.size() - 1)
	if second_slot.material == null or second_slot.material == shared_material:
		push_error("A second transform reused the first transform's material.")
		quit(1)
		return
	if shared_material.get_shader_parameter("color_multiplier") != shared_multiplier:
		push_error("Caching a second transform mutated the first material.")
		quit(1)
		return
	character._configure_compact_color_transform(second_slot, -1)
	if second_slot.material != null or first_slot.material != shared_material:
		push_error("Clearing one slot disturbed the shared material cache.")
		quit(1)
		return
	first_slot.free()
	second_slot.free()

	print(
		"Checked schema-%d package order, sharing, and effect margins across %d frames."
		% [schema_version, checked_frames]
	)
	quit()
