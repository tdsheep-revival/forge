extends SceneTree

const CATALOG_PATH := "res://framewright/maps/catalog.json"
var CAPTURE_DIR := OS.get_environment("SWF2GD_CAPTURE_DIR") if not OS.get_environment("SWF2GD_CAPTURE_DIR").is_empty() else "/private/tmp/swf2gd-map-captures"

var failures := 0
var completed_captures := 0
var capture_enabled := false

func check(condition: bool, message: String) -> void:
	if not condition:
		failures += 1
		push_error(message)

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var catalog: Variant = JSON.parse_string(FileAccess.get_file_as_string(CATALOG_PATH))
	check(catalog is Dictionary and not catalog.get("entries", []).is_empty(), "Expected converted maps in the catalog")
	if not catalog is Dictionary:
		quit(1)
		return
	var entries: Array = catalog.entries
	capture_enabled = DisplayServer.get_name() != "headless" or OS.get_environment("SWF2GD_CAPTURE_ALL") == "1"
	if capture_enabled:
		DirAccess.make_dir_recursive_absolute(CAPTURE_DIR)
	var previous_key := ""
	var previous_index := -2147483648
	for entry: Dictionary in entries:
		check(entry.get("status") == "success", "Map conversion failed for " + str(entry.get("id", "?")))
		var current_key := "%010d:%s" % [int(entry.get("index", -1)), str(entry.get("id", ""))]
		check(previous_key.is_empty() or current_key >= previous_key, "Catalog order is not index/ID deterministic")
		previous_key = current_key
		var map_id: String = entry.id
		check(entry.name is String and not entry.name.is_empty(), "Missing map name for " + map_id)
		var packed := load(str(entry.scene)) as PackedScene
		check(packed != null, "Scene resource failed to load: " + str(entry.scene))
		if packed == null:
			continue
		var map := packed.instantiate() as MapScene2D
		check(map != null, "Scene root has the wrong script: " + map_id)
		if map == null:
			continue
		map.ambient_enabled = false
		map.source_playback_enabled = false
		root.add_child(map)
		await process_frame
		map.set_adjust_color(25, -10, 5, 12)
		map.set_adjust_color(0, 0, 0, 0)
		check(not map.ambient_enabled and not map.source_playback_enabled, "Map did not start in the requested source-only state: " + map_id)
		check(map.artwork_bounds.size.x > 0 and map.artwork_bounds.size.y > 0, "Invalid artwork bounds: " + map_id)
		var clip_data: Array = entry.get("clip_rect", [])
		check(clip_data.size() == 4, "Catalog is missing the MapMc clip rectangle for " + map_id)
		if clip_data.size() == 4:
			check(map.clip_rect.is_equal_approx(Rect2(clip_data[0], clip_data[1], clip_data[2], clip_data[3])), "MapMc clip rectangle mismatch for " + map_id)
		check(map.get_node_or_null("ClipRect") == null, "MapMc bounds should be displayed without clipping map artwork: " + map_id)
		check(map.get_sorting_root() != null, "Missing Y-sorting world layer: " + map_id)
		check(map._color_composite != null and not map._color_composite is CanvasGroup and not map._map_materials.is_empty(), "Artwork must have color groups without enclosing runtime entities: " + map_id)
		var stats := map.statistics()
		check(stats.sprites_visible > 0 and stats.unique_textures > 0, "Map has no visible assets: " + map_id)
		check(not map.conversion_diagnostics.has("embedded_text_count") and not map.conversion_diagnostics.has("embedded_font_count"), "Converted maps must omit text and font output metadata: " + map_id)
		if map.conversion_diagnostics.is_empty():
			# The readable manifest is mirrored by `playground sync --with-debug`
			# only, so the assertions hold just when it is present.
			var manifest_path := "res://debug/maps/%s/map.json" % map_id
			if FileAccess.file_exists(manifest_path):
				var metadata: Variant = JSON.parse_string(FileAccess.get_file_as_string(manifest_path))
				if metadata is Dictionary:
					var diagnostics: Dictionary = metadata.get("diagnostics", {})
					check(not diagnostics.has("embedded_text_count") and not diagnostics.has("embedded_font_count"), "Readable maps must omit text and font output metadata: " + map_id)
					for definition: Dictionary in metadata.get("definitions", {}).values():
						check(definition.get("kind") != "text", "Readable maps must omit text definitions: " + map_id)
					check(metadata.get("source", {}).get("export") == map_id, "Export selection did not match map ID: " + map_id)
		if capture_enabled:
			root.remove_child(map)
			await _capture_map(map, map_id)
			root.add_child(map)
			await process_frame
		root.remove_child(map)
		map.queue_free()
		await process_frame
	if capture_enabled:
		check(completed_captures == entries.size(), "Expected native-scale captures for every catalog map")
	var preview_packed := load("res://map_preview.tscn") as PackedScene
	check(preview_packed != null, "Map playground scene failed to load")
	if preview_packed:
		var preview := preview_packed.instantiate()
		root.add_child(preview)
		await process_frame
		await process_frame
		check(preview.entries.size() == entries.size(), "Playground did not load every catalog entry")
		check(preview.map != null and preview.current_index == 0, "Playground did not select the first ordered map")
		check(preview.bounds_overlay != null and preview.bounds_overlay.get("bounds") == preview.map.clip_rect, "Playground did not draw MapMc bounds")
		for index in preview.entries.size():
			preview._select_map(index)
			await process_frame
			check(preview.map != null and preview.map.statistics().sprites_visible > 0, "Playground selection failed: " + str(index))
		if preview.map:
			preview.adjustments = [45.0, 20.0, -10.0, 15.0]
			preview._select_map(1)
			await process_frame
			await process_frame
			check(preview.map._adjust_color.is_equal_approx(Vector4(45, 20, -10, 15)), "Playground color adjustments did not survive map navigation")
			check(preview.actor.position.is_equal_approx(preview.map.clip_rect.get_center()), "Playground did not reset the actor on map switch")
			preview._reset_color()
			preview._reset_view()
			if capture_enabled:
				# Capture the first catalog entry; no map is named here.
				if not preview.entries.is_empty():
					preview._select_map(0)
				preview.color_sliders[1].value = -100
				await process_frame
				await RenderingServer.frame_post_draw
				await process_frame
				await RenderingServer.frame_post_draw
				root.get_texture().get_image().save_png(CAPTURE_DIR.path_join("playground_grayscale.png"))
		root.remove_child(preview)
		preview.queue_free()
	print("ALL_MAPS_RUNTIME: ", "PASS" if failures == 0 else "FAIL", " (", failures, " failures; ", completed_captures, " captures)")
	quit(1 if failures else 0)

func _capture_map(map: MapScene2D, map_id: String) -> void:
	var bounds := map.artwork_bounds
	var viewport := SubViewport.new()
	viewport.size = Vector2i(ceili(bounds.size.x), ceili(bounds.size.y))
	viewport.transparent_bg = true
	viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	viewport.world_2d = World2D.new()
	viewport.canvas_item_default_texture_filter = Viewport.DEFAULT_CANVAS_ITEM_TEXTURE_FILTER_LINEAR
	viewport.add_child(map)
	map.position = -bounds.position
	root.add_child(viewport)
	await process_frame
	await RenderingServer.frame_post_draw
	await process_frame
	await RenderingServer.frame_post_draw
	var texture := viewport.get_texture()
	if texture == null:
		check(false, "The active renderer did not expose a SubViewport texture for " + map_id)
		root.remove_child(viewport)
		viewport.remove_child(map)
		viewport.queue_free()
		await process_frame
		return
	var image := texture.get_image()
	var output := "%s/%s.png" % [CAPTURE_DIR, map_id]
	var error := image.save_png(output)
	check(error == OK, "Failed to save native-scale capture for " + map_id)
	check(image.get_width() == viewport.size.x and image.get_height() == viewport.size.y, "Capture size mismatch for " + map_id)
	if error == OK:
		completed_captures += 1
	map.set_adjust_color(0, -100, 0, 0)
	await process_frame
	await RenderingServer.frame_post_draw
	await process_frame
	await RenderingServer.frame_post_draw
	var grayscale := texture.get_image()
	var bad_pixels := 0
	var colored_pixels := 0
	for y in range(4, image.get_height(), 13):
		for x in range(4, image.get_width(), 13):
			var before := image.get_pixel(x, y)
			var after := grayscale.get_pixel(x, y)
			if before.a < 0.05:
				continue
			var expected := before.r * 0.3086 + before.g * 0.6094 + before.b * 0.082
			if maxf(before.r, maxf(before.g, before.b)) - minf(before.r, minf(before.g, before.b)) > 0.05:
				colored_pixels += 1
			if absf(after.r - expected) > 0.025 or absf(after.g - expected) > 0.025 or absf(after.b - expected) > 0.025 or absf(after.a - before.a) > 0.015:
				bad_pixels += 1
	check(colored_pixels > 0, "Capture has no colored source pixels to verify for " + map_id)
	check(bad_pixels == 0, "Map adjustment missed or changed source pixels in %s (%d mismatches)" % [map_id, bad_pixels])
	grayscale.save_png("%s/%s_grayscale.png" % [CAPTURE_DIR, map_id])
	map.set_adjust_color(0, 0, 0, 0)
	root.remove_child(viewport)
	viewport.remove_child(map)
	viewport.queue_free()
	await process_frame
