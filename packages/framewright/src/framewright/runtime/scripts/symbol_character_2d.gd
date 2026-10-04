class_name SymbolCharacter2D
extends Node2D

## A compact player for compiler-produced Flash display-list snapshots.
##
## Compiler-produced pure-keyframe packages hold every complete authored pose
## at its source rate. This avoids inventing missing Flash transform points or
## tweens that can detach separately keyed limbs. The optional interpolation
## path remains available only for packages that explicitly opt into it.

signal animation_finished(direction: String, action: String)
signal animation_data_loaded(animation_path: String)

@export_file("*.zip", "*.json") var animation_data_path := ""
@export var playing := true

const EPSILON := 0.00001
const MAX_INTERPOLATION_ROTATION := 30.0 * PI / 180.0
const DIRECTION_ORDER := ["down", "left", "up", "right"]
const ACTION_ORDER := ["walk", "die"]
const TRACK_COLOR_TRANSFORM_SHADER := preload("res://framewright/shaders/symbol_color_transform.gdshader")
const CHARACTER_EFFECT_SHADER := preload("res://framewright/shaders/symbol_character_effects.gdshader")

const HOVER_COLOR_MULTIPLIER := Color(1.08, 1.04, 0.72, 1.0)
const HOVER_COLOR_ADD := Color(0.06, 0.04, 0.0, 0.0)
const HOVER_OUTLINE_COLOR := Color(1.0, 0.91, 0.28, 0.95)
const HOVER_OUTLINE_WIDTH := 1.5
const HOVER_GLOW_COLOR := Color(1.0, 0.72, 0.08, 0.9)
const HOVER_GLOW_RADIUS := 9.0
const DEFAULT_HOVER_GLOW_STRENGTH := 0.72

static var _shared_packages: Dictionary = {}

var _data: Dictionary = {}
var _package: Dictionary = {}
var _schema_version := 0
var _directions: Dictionary = {}
var _instances: Dictionary = {}
var _slot_instances: Array[Sprite2D] = []
var _slot_symbol_indices: Array[int] = []
var _slot_color_indices: Array[int] = []
var _normal_visuals: Node2D
var _effect_visuals: CanvasGroup
var _visuals: Node2D
var _character_effect_material: ShaderMaterial
var _direction := "down"
var _action := "walk"
var _animation: Variant = {}
var _animation_index := -1
var _frames: Array = []
var _animation_matrices: Array = []
var _animation_fps := 0.0
var _animation_duration := 0.0
var _animation_loop := false
var _root_matrix := Transform2D.IDENTITY
var _root_matrix_without_scale := Transform2D.IDENTITY
var _direction_matrix := Transform2D.IDENTITY
var _use_authored_root_scale := true
var _anchor := Vector2.ZERO
var _time := 0.0
var _finished_emitted := false
var _rendered_frame := -1
var _render_dirty := true

# These are whole-character effects. They intentionally live separately from
# the authored per-placement Flash CXFORM values rendered by each Sprite2D.
var _base_color_multiplier := Color.WHITE
var _base_color_add := Color(0.0, 0.0, 0.0, 0.0)
var _outline_color := Color.WHITE
var _outline_width := 0.0
var _glow_color := Color.WHITE
var _glow_radius := 0.0
var _glow_strength := 0.0
var _hovered := false
var _hover_glow_strength := DEFAULT_HOVER_GLOW_STRENGTH


func _ready() -> void:
	_ensure_visuals()
	_apply_visual_effects()
	if animation_data_path.is_empty():
		# Catalog-driven callers intentionally create an empty reusable player
		# and load its first package after the child node enters the tree.
		return
	load_animation_data(animation_data_path)


## Load a generated character package without replacing this node. This lets a
## level keep a small pool of players and load at most its active monster kinds.
func load_animation_data(path: String) -> bool:
	_ensure_visuals()
	animation_data_path = path
	_clear_rendered_instances()
	_data = {}
	_package = {}
	_schema_version = 0
	_directions = {}
	_animation = {}
	_animation_index = -1
	_frames = []
	_animation_matrices = []
	_animation_fps = 0.0
	_animation_duration = 0.0
	_animation_loop = false
	_time = 0.0
	_finished_emitted = false
	_rendered_frame = -1
	_render_dirty = true

	if animation_data_path.is_empty():
		push_error("SymbolCharacter2D needs animation_data_path.")
		return false
	_package = _load_shared_package(animation_data_path)
	if _package.is_empty():
		return false
	_data = _package["data"]
	_schema_version = int(_package["schema_version"])
	_directions = _package.get("directions", _data.get("directions", {}))
	_load_root_transform()
	_apply_anchor()

	if _directions.is_empty():
		push_error("Symbol-track data has no directions: %s" % animation_data_path)
		_data = {}
		_package = {}
		return false
	if not _directions.has(_direction):
		_direction = _first_direction(_directions)
	var direction_data: Dictionary = _directions[_direction]
	var actions: Dictionary = direction_data.get("actions", {})
	if not actions.has(_action):
		_action = _first_action(actions)
	play(_direction, _action)
	animation_data_loaded.emit(animation_data_path)
	return true


## Decode and validate a kind before its instances are spawned. Parsed data,
## Transform2D tables, and atlas textures are shared. Call the cache-clear API
## after removing a level's players to release kinds that are no longer active.
static func preload_animation_data(path: String) -> bool:
	var package := _load_shared_package(path)
	return not package.is_empty() and _preload_package_textures(package)


## Drop cached metadata after a level transition if the game does not want to
## retain packages for previously visited kinds. Existing players remain valid.
static func clear_animation_data_cache(path := "") -> void:
	if path.is_empty():
		_shared_packages.clear()
	else:
		_shared_packages.erase(path)


static func get_cached_animation_data_count() -> int:
	return _shared_packages.size()


static func _load_shared_package(path: String) -> Dictionary:
	if _shared_packages.has(path):
		return _shared_packages[path]
	var text := _load_animation_text(path)
	if text.is_empty():
		return {}
	var parsed = JSON.parse_string(text)
	if not parsed is Dictionary:
		push_error("Could not parse symbol animation data: %s" % path)
		return {}
	var prepared := _prepare_package(parsed)
	if prepared.is_empty():
		push_error("Unsupported or malformed symbol animation data: %s" % path)
		return {}
	prepared["source_path"] = path
	_shared_packages[path] = prepared
	return prepared


static func _load_animation_text(path: String) -> String:
	if path.ends_with(".json"):
		return FileAccess.get_file_as_string(path)
	var archive := ZIPReader.new()
	if archive.open(path) != OK:
		push_error("Could not open symbol animation data: %s" % path)
		return ""
	var payload: PackedByteArray = archive.read_file("animation.json")
	archive.close()
	if payload.is_empty():
		push_error("Compressed symbol animation data is missing animation.json: %s" % path)
		return ""
	return payload.get_string_from_utf8()


static func _preload_package_textures(package: Dictionary) -> bool:
	var data: Dictionary = package["data"]
	var pages: Array = data.get("atlas_pages", [])
	var textures: Array = package["textures"]
	for page_index in range(pages.size()):
		if textures[page_index] != null:
			continue
		var texture := _load_package_texture(package, page_index)
		if texture == null:
			return false
		textures[page_index] = texture
	return true


static func _load_package_texture(package: Dictionary, page_index: int) -> Texture2D:
	var page = package["data"]["atlas_pages"][page_index]
	var path := String(page[0]) if int(package["schema_version"]) >= 4 else String(page["path"])
	if not path.begins_with("zip://"):
		return ResourceLoader.load(path) as Texture2D
	# Deployment packages can retain compressed vector art instead of shipping
	# large imported raster textures. Rasterize once per cached monster kind.
	var archive := ZIPReader.new()
	if archive.open(package.get("source_path", "")) != OK:
		return null
	var svg := archive.read_file(path.trim_prefix("zip://"))
	archive.close()
	var image := Image.new()
	if image.load_svg_from_buffer(svg) != OK:
		push_error("Could not rasterize embedded symbol atlas: %s" % path)
		return null
	image.fix_alpha_edges()
	return ImageTexture.create_from_image(image)


static func _prepare_package(data: Dictionary) -> Dictionary:
	var schema_version := int(data.get("schema_version", 0))
	if schema_version < 1 or schema_version > 4:
		return {}
	if schema_version < 4:
		var legacy_directions = data.get("directions", {})
		var legacy_pages = data.get("atlas_pages", [])
		if not legacy_directions is Dictionary or not legacy_pages is Array:
			return {}
		var legacy_textures: Array = []
		legacy_textures.resize(legacy_pages.size())
		return {
			"schema_version": schema_version,
			"data": data,
			"directions": legacy_directions,
			"textures": legacy_textures,
		}

	var pages = data.get("atlas_pages", [])
	var symbols = data.get("symbols", [])
	var raw_root = data.get("root_transform", [])
	var raw_directions = data.get("directions", [])
	var raw_animations = data.get("animations", [])
	if not pages is Array or pages.is_empty():
		return {}
	if not symbols is Array or not raw_root is Array or raw_root.size() < 2:
		return {}
	if not raw_directions is Array or raw_directions.is_empty():
		return {}
	if not raw_animations is Array or raw_animations.is_empty():
		return {}

	var symbol_pages := PackedInt32Array()
	var symbol_regions: Array[Rect2] = []
	var symbol_transforms: Array[Transform2D] = []
	var symbol_bounds: Array[Rect2] = []
	for raw_symbol in symbols:
		if not raw_symbol is Array or raw_symbol.size() < 7:
			return {}
		var page_index := int(raw_symbol[0])
		if page_index < 0 or page_index >= pages.size():
			return {}
		var page = pages[page_index]
		if not page is Array or page.size() < 4:
			return {}
		var raster_scale := float(page[3])
		if raster_scale <= 0.0:
			return {}
		var region := Rect2(
			float(raw_symbol[1]), float(raw_symbol[2]),
			float(raw_symbol[3]), float(raw_symbol[4])
		)
		var origin := Vector2(float(raw_symbol[5]), float(raw_symbol[6]))
		var inverse_raster_scale := 1.0 / raster_scale
		symbol_pages.append(page_index)
		symbol_regions.append(region)
		symbol_transforms.append(
			Transform2D(
				Vector2(inverse_raster_scale, 0.0),
				Vector2(0.0, inverse_raster_scale),
				origin
			)
		)
		symbol_bounds.append(Rect2(origin, region.size * inverse_raster_scale))

	var directions := {}
	for raw_direction in raw_directions:
		if not raw_direction is Array or raw_direction.size() < 3:
			return {}
		var raw_direction_matrix = raw_direction[1]
		var raw_actions = raw_direction[2]
		if not raw_direction_matrix is Array or raw_direction_matrix.size() < 6:
			return {}
		if not raw_actions is Array:
			return {}
		var actions := {}
		for raw_action in raw_actions:
			if not raw_action is Array or raw_action.size() < 2:
				return {}
			var animation_index := int(raw_action[1])
			if animation_index < 0 or animation_index >= raw_animations.size():
				return {}
			actions[str(raw_action[0])] = animation_index
		directions[str(raw_direction[0])] = {
			"matrix": _matrix_from_array(raw_direction_matrix),
			"actions": actions,
		}

	var animation_matrix_tables: Array = []
	var packed_animations: Array = []
	for raw_animation in raw_animations:
		if not raw_animation is Array or raw_animation.size() < 3:
			return {}
		var raw_matrices = raw_animation[1]
		var raw_frames = raw_animation[2]
		if not raw_matrices is Array or not raw_frames is Array or raw_frames.is_empty():
			return {}
		var matrices: Array[Transform2D] = []
		for raw_matrix in raw_matrices:
			if not raw_matrix is Array or raw_matrix.size() < 6:
				return {}
			matrices.append(_matrix_from_array(raw_matrix))
		var frames: Array = []
		for raw_frame in raw_frames:
			if not raw_frame is Array:
				return {}
			var frame := PackedInt32Array()
			frame.resize(raw_frame.size() * 3)
			for slot in range(raw_frame.size()):
				var item = raw_frame[slot]
				if not item is Array or item.size() < 2:
					return {}
				var symbol_index := int(item[0])
				var matrix_index := int(item[1])
				var color_index := int(item[2]) if item.size() >= 3 else -1
				if symbol_index < 0 or symbol_index >= symbols.size():
					return {}
				if matrix_index < 0 or matrix_index >= matrices.size():
					return {}
				if color_index < -1 or color_index >= data.get("colors", []).size():
					return {}
				frame[slot * 3] = symbol_index
				frame[slot * 3 + 1] = matrix_index
				frame[slot * 3 + 2] = color_index
			frames.append(frame)
		packed_animations.append([bool(raw_animation[0]), [], frames])
		animation_matrix_tables.append(matrices)

	if not raw_root[0] is Array or raw_root[0].size() < 6:
		return {}
	if not raw_root[1] is Array or raw_root[1].size() < 6:
		return {}
	# Release JSON placement rows and raw matrix arrays after normalization.
	# A packed triple costs 12 bytes instead of an Array plus numeric Variants.
	data["animations"] = packed_animations
	data.erase("symbols")
	data["directions"] = []
	var textures: Array = []
	textures.resize(pages.size())
	return {
		"schema_version": schema_version,
		"data": data,
		"directions": directions,
		"root_matrix": _matrix_from_array(raw_root[0]),
		"root_matrix_without_scale": _matrix_from_array(raw_root[1]),
		"symbol_pages": symbol_pages,
		"symbol_regions": symbol_regions,
		"symbol_transforms": symbol_transforms,
		"symbol_bounds": symbol_bounds,
		"animation_matrix_tables": animation_matrix_tables,
		"color_materials": {},
		"textures": textures,
	}


func _process(delta: float) -> void:
	if _frames.is_empty() or not playing:
		return
	if _animation_duration <= 0.0:
		return
	_time += delta
	if _animation_loop:
		_time = fmod(_time, _animation_duration)
	else:
		_time = minf(_time, _animation_duration)
		if is_equal_approx(_time, _animation_duration) and not _finished_emitted:
			_finished_emitted = true
			animation_finished.emit(_direction, _action)
	_render_pose()


func play(direction: String, action: String) -> void:
	if _data.is_empty():
		_direction = direction
		_action = action
		return
	if not _directions.has(direction):
		push_error("Unknown direction: %s" % direction)
		return
	var direction_data: Dictionary = _directions[direction]
	var actions: Dictionary = direction_data.get("actions", {})
	if not actions.has(action):
		push_error("Unknown action %s for %s" % [action, direction])
		return
	_direction = direction
	_action = action
	if _schema_version >= 4:
		_animation_index = int(actions[action])
		_direction_matrix = direction_data["matrix"]
		_animation = _data["animations"][_animation_index]
		_animation_matrices = _package["animation_matrix_tables"][_animation_index]
		_frames = _animation[2]
		_animation_fps = float(_data["fps"])
		_animation_duration = float(_frames.size()) / _animation_fps
		_animation_loop = bool(_animation[0])
	else:
		var animation_name: String = actions[action]
		_direction_matrix = _matrix_from_array(direction_data["matrix"])
		_animation = _data["animations"][animation_name]
		_animation_index = -1
		_animation_matrices = []
		_frames = _animation.get("frames", [])
		_animation_fps = float(_animation.get("fps", 0.0))
		_animation_duration = float(_animation.get("duration", 0.0))
		_animation_loop = bool(_animation.get("loop", false))
	_time = 0.0
	_finished_emitted = false
	_rendered_frame = -1
	_render_dirty = true
	_render_pose()


func get_direction() -> String:
	return _direction


func get_action() -> String:
	return _action


func get_available_directions() -> PackedStringArray:
	var result := PackedStringArray()
	for direction in DIRECTION_ORDER:
		if _directions.has(direction):
			result.append(direction)
	var remaining: Array = _directions.keys()
	remaining.sort()
	for direction in remaining:
		var direction_name := str(direction)
		if not result.has(direction_name):
			result.append(direction_name)
	return result


func get_available_actions(direction := _direction) -> PackedStringArray:
	var result := PackedStringArray()
	if not _directions.has(direction):
		return result
	var direction_data: Dictionary = _directions[direction]
	var actions: Dictionary = direction_data.get("actions", {})
	for action in ACTION_ORDER:
		if actions.has(action):
			result.append(action)
	var remaining: Array = actions.keys()
	remaining.sort()
	for action in remaining:
		var action_name := str(action)
		if not result.has(action_name):
			result.append(action_name)
	return result


## The source root wrapper is kept separately from direction-specific scale.
## Most catalog roots are unit scale; callers can inspect the rare non-unit
## values and choose whether to retain them without changing registration.
func set_use_authored_root_scale(enabled: bool) -> void:
	if _use_authored_root_scale == enabled:
		return
	_use_authored_root_scale = enabled
	_render_dirty = true
	_render_pose()


func is_using_authored_root_scale() -> bool:
	return _use_authored_root_scale


func get_authored_root_scale() -> Vector2:
	return _matrix_scale_components(_root_matrix)


func has_non_unit_authored_root_scale() -> bool:
	var scale := get_authored_root_scale()
	return absf(scale.x - 1.0) > 0.001 or absf(absf(scale.y) - 1.0) > 0.001


## Shift the composed visual so this node's origin becomes ``anchor`` in the
## current Flash-local coordinate system. The default Vector2.ZERO retains the
## exported MovieClip registration point exactly.
func set_anchor(anchor: Vector2) -> void:
	_anchor = anchor
	_apply_anchor()


func get_anchor() -> Vector2:
	return _anchor


func get_anchor_candidates() -> Dictionary:
	var bounds := _get_unanchored_content_bounds()
	return {
		"flash_origin": Vector2.ZERO,
		"visual_bottom": Vector2(bounds.get_center().x, bounds.end.y),
		"visual_center": bounds.get_center(),
	}


func get_content_bounds() -> Rect2:
	var bounds := _get_unanchored_content_bounds()
	bounds.position -= _anchor
	return bounds


## Bounds for the selected direction/action across its presentable source
## frames.  This deliberately differs from get_content_bounds(), which is the
## package-wide envelope useful for choosing pivots.  A side death may extend
## far beyond a downward walk; using that package-wide envelope to frame the
## preview made an otherwise normal small walk look tiny.
func get_active_content_bounds() -> Rect2:
	if _frames.is_empty():
		return get_content_bounds()
	if _schema_version >= 4:
		return _get_compact_active_content_bounds()
	var frames: Array = _frames
	var symbols: Dictionary = _data.get("symbols", {})
	var pages: Array = _data.get("atlas_pages", [])
	var has_bounds := false
	var bounds := Rect2()
	var parent_matrix := _effective_root_matrix() * _direction_matrix
	for raw_frame in frames:
		if not raw_frame is Array:
			continue
		for raw_item in raw_frame:
			if not raw_item is Dictionary:
				continue
			var item: Dictionary = raw_item
			var symbol_key := str(item.get("symbol", ""))
			if not symbols.has(symbol_key):
				continue
			var symbol: Dictionary = symbols[symbol_key]
			var local_bounds := _symbol_local_bounds(symbol, pages)
			if local_bounds.size.x <= 0.0 or local_bounds.size.y <= 0.0:
				continue
			var matrix_values = item.get("matrix", [])
			if not matrix_values is Array or matrix_values.size() < 6:
				continue
			var transformed := _transform_rect(local_bounds, parent_matrix * _matrix_from_array(matrix_values))
			bounds = transformed if not has_bounds else bounds.merge(transformed)
			has_bounds = true
	if not has_bounds:
		return get_content_bounds()
	bounds.position -= _anchor
	return bounds


func _get_compact_active_content_bounds() -> Rect2:
	var symbol_bounds: Array = _package["symbol_bounds"]
	var has_bounds := false
	var bounds := Rect2()
	var parent_matrix := _effective_root_matrix() * _direction_matrix
	for frame: PackedInt32Array in _frames:
		for offset in range(0, frame.size(), 3):
			var symbol_index := frame[offset]
			var matrix_index := frame[offset + 1]
			var transformed := _transform_rect(
				symbol_bounds[symbol_index],
				parent_matrix * _animation_matrices[matrix_index]
			)
			bounds = transformed if not has_bounds else bounds.merge(transformed)
			has_bounds = true
	if not has_bounds:
		return get_content_bounds()
	bounds.position -= _anchor
	return bounds


## Shader outline/glow is sampled from the composed CanvasGroup, so it needs no
## atlas padding. This reports the extra group/culling margin at unit scale.
func get_visual_effect_margin() -> float:
	var effects := _resolved_visual_effects()
	if not _visual_effects_are_active(effects):
		return 0.0
	var spatial_radius := float(effects["outline_width"])
	if float(effects["glow_strength"]) > EPSILON:
		spatial_radius = maxf(spatial_radius, float(effects["glow_radius"]))
	return ceilf(spatial_radius) + 2.0


func get_active_render_bounds() -> Rect2:
	return get_active_content_bounds().grow(get_visual_effect_margin())


func _symbol_local_bounds(symbol: Dictionary, pages: Array) -> Rect2:
	var origin = symbol.get("origin", [])
	var region = symbol.get("region", [])
	var page_index := int(symbol.get("page", -1))
	if not origin is Array or origin.size() < 2:
		return Rect2()
	if not region is Array or region.size() < 4:
		return Rect2()
	if page_index < 0 or page_index >= pages.size():
		return Rect2()
	var page: Dictionary = pages[page_index]
	var raster_scale := float(page.get("raster_scale", 1.0))
	if raster_scale <= 0.0:
		return Rect2()
	return Rect2(
		float(origin[0]),
		float(origin[1]),
		float(region[2]) / raster_scale,
		float(region[3]) / raster_scale
	)


func _transform_rect(rect: Rect2, matrix: Transform2D) -> Rect2:
	var first := matrix * rect.position
	var result := Rect2(first, Vector2.ZERO)
	for point in [
		rect.position + Vector2(rect.size.x, 0.0),
		rect.position + Vector2(0.0, rect.size.y),
		rect.end,
	]:
		result = result.expand(matrix * point)
	return result


func _load_root_transform() -> void:
	# Schema-1 packages already stored root * direction in each direction matrix.
	# Keeping identity here preserves their old result, while schema-2 packages
	# can expose authored versus unit root scale explicitly.
	_root_matrix = Transform2D.IDENTITY
	_root_matrix_without_scale = Transform2D.IDENTITY
	if _schema_version >= 4:
		_root_matrix = _package["root_matrix"]
		_root_matrix_without_scale = _package["root_matrix_without_scale"]
		return
	var raw_root = _data.get("root_transform", {})
	if not raw_root is Dictionary:
		return
	var root: Dictionary = raw_root
	var authored = root.get("authored_matrix")
	if authored is Array and authored.size() >= 6:
		_root_matrix = _matrix_from_array(authored)
	var unit_scale = root.get("unit_scale_matrix")
	if unit_scale is Array and unit_scale.size() >= 6:
		_root_matrix_without_scale = _matrix_from_array(unit_scale)
	else:
		_root_matrix_without_scale = _root_matrix


func _effective_root_matrix() -> Transform2D:
	return _root_matrix if _use_authored_root_scale else _root_matrix_without_scale


func _get_unanchored_content_bounds() -> Rect2:
	var key := "content_bounds" if _use_authored_root_scale else "content_bounds_without_root_scale"
	if not _data.has(key):
		key = "content_bounds"
	if _data.has(key):
		var b: Array = _data[key]
		if b.size() >= 4:
			return Rect2(float(b[0]), float(b[1]), float(b[2]), float(b[3]))
	return Rect2()


func _apply_anchor() -> void:
	if is_instance_valid(_normal_visuals):
		_normal_visuals.position = -_anchor
	if is_instance_valid(_effect_visuals):
		_effect_visuals.position = -_anchor


## Apply a Flash-style colour transform to the composed character. This is
## useful for gameplay events and deliberately happens after authored track
## colour transforms.
func set_color_transform(multiplier: Color = Color.WHITE, additive: Color = Color(0.0, 0.0, 0.0, 0.0)) -> void:
	_base_color_multiplier = multiplier
	_base_color_add = additive
	_apply_visual_effects()


## Configure a whole-character outline and glow. Call with zero widths to hide
## either portion while retaining the other.
func set_outline_glow(
	outline_color: Color,
	outline_width: float,
	glow_radius: float = 0.0,
	glow_strength: float = 0.0,
	glow_color: Color = Color.WHITE
) -> void:
	_outline_color = outline_color
	_outline_width = maxf(outline_width, 0.0)
	_glow_color = glow_color
	_glow_radius = maxf(glow_radius, 0.0)
	_glow_strength = maxf(glow_strength, 0.0)
	_apply_visual_effects()


func clear_visual_effects() -> void:
	_base_color_multiplier = Color.WHITE
	_base_color_add = Color(0.0, 0.0, 0.0, 0.0)
	_outline_color = Color.WHITE
	_outline_width = 0.0
	_glow_color = Color.WHITE
	_glow_radius = 0.0
	_glow_strength = 0.0
	_hovered = false
	_apply_visual_effects()


## A convenient event-level highlight. It layers over any custom whole-
## character colour transform instead of replacing it.
func set_hovered(hovered: bool) -> void:
	_hovered = hovered
	_apply_visual_effects()


func set_highlight(enabled: bool) -> void:
	set_hovered(enabled)


func is_highlighted() -> bool:
	return _hovered


## Configure the halo intensity used by set_hovered()/set_highlight().
func set_highlight_glow_strength(strength: float) -> void:
	_hover_glow_strength = clampf(strength, 0.0, 2.0)
	_apply_visual_effects()


func get_highlight_glow_strength() -> float:
	return _hover_glow_strength


func _render_pose() -> void:
	if _frames.is_empty() or _animation_fps <= 0.0:
		return
	var source_position: float = maxf(_time, 0.0) * _animation_fps
	var source_frame_floor := floori(source_position)
	var base_frame := mini(source_frame_floor, _frames.size() - 1)
	if _schema_version >= 4:
		if base_frame == _rendered_frame and not _render_dirty:
			return
		_render_compact_pose(_frames[base_frame])
		_rendered_frame = base_frame
		_render_dirty = false
		return

	var animation: Dictionary = _animation
	var interpolates := bool(animation.get("interpolate", false))
	if not interpolates and base_frame == _rendered_frame and not _render_dirty:
		return
	_render_legacy_pose(base_frame, source_frame_floor, source_position)
	_rendered_frame = base_frame
	_render_dirty = false


func _render_compact_pose(frame: PackedInt32Array) -> void:
	var parent_matrix := _effective_root_matrix() * _direction_matrix
	var symbol_transforms: Array = _package["symbol_transforms"]
	var slot_count := frame.size() / 3
	for slot_index in range(slot_count):
		var offset := slot_index * 3
		var symbol_index := frame[offset]
		var matrix_index := frame[offset + 1]
		var instance := _get_or_create_slot(slot_index)
		if _slot_symbol_indices[slot_index] != symbol_index:
			_configure_compact_symbol(instance, symbol_index)
			_slot_symbol_indices[slot_index] = symbol_index
		var color_index := frame[offset + 2]
		if _slot_color_indices[slot_index] != color_index:
			_configure_compact_color_transform(instance, color_index)
			_slot_color_indices[slot_index] = color_index
		instance.transform = (
			parent_matrix
			* _animation_matrices[matrix_index]
			* symbol_transforms[symbol_index]
		)
		instance.visible = true
	for slot_index in range(slot_count, _slot_instances.size()):
		_slot_instances[slot_index].visible = false


func _render_legacy_pose(
	base_frame: int, source_frame_floor: int, source_position: float
) -> void:
	var animation: Dictionary = _animation
	var fraction: float = source_position - float(source_frame_floor)
	var next_frame := base_frame + 1
	if next_frame >= _frames.size():
		if _animation_loop and bool(animation.get("interpolate_loop", false)):
			next_frame = 0
		else:
			next_frame = base_frame
			fraction = 0.0
	var current: Array = _frames[base_frame]
	var step_transitions: Array = animation.get("step_transitions", [])
	var allow_interpolation := (
		bool(animation.get("interpolate", false)) and not step_transitions.has(base_frame)
	)
	var next_by_track: Dictionary = {}
	for raw_next_item in _frames[next_frame]:
		if raw_next_item is Dictionary:
			var next_item: Dictionary = raw_next_item
			next_by_track[str(next_item["track"])] = next_item

	var seen := {}
	var draw_order := 0
	for raw_item in current:
		if not raw_item is Dictionary:
			continue
		var item: Dictionary = raw_item
		var track_key := str(item["track"])
		seen[track_key] = true
		var instance := _get_or_create_instance(track_key)
		var symbol_key := str(item["symbol"])
		var symbol_transform := _configure_symbol(instance, symbol_key)
		# Keep every item at one z-index and express Flash depth through sibling
		# order. The compiler emits each frame in ascending display depth.
		instance.z_index = 0
		if instance.get_index() != draw_order:
			_visuals.move_child(instance, draw_order)
		draw_order += 1
		var current_matrix := _matrix_from_array(item["matrix"])
		var final_matrix := current_matrix
		var current_transforms := _transform_chain_from_item(item)
		var current_color := _color_transform_from_item(item)
		var final_color := current_color
		var candidate = next_by_track.get(track_key)
		if allow_interpolation and candidate is Dictionary:
			var next_item: Dictionary = candidate
			if str(next_item["symbol"]) == symbol_key and fraction > 0.0:
				var next_transforms := _transform_chain_from_item(next_item)
				if not current_transforms.is_empty() and current_transforms.size() == next_transforms.size():
					# Interpolate each Flash-local placement before composing it.
					# Interpolating the flattened world matrix makes a child move
					# along a chord while its parent rotates, visibly misplacing it.
					final_matrix = Transform2D.IDENTITY
					for transform_index in range(current_transforms.size()):
						var from_transform: Transform2D = current_transforms[transform_index]
						var to_transform: Transform2D = next_transforms[transform_index]
						if _can_interpolate_matrix(from_transform, to_transform):
							final_matrix *= _interpolate_matrix(from_transform, to_transform, fraction)
						else:
							final_matrix *= from_transform
				else:
					# Schema 1/2 compatibility for packages without local chains.
					var next_matrix := _matrix_from_array(next_item["matrix"])
					if _can_interpolate_matrix(current_matrix, next_matrix):
						final_matrix = _interpolate_matrix(current_matrix, next_matrix, fraction)
				final_color = _interpolate_color_transform(
					current_color, _color_transform_from_item(next_item), fraction
				)
		instance.transform = (
			_effective_root_matrix() * _direction_matrix * final_matrix * symbol_transform
		)
		_configure_color_transform(instance, final_color)
		instance.visible = true

	for track_key in _instances:
		if not seen.has(track_key):
			var hidden_instance: Sprite2D = _instances[track_key]
			hidden_instance.visible = false


func _get_or_create_slot(slot_index: int) -> Sprite2D:
	if slot_index < _slot_instances.size():
		return _slot_instances[slot_index]
	_ensure_visuals()
	var instance := Sprite2D.new()
	instance.name = "Slot_%d" % slot_index
	instance.centered = false
	instance.region_enabled = true
	instance.region_filter_clip_enabled = true
	instance.z_index = 0
	_visuals.add_child(instance)
	_slot_instances.append(instance)
	_slot_symbol_indices.append(-1)
	_slot_color_indices.append(-2)
	return instance


func _configure_compact_symbol(sprite: Sprite2D, symbol_index: int) -> void:
	var page_index := int((_package["symbol_pages"] as PackedInt32Array)[symbol_index])
	sprite.texture = _get_page_texture(page_index)
	sprite.region_rect = _package["symbol_regions"][symbol_index]


func _configure_compact_color_transform(sprite: Sprite2D, color_index: int) -> void:
	if color_index < 0:
		if sprite.material != null:
			sprite.material = null
		return
	# Compiled color transforms are immutable; all slots and instances of a
	# monster kind can reuse one material per transform.
	var materials: Dictionary = _package["color_materials"]
	if not materials.has(color_index):
		# The slot may hold a material shared under another color index.
		# Detach it before configuring a new immutable cache entry.
		sprite.material = null
		_configure_color_transform(sprite, _data["colors"][color_index])
		materials[color_index] = sprite.material
	else:
		sprite.material = materials[color_index]


func _get_or_create_instance(track_key: String) -> Sprite2D:
	if _instances.has(track_key):
		return _instances[track_key]
	_ensure_visuals()
	var instance := Sprite2D.new()
	instance.name = "Track_%s" % track_key
	instance.centered = false
	instance.region_enabled = true
	instance.region_filter_clip_enabled = true
	_visuals.add_child(instance)
	_instances[track_key] = instance
	return instance


func _configure_symbol(sprite: Sprite2D, symbol_key: String) -> Transform2D:
	var symbol: Dictionary = _data["symbols"][symbol_key]
	var page_index := int(symbol["page"])
	sprite.texture = _get_page_texture(page_index)
	var raster_scale := float(_data["atlas_pages"][page_index].get("raster_scale", 1.0))
	var region: Array = symbol["region"]
	sprite.region_rect = Rect2(float(region[0]), float(region[1]), float(region[2]), float(region[3]))
	var origin: Array = symbol["origin"]
	var inverse_raster_scale := 1.0 / raster_scale
	return Transform2D(
		Vector2(inverse_raster_scale, 0.0),
		Vector2(0.0, inverse_raster_scale),
		Vector2(float(origin[0]), float(origin[1]))
	)


func _get_page_texture(page_index: int) -> Texture2D:
	var textures: Array = _package["textures"]
	if textures[page_index] == null:
		textures[page_index] = _load_package_texture(_package, page_index)
		if textures[page_index] == null:
			push_error("Could not load symbol atlas page: %d" % page_index)
	return textures[page_index] as Texture2D


func _configure_color_transform(sprite: Sprite2D, transform: Array) -> void:
	if _color_transform_is_neutral(transform):
		if sprite.material != null:
			sprite.material = null
		return
	var material := sprite.material as ShaderMaterial
	if material == null or material.shader != TRACK_COLOR_TRANSFORM_SHADER:
		material = ShaderMaterial.new()
		material.shader = TRACK_COLOR_TRANSFORM_SHADER
		sprite.material = material
	material.set_shader_parameter(
		"color_multiplier", Color(float(transform[0]), float(transform[1]), float(transform[2]), float(transform[3]))
	)
	material.set_shader_parameter(
		"color_add", Color(float(transform[4]), float(transform[5]), float(transform[6]), float(transform[7]))
	)


func _color_transform_from_item(item: Dictionary) -> Array:
	var transform = item.get("color")
	if transform is Array and transform.size() >= 8:
		var result: Array = []
		for index in range(8):
			result.append(float(transform[index]))
		return result
	return [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]


func _transform_chain_from_item(item: Dictionary) -> Array[Transform2D]:
	var result: Array[Transform2D] = []
	var transforms = item.get("transforms")
	if not transforms is Array:
		return result
	for values in transforms:
		if values is Array and values.size() >= 6:
			result.append(_matrix_from_array(values))
	return result


func _interpolate_color_transform(from: Array, to: Array, weight: float) -> Array:
	var result: Array = []
	for index in range(8):
		result.append(lerpf(float(from[index]), float(to[index]), weight))
	return result


func _color_transform_is_neutral(transform: Array) -> bool:
	var neutral := [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]
	for index in range(8):
		if absf(float(transform[index]) - float(neutral[index])) >= EPSILON:
			return false
	return true


func _ensure_visuals() -> void:
	if is_instance_valid(_normal_visuals):
		return
	_normal_visuals = get_node_or_null("Visuals") as Node2D
	if _normal_visuals == null:
		_normal_visuals = Node2D.new()
		_normal_visuals.name = "Visuals"
		add_child(_normal_visuals)
	_visuals = _normal_visuals
	_apply_anchor()


func _ensure_effect_visuals() -> void:
	if is_instance_valid(_effect_visuals):
		return
	_effect_visuals = get_node_or_null("EffectVisuals") as CanvasGroup
	if _effect_visuals == null:
		_effect_visuals = CanvasGroup.new()
		_effect_visuals.name = "EffectVisuals"
		add_child(_effect_visuals)
	_character_effect_material = _effect_visuals.material as ShaderMaterial
	if _character_effect_material == null or _character_effect_material.shader != CHARACTER_EFFECT_SHADER:
		_character_effect_material = ShaderMaterial.new()
		_character_effect_material.shader = CHARACTER_EFFECT_SHADER
		_effect_visuals.material = _character_effect_material
	_apply_anchor()


func _apply_visual_effects() -> void:
	_ensure_visuals()
	var effects := _resolved_visual_effects()
	var active := _visual_effects_are_active(effects)
	_set_effect_container_active(active)
	if not active:
		return
	_ensure_effect_visuals()
	_character_effect_material.set_shader_parameter("color_multiplier", effects["multiplier"])
	_character_effect_material.set_shader_parameter("color_add", effects["additive"])
	_character_effect_material.set_shader_parameter("outline_color", effects["outline_color"])
	_character_effect_material.set_shader_parameter("outline_width", effects["outline_width"])
	_character_effect_material.set_shader_parameter("glow_color", effects["glow_color"])
	_character_effect_material.set_shader_parameter("glow_radius", effects["glow_radius"])
	_character_effect_material.set_shader_parameter("glow_strength", effects["glow_strength"])
	var effect_margin := get_visual_effect_margin()
	_effect_visuals.fit_margin = effect_margin
	_effect_visuals.clear_margin = effect_margin


func _resolved_visual_effects() -> Dictionary:
	var multiplier := _base_color_multiplier
	var additive := _base_color_add
	var outline_color := _outline_color
	var outline_width := _outline_width
	var glow_color := _glow_color
	var glow_radius := _glow_radius
	var glow_strength := _glow_strength
	if _hovered:
		multiplier = _multiply_colors(multiplier, HOVER_COLOR_MULTIPLIER)
		additive = Color(
			additive.r * HOVER_COLOR_MULTIPLIER.r + HOVER_COLOR_ADD.r,
			additive.g * HOVER_COLOR_MULTIPLIER.g + HOVER_COLOR_ADD.g,
			additive.b * HOVER_COLOR_MULTIPLIER.b + HOVER_COLOR_ADD.b,
			additive.a * HOVER_COLOR_MULTIPLIER.a + HOVER_COLOR_ADD.a
		)
		if HOVER_OUTLINE_WIDTH >= outline_width:
			outline_color = HOVER_OUTLINE_COLOR
			outline_width = HOVER_OUTLINE_WIDTH
		if HOVER_GLOW_RADIUS >= glow_radius:
			glow_color = HOVER_GLOW_COLOR
			glow_radius = HOVER_GLOW_RADIUS
			glow_strength = maxf(glow_strength, _hover_glow_strength)
	return {
		"multiplier": multiplier,
		"additive": additive,
		"outline_color": outline_color,
		"outline_width": outline_width,
		"glow_color": glow_color,
		"glow_radius": glow_radius,
		"glow_strength": glow_strength,
	}


func _visual_effects_are_active(effects: Dictionary) -> bool:
	var multiplier: Color = effects["multiplier"]
	var additive: Color = effects["additive"]
	return (
		not multiplier.is_equal_approx(Color.WHITE)
		or not additive.is_equal_approx(Color(0.0, 0.0, 0.0, 0.0))
		or float(effects["outline_width"]) > EPSILON
		or (
			float(effects["glow_radius"]) > EPSILON
			and float(effects["glow_strength"]) > EPSILON
		)
	)


func _set_effect_container_active(active: bool) -> void:
	var target: Node2D
	if active:
		_ensure_effect_visuals()
		target = _effect_visuals
	else:
		target = _normal_visuals
	if _visuals == target:
		return
	for child in _visuals.get_children():
		child.reparent(target, false)
	_visuals = target


func _multiply_colors(left: Color, right: Color) -> Color:
	return Color(left.r * right.r, left.g * right.g, left.b * right.b, left.a * right.a)


func _clear_rendered_instances() -> void:
	for instance in _instances.values():
		if is_instance_valid(instance):
			instance.free()
	for instance in _slot_instances:
		if is_instance_valid(instance):
			instance.free()
	_instances.clear()
	_slot_instances.clear()
	_slot_symbol_indices.clear()
	_slot_color_indices.clear()


func _first_direction(directions: Dictionary) -> String:
	for direction in DIRECTION_ORDER:
		if directions.has(direction):
			return direction
	var names: Array = directions.keys()
	names.sort()
	return str(names[0]) if not names.is_empty() else ""


func _first_action(actions: Dictionary) -> String:
	for action in ACTION_ORDER:
		if actions.has(action):
			return action
	var names: Array = actions.keys()
	names.sort()
	return str(names[0]) if not names.is_empty() else ""


static func _matrix_from_array(values: Array) -> Transform2D:
	return Transform2D(
		Vector2(float(values[0]), float(values[1])),
		Vector2(float(values[2]), float(values[3])),
		Vector2(float(values[4]), float(values[5]))
	)


func _matrix_scale_components(matrix: Transform2D) -> Vector2:
	var scale_x := matrix.x.length()
	if scale_x < EPSILON:
		return Vector2.ZERO
	var determinant := matrix.x.x * matrix.y.y - matrix.x.y * matrix.y.x
	return Vector2(scale_x, determinant / scale_x)


func _interpolate_matrix(from: Transform2D, to: Transform2D, weight: float) -> Transform2D:
	# SWF stores the final affine matrix but not Animate's custom transform
	# point. Coefficient-wise interpolation makes every unknown local point
	# follow the line between its authored endpoints, so a limb attachment does
	# not require the missing shoulder-pivot metadata. Large turns are stepped
	# as complete poses before reaching this function.
	return Transform2D(
		from.x.lerp(to.x, weight),
		from.y.lerp(to.y, weight),
		from.origin.lerp(to.origin, weight)
	)


func _can_interpolate_matrix(from: Transform2D, to: Transform2D) -> bool:
	var from_determinant := from.x.x * from.y.y - from.x.y * from.y.x
	var to_determinant := to.x.x * to.y.y - to.x.y * to.y.x
	if absf(from_determinant) < EPSILON or absf(to_determinant) < EPSILON:
		return false
	if signf(from_determinant) != signf(to_determinant):
		return false
	# A large one-tick turn is usually keyed frame-by-frame artwork or has an
	# ambiguous rotation direction.  Inferring a tween here can pull a limb
	# away from the torso even though both authored source poses are attached.
	var from_rotation := float(_decompose_matrix(from).rotation)
	var to_rotation := float(_decompose_matrix(to).rotation)
	var rotation_delta := absf(wrapf(to_rotation - from_rotation, -PI, PI))
	return rotation_delta <= MAX_INTERPOLATION_ROTATION


func _decompose_matrix(matrix: Transform2D) -> Dictionary:
	# Matrix = rotation * [[scale_x, tan(skew) * scale_y], [0, scale_y]].
	# Keeping the signed Y scale preserves Flash reflection without interpolating
	# raw matrix coefficients.
	var axis_x := matrix.x
	var scale_x := axis_x.length()
	if scale_x < EPSILON:
		var scale_y_fallback := matrix.y.length()
		return {
			"sx": 0.0,
			"sy": scale_y_fallback,
			"rotation": atan2(-matrix.y.x, matrix.y.y),
			"skew": 0.0,
			"translation": matrix.origin,
		}
	var determinant := matrix.x.x * matrix.y.y - matrix.x.y * matrix.y.x
	var scale_y := determinant / scale_x
	var shear := 0.0
	if absf(scale_y) >= EPSILON:
		shear = axis_x.dot(matrix.y) / (scale_x * scale_y)
	return {
		"sx": scale_x,
		"sy": scale_y,
		"rotation": atan2(axis_x.y, axis_x.x),
		"skew": atan(shear),
		"translation": matrix.origin,
	}
