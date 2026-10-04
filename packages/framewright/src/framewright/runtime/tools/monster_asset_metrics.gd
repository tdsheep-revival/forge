extends SceneTree
## Offline measurement and byte-exact atlas quality gate.
func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var job: Dictionary = JSON.parse_string(FileAccess.get_file_as_string(OS.get_cmdline_user_args()[0]))
	var rows: Array = []
	var before := OS.get_static_memory_usage()
	for path in job.packages:
		var package: Dictionary = SymbolCharacter2D._load_shared_package(path)
		if package.is_empty():
			push_error("Invalid package: " + path)
			quit(1)
			return
	var metadata_bytes := OS.get_static_memory_usage() - before
	for asset in job.assets:
		var started := Time.get_ticks_usec()
		var texture: Texture2D
		if asset.has("package"):
			var package: Dictionary = SymbolCharacter2D._load_shared_package(asset.package)
			var loader: GDScript = load("res://framewright/scripts/symbol_character_2d.gd")
			texture = loader.call("_load_package_texture", package, int(asset.page))
		else:
			texture = load(asset.path)
		var load_usec := Time.get_ticks_usec() - started
		if texture == null:
			quit(1)
			return
		var image := texture.get_image()
		var resident_bytes := image.get_data().size()
		var format := image.get_format()
		if image.is_compressed() and image.decompress() != OK:
			push_error("Cannot decompress atlas " + asset.path)
			quit(1)
			return
		image.convert(Image.FORMAT_RGBA8)
		var pixels := image.get_data()
		var mismatch := 0
		var maximum_error := 0.0
		var squared_error := 0.0
		if job.mode == "baseline":
			var file := FileAccess.open(asset.reference, FileAccess.WRITE)
			file.store_buffer(pixels)
		else:
			var reference := FileAccess.get_file_as_bytes(asset.reference)
			if reference.size() != pixels.size():
				push_error("Atlas dimensions changed: " + asset.path)
				quit(1)
				return
			if reference != pixels:
				for i in range(0, pixels.size(), 4):
					var different := false
					for channel in range(4):
						# Composite RGB on both black and white; transparent RGB
						# must not dominate the texture-compression quality metric.
						var error := absf(float(pixels[i + 3]) - float(reference[i + 3]))
						if channel < 3:
							var black := (float(pixels[i + channel]) * pixels[i + 3] - float(reference[i + channel]) * reference[i + 3]) / 255.0
							var white := black + float(reference[i + 3]) - float(pixels[i + 3])
							error = maxf(absf(black), absf(white))
						squared_error += error * error
						maximum_error = maxf(maximum_error, error)
						different = different or pixels[i + channel] != reference[i + channel]
					if different:
						mismatch += 1
		rows.append({"path": asset.path, "load_usec": load_usec, "resident_image_bytes": resident_bytes, "format": format, "pixels": image.get_width() * image.get_height(), "different_pixels": mismatch, "max_composite_error": maximum_error, "composite_squared_error": squared_error})
	var file := FileAccess.open(job.output, FileAccess.WRITE)
	file.store_string(JSON.stringify({"metadata_static_bytes": metadata_bytes, "assets": rows}))
	print("Measured %d packages and %d atlases" % [job.packages.size(), rows.size()])
	quit()
