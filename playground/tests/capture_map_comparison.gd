extends SceneTree

## Capture a converted map at its authored artwork size.
##
## Usage: godot --headless --path playground --script res://tests/capture_map_comparison.gd
##        -- OUTPUT_DIR [MAP_ID ...]
##
## With no map IDs, every converted map is captured. Needs a rendering device.

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	if DisplayServer.get_name() == "headless":
		print("MAP_CAPTURE: SKIP (requires a rendering device)")
		quit(0)
		return
	var arguments := OS.get_cmdline_user_args()
	if arguments.is_empty():
		push_error("Usage: capture_map_comparison.gd OUTPUT_DIR [MAP_ID ...]")
		quit(1)
		return
	DirAccess.make_dir_recursive_absolute(arguments[0])
	var map_ids := PackedStringArray(arguments.slice(1))
	if map_ids.is_empty():
		map_ids = MapCatalog.ids()
	for map_id in map_ids:
		var map: MapScene2D = load(MapCatalog.scene_path(map_id)).instantiate()
		map.source_playback_enabled = false
		map.ambient_enabled = false
		var viewport := SubViewport.new()
		viewport.size = Vector2i(ceili(map.artwork_bounds.size.x), ceili(map.artwork_bounds.size.y))
		viewport.transparent_bg = true
		viewport.world_2d = World2D.new()
		viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
		viewport.canvas_item_default_texture_filter = Viewport.DEFAULT_CANVAS_ITEM_TEXTURE_FILTER_LINEAR
		map.position = -map.artwork_bounds.position
		viewport.add_child(map)
		root.add_child(viewport)
		await process_frame
		await RenderingServer.frame_post_draw
		await process_frame
		await RenderingServer.frame_post_draw
		viewport.get_texture().get_image().save_png(arguments[0].path_join(map_id + ".png"))
		viewport.free()
	print("MAP_CAPTURE: %d maps" % map_ids.size())
	quit()
