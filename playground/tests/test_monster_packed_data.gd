extends SceneTree
## Check every packed catalog pose against its source JSON, including colors.
func _initialize() -> void:
	var packages := 0
	var placements := 0
	for folder in DirAccess.get_directories_at("res://framewright/monsters"):
		var path := "res://framewright/monsters/%s/animation.zip" % folder
		if not FileAccess.file_exists(path):
			continue
		var source: Dictionary = JSON.parse_string(SymbolCharacter2D._load_animation_text(path))
		var prepared := SymbolCharacter2D._prepare_package(source.duplicate(true))
		assert(not prepared.is_empty(), path)
		assert(not prepared.data.has("symbols"), "Raw symbol table retained")
		for animation_index in range(source.animations.size()):
			var raw: Array = source.animations[animation_index]
			var packed: Array = prepared.data.animations[animation_index]
			assert(packed[0] == raw[0] and packed[1].is_empty())
			assert(packed[2].size() == raw[2].size())
			for matrix_index in range(raw[1].size()):
				assert(prepared.animation_matrix_tables[animation_index][matrix_index] == SymbolCharacter2D._matrix_from_array(raw[1][matrix_index]))
			for frame_index in range(raw[2].size()):
				var frame: PackedInt32Array = packed[2][frame_index]
				var rows: Array = raw[2][frame_index]
				assert(frame.size() == rows.size() * 3)
				for slot in range(rows.size()):
					assert(frame[slot * 3] == int(rows[slot][0]))
					assert(frame[slot * 3 + 1] == int(rows[slot][1]))
					assert(frame[slot * 3 + 2] == (int(rows[slot][2]) if rows[slot].size() > 2 else -1))
					placements += 1
		packages += 1
	print("Validated %d placements in %d monster packages" % [placements, packages])
	quit()
