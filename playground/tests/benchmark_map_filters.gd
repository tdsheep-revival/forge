extends SceneTree

## Filter-target and material benchmark for converted maps.
##
## Needs a rendering device. Set TDSHEEP_BENCHMARK_MAPS to a comma separated
## map list to narrow it, then pass an output JSON path.

const ENV_MAPS := "TDSHEEP_BENCHMARK_MAPS"


func _initialize() -> void:
	call_deferred("_run")


func targets(node: Node, result: Array) -> void:
	if node is SubViewport:
		result.append(node)
	for child in node.get_children():
		targets(child, result)


func _run() -> void:
	if DisplayServer.get_name() == "headless":
		print("MAP_FILTER_BENCHMARK: SKIP (requires a rendering device)")
		quit(0)
		return
	var map_ids := MapCatalog.selected(ENV_MAPS)
	if map_ids.is_empty():
		push_error("No converted maps; run `tdsheep-forge build maps` first.")
		quit(1)
		return
	var rows: Array = []
	var viewport := SubViewport.new()
	viewport.size = Vector2i(1600, 900)
	viewport.world_2d = World2D.new()
	viewport.render_target_update_mode = SubViewport.UPDATE_ALWAYS
	root.add_child(viewport)
	for map_id in map_ids:
		var map: MapScene2D = load(MapCatalog.scene_path(map_id)).instantiate()
		viewport.add_child(map)
		map.position = -map.clip_rect.get_center() + Vector2(800, 450)
		for frame in range(5):
			await process_frame
			await RenderingServer.frame_post_draw
		var before: int = map.filter_statistics().filter_redraw_requests if map.has_method("filter_statistics") else -1
		var calls: Array = []
		for frame in range(30):
			await process_frame
			await RenderingServer.frame_post_draw
			calls.append(RenderingServer.get_rendering_info(RenderingServer.RENDERING_INFO_TOTAL_DRAW_CALLS_IN_FRAME))
		calls.sort()
		var stats: Dictionary = map.statistics()
		var subviewports: Array = []
		targets(map, subviewports)
		var bytes := 0
		for target in subviewports:
			bytes += target.size.x * target.size.y * 4
		var filters: Dictionary = map.filter_statistics() if map.has_method("filter_statistics") else {}
		rows.append({
			"map": map_id,
			"targets": subviewports.size(),
			"target_color_bytes": bytes,
			"draw_calls_median": calls[calls.size() / 2],
			"symbol_materials": stats.unique_symbol_materials,
			"redraw_requests_in_30_frames": filters.get("filter_redraw_requests", -1) - before if before >= 0 else -1,
			"filter_materials": filters.get("filter_materials", -1),
		})
		map.free()
	var arguments := OS.get_cmdline_user_args()
	if not arguments.is_empty():
		var file := FileAccess.open(arguments[0], FileAccess.WRITE)
		file.store_string(JSON.stringify(rows, "\t"))
	print("MAP_FILTER_BENCHMARK: %d maps" % rows.size())
	quit()
