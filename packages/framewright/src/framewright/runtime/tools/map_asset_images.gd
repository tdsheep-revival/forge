extends SceneTree
## Offline export helper; never used by the game runtime.
func _initialize() -> void:
	var job: Dictionary = JSON.parse_string(FileAccess.get_file_as_string(OS.get_cmdline_user_args()[0]))
	if job.get("mode", "dump") == "catalog":
		var resource := Resource.new()
		resource.set_meta("entries", job.entries)
		var result := ResourceSaver.save(resource, "res://maps/catalog.res", ResourceSaver.FLAG_COMPRESS)
		quit(0 if result == OK else 1)
		return
	var metrics: Dictionary = {}
	for asset in job.assets:
		if job.get("mode", "dump") == "coverage":
			var image := Image.load_from_file(asset.input)
			image.convert(Image.FORMAT_R8)
			var texture := ImageTexture.create_from_image(image)
			var result := ResourceSaver.save(texture, asset.output, ResourceSaver.FLAG_COMPRESS)
			if result != OK:
				quit(1)
				return
		else:
			var texture: Texture2D = load(asset.path)
			if texture == null:
				quit(1)
				return
			var image := texture.get_image()
			metrics[asset.path] = {"bytes": image.get_data_size(), "format": image.get_format(), "width": image.get_width(), "height": image.get_height()}
			if image.is_compressed() and image.decompress() != OK:
				quit(1)
				return
			if image.save_png(asset.output) != OK:
				quit(1)
				return
	if job.has("metrics_output"):
		var file := FileAccess.open(job.metrics_output, FileAccess.WRITE)
		file.store_string(JSON.stringify(metrics))
	print("MAP_ASSET_IMAGES: %d assets" % job.assets.size())
	quit()
