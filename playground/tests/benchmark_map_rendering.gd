extends SceneTree

## Draw-call and symbol-material benchmark for converted maps.
##
## Needs a rendering device. Set TDSHEEP_BENCHMARK_MAPS to a comma separated
## map list to narrow it, then pass an output JSON path.

const ENV_MAPS := "TDSHEEP_BENCHMARK_MAPS"


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	if DisplayServer.get_name() == "headless":
		print("MAP_RENDER_BENCHMARK: SKIP (requires a rendering device)")
		quit(0)
		return
	var map_ids := MapCatalog.selected(ENV_MAPS)
	if map_ids.is_empty():
		push_error("No converted maps; run `tdsheep-forge build maps` first.")
		quit(1)
		return
	var viewport := SubViewport.new()
	viewport.size = Vector2i(1600, 900)
	viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	viewport.world_2d = World2D.new()
	root.add_child(viewport)
	var result: Array = []
	for map_id in map_ids:
		var map: MapScene2D = load(MapCatalog.scene_path(map_id)).instantiate()
		viewport.add_child(map)
		map.position = -map.clip_rect.get_center() + Vector2(800, 450)
		var materials: Dictionary = {}
		for sprite in map._sprites:
			materials[sprite.material.get_instance_id()] = true
		var calls: Array = []
		for frame in range(20):
			await process_frame
			await RenderingServer.frame_post_draw
			if frame >= 5:
				calls.append(RenderingServer.get_rendering_info(RenderingServer.RENDERING_INFO_TOTAL_DRAW_CALLS_IN_FRAME))
		calls.sort()
		result.append({"map": map_id, "symbol_materials": materials.size(), "draw_calls_median": calls[calls.size() / 2], "statistics": map.statistics()})
		map.free()
	var arguments := OS.get_cmdline_user_args()
	if not arguments.is_empty():
		var file := FileAccess.open(arguments[0], FileAccess.WRITE)
		file.store_string(JSON.stringify(result, "\t"))
	print("MAP_RENDER_BENCHMARK: %d maps" % result.size())
	quit()
