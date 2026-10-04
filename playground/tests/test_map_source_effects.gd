extends SceneTree

## Source-effect checks for explicitly named maps.
##
## No map is named here. Set TDSHEEP_TEST_SOURCE_EFFECT_MAPS to a comma
## separated list of converted map IDs, and mirror the readable manifests with
## `tdsheep-forge playground sync --with-debug`.

const ENV_MAPS := "TDSHEEP_TEST_SOURCE_EFFECT_MAPS"
const MANIFEST_TEMPLATE := "res://debug/maps/%s/map.json"

var failures := 0


func check(condition: bool, message: String) -> void:
	if not condition:
		failures += 1
		push_error(message)


## Resolve the image behind a readable manifest asset path.
##
## The refinement replaces source rasters with packed atlas regions, so the
## manifest names whatever the delivered scene loads: a plain texture or an
## atlas region over a shared page.
func _texture_image(path: String) -> Image:
	if not ResourceLoader.exists(path):
		return null
	var texture := load(path) as Texture2D
	if texture == null:
		return null
	if texture is AtlasTexture:
		var region := texture as AtlasTexture
		if region.atlas == null:
			return null
		var page := region.atlas.get_image()
		if page == null:
			return null
		var rect := Rect2i(region.region.position, region.region.size)
		if not Rect2i(Vector2i.ZERO, page.get_size()).encloses(rect):
			return null
		return page.get_region(rect)
	return texture.get_image()


func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var requested := OS.get_environment(ENV_MAPS).strip_edges()
	if requested.is_empty():
		print("Source mask/blend/animation tests: SKIP (set %s)" % ENV_MAPS)
		quit(0)
		return
	for map_id in requested.split(",", false):
		_exercise(map_id.strip_edges())
	print("Source mask/blend/animation tests: %s" % ("PASS" if failures == 0 else "FAIL"))
	quit(0 if failures == 0 else 1)


func _exercise(map_id: String) -> void:
	if map_id.is_empty():
		return
	var manifest_path := MANIFEST_TEMPLATE % map_id
	if not FileAccess.file_exists(manifest_path):
		check(false, "Missing readable manifest; run `tdsheep-forge playground sync --with-debug`: " + manifest_path)
		return
	var manifest: Dictionary = JSON.parse_string(FileAccess.get_file_as_string(manifest_path))

	var effect_count := 0
	for asset: Dictionary in manifest.assets.values():
		if asset.get("effect_kind", "") not in ["mask", "blend"]:
			continue
		effect_count += 1
		var image := _texture_image(str(asset.path))
		check(image != null and not image.is_empty(), "Missing effect texture: " + str(asset.path))
		if image == null or image.is_empty():
			continue
		var visible_pixels := 0
		var transparent_pixels := 0
		var black_pixels := 0
		for y in range(image.get_height()):
			for x in range(image.get_width()):
				var pixel := image.get_pixel(x, y)
				if pixel.a > 0.5:
					visible_pixels += 1
					if maxf(pixel.r, maxf(pixel.g, pixel.b)) < 0.01:
						black_pixels += 1
				elif pixel.a == 0:
					transparent_pixels += 1
		check(visible_pixels > 0, "Masked conveyor/effect texture is empty: " + asset.path)
		check(transparent_pixels > 0, "Effect padding lost transparency: " + asset.path)
		# A darken decoration must not collapse into fully opaque black.
		check(black_pixels < visible_pixels, "Effect texture is entirely opaque black: " + asset.path)
	check(effect_count > 0, "Expected source effects for " + map_id)

	var map: MapScene2D = load("res://framewright/maps/%s/map.scn" % map_id).instantiate()
	root.add_child(map)
	check(map.source_playback_enabled, "Source conveyor animations must start playing")
	var animated := 0
	for timeline in map._timelines:
		var data: Dictionary = timeline.get_meta("timeline")
		if data.sequence.size() < 16 or data.sequence[0] == data.sequence[-1]:
			continue
		animated += 1
		map.set_source_frame(timeline.get_meta("source_path"), 0)
		map._process((data.sequence.size() - 1) / float(data.fps))
		for child in timeline.get_children():
			if child.has_meta("frame_variant"):
				check(child.visible == (int(child.get_meta("frame_variant")) == int(data.sequence[-1])), "Source conveyor frame did not advance")
	check(animated > 0, "Missing conveyor timelines in " + map_id)
	map.free()
