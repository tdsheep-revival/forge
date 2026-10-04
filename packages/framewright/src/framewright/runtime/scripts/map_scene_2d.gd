class_name MapScene2D
extends Node2D
## Editable map scene runtime. Actors belong below get_sorting_root().
## Color additions are normalized 0..1 offsets, not 8-bit Flash values.

const COLOR_SHADER = preload("res://framewright/shaders/map_color_transform.gdshader")
const ADJUST_SHADER = preload("res://framewright/shaders/flash_adjust_color.gdshader")
const FILTER_SHADER = preload("res://framewright/shaders/flash_color_filter.gdshader")
@export var artwork_bounds := Rect2()
## Source viewport from MapMc: local pixels in [0, endX] × [0, endY].
@export var clip_rect := Rect2()
## Empty for maps without a dedicated GUI margin. Coordinates are map-local.
@export var gui_safe_rect := Rect2()
@export var conversion_diagnostics: Dictionary = {}
@export var ambient_enabled := false
@export var source_playback_enabled := true
var _sprites: Array = []
var _timelines: Array[Node2D] = []
var _timeline_clocks: Dictionary = {}
var _time := 0.0
var _map_multiplier := Color.WHITE
var _map_additive := Color(0, 0, 0, 0)
var _entity_colors: Dictionary = {}
var _entity_groups: Dictionary = {}
var _color_composite: Node2D
var _map_materials: Array[ShaderMaterial] = []
var _symbol_materials: Dictionary = {}
var _filter_materials: Dictionary = {}
var _filter_targets: Array[SubViewport] = []
var _filter_dirty: Dictionary = {}
var _filter_redraw_requests := 0
var _filter_redraws_last_frame := 0
var _anchor_overlay: Node2D
var _adjust_color := Vector4.ZERO # hue, saturation, brightness, contrast
var _show_anchors := false

func _ready() -> void:
	_color_composite = get_node_or_null("ColorComposite") as Node2D
	# A plain parent keeps all source Z layers and Y-sorted runtime actors in
	# one canvas. Only authored layers/props receive map color materials.
	if _color_composite is CanvasGroup:
		_color_composite = _replace_group(_color_composite, false)
	var layer_root: Node2D = _color_composite if _color_composite else self
	for layer_name in ["bg", "mg", "fg"]:
		var layer := layer_root.get_node_or_null(layer_name) as Node2D
		if layer and not layer is CanvasGroup:
			_replace_group(layer, true)
	_prepare_color_filters(self)
	_collect(self)
	_anchor_overlay = Node2D.new()
	_anchor_overlay.name = "SortingAnchors"
	_anchor_overlay.z_index = 100
	_anchor_overlay.draw.connect(_draw_anchors)
	add_child(_anchor_overlay)
	set_color_transform(_map_multiplier, _map_additive)
	set_adjust_color(_adjust_color.x, _adjust_color.y, _adjust_color.z, _adjust_color.w)

func _replace_group(node: Node2D, grouped: bool) -> Node2D:
	var replacement: Node2D = CanvasGroup.new() if grouped else Node2D.new()
	replacement.name = node.name
	replacement.transform = node.transform
	replacement.z_index = node.z_index
	replacement.z_as_relative = node.z_as_relative
	replacement.visible = node.visible
	replacement.modulate = node.modulate
	replacement.self_modulate = node.self_modulate
	for key in node.get_meta_list():
		replacement.set_meta(key, node.get_meta(key))
	var parent := node.get_parent()
	var index := node.get_index()
	parent.remove_child(node)
	parent.add_child(replacement)
	parent.move_child(replacement, index)
	for child in node.get_children():
		child.reparent(replacement, false)
	node.free()
	return replacement

func _new_adjust_material() -> ShaderMaterial:
	var material_instance := ShaderMaterial.new()
	material_instance.shader = ADJUST_SHADER
	_apply_matrix(material_instance, FlashAdjustColor.matrix(0, 0, 0, 0))
	_apply_matrix(material_instance, FlashAdjustColor.matrix(0, 0, 0, 0), "map_")
	return material_instance

func _filter_bounds(node: Node, transform: Transform2D = Transform2D.IDENTITY) -> Rect2:
	var bounds := Rect2()
	if node is Node2D:
		transform = transform * node.transform
	if node is Sprite2D and node.texture != null:
		bounds = transform * node.get_rect()
	elif node is Polygon2D and not node.polygon.is_empty():
		for point in node.polygon:
			var p: Vector2 = transform * point
			bounds = bounds.expand(p) if bounds.has_area() else Rect2(p, Vector2(0.0001, 0.0001))
	# Viewport descendants draw in a different coordinate system. Their output
	# sprite already describes their bounds in this one.
	if not node is SubViewport:
		for child in node.get_children():
			var child_bounds := _filter_bounds(child, transform)
			if child_bounds.has_area():
				bounds = bounds.merge(child_bounds) if bounds.has_area() else child_bounds
	return bounds

func _prepare_color_filters(node: Node) -> void:
	for child in node.get_children():
		_prepare_color_filters(child)
	if not (node is CanvasGroup and node.has_meta("color_filter")):
		return
	var leaves: Array[Sprite2D] = []
	var pending: Array[Node] = node.get_children()
	var direct := true
	while not pending.is_empty():
		var child := pending.pop_back() as Node
		if child.has_meta("timeline") or child.has_meta("color_filter") or child is SubViewport or child is Polygon2D:
			direct = false
		if child is Sprite2D:
			leaves.append(child)
		pending.append_array(child.get_children())
	if direct and leaves.size() == 1:
		# A single drawing leaf is already composited by its SVG texture. Apply
		# the matrix directly, with no additional render target or resampling.
		var leaf := leaves[0]
		leaf.set_meta("color_filter", node.get_meta("color_filter"))
		leaf.set_meta("filter_premultiplied", false)
		if node.has_meta("filter_color"):
			leaf.set_meta("filter_color", node.get_meta("filter_color"))
		_replace_group(node, false)
		return
	var bounds := Rect2()
	for child in node.get_children():
		var child_bounds := _filter_bounds(child)
		if child_bounds.has_area():
			bounds = bounds.merge(child_bounds) if bounds.has_area() else child_bounds
	if not bounds.has_area():
		return
	bounds = bounds.grow(2.0)
	# Nested CanvasGroups sample a shared screen buffer, which cannot isolate a
	# filtered clip inside an authored layer. Give each clip its own transparent
	# target, retaining its SVG children and live timeline nodes.
	var replacement := Node2D.new()
	replacement.name = node.name
	replacement.transform = node.transform
	replacement.visible = node.visible
	replacement.z_index = node.z_index
	replacement.z_as_relative = node.z_as_relative
	for key in node.get_meta_list():
		if key not in ["color_filter", "filter_color"]:
			replacement.set_meta(key, node.get_meta(key))
	var parent := node.get_parent()
	var index := node.get_index()
	parent.remove_child(node)
	parent.add_child(replacement)
	parent.move_child(replacement, index)
	var viewport := SubViewport.new()
	viewport.size = Vector2i(maxi(1, ceili(bounds.size.x * 2)), maxi(1, ceili(bounds.size.y * 2)))
	viewport.transparent_bg = true
	viewport.world_2d = World2D.new()
	viewport.render_target_update_mode = SubViewport.UPDATE_DISABLED
	viewport.set_meta("map_filter_target", true)
	_filter_targets.append(viewport)
	_filter_dirty[viewport.get_instance_id()] = viewport
	viewport.canvas_item_default_texture_filter = Viewport.DEFAULT_CANVAS_ITEM_TEXTURE_FILTER_LINEAR
	var drawing := Node2D.new()
	drawing.set_meta("color_filter_input", true)
	drawing.position = -bounds.position * 2
	drawing.scale = Vector2(2, 2)
	viewport.add_child(drawing)
	for child in node.get_children():
		child.reparent(drawing, false)
	replacement.add_child(viewport)
	var sprite := Sprite2D.new()
	sprite.centered = false
	sprite.position = bounds.position
	sprite.scale = Vector2(0.5, 0.5)
	sprite.texture = viewport.get_texture()
	sprite.set_meta("filter_target_bytes", viewport.size.x * viewport.size.y * 4)
	sprite.set_meta("color_filter", node.get_meta("color_filter"))
	sprite.set_meta("entity", node.get_meta("filter_entity", ""))
	if node.has_meta("filter_color"):
		sprite.set_meta("filter_color", node.get_meta("filter_color"))
	replacement.add_child(sprite)
	node.free()

static func _apply_matrix(material_instance: ShaderMaterial, matrix: PackedFloat32Array, prefix: String = "") -> void:
	material_instance.set_shader_parameter(prefix + "row_r", Vector4(matrix[0], matrix[1], matrix[2], matrix[3]))
	material_instance.set_shader_parameter(prefix + "row_g", Vector4(matrix[5], matrix[6], matrix[7], matrix[8]))
	material_instance.set_shader_parameter(prefix + "row_b", Vector4(matrix[10], matrix[11], matrix[12], matrix[13]))
	material_instance.set_shader_parameter(prefix + "row_a", Vector4(matrix[15], matrix[16], matrix[17], matrix[18]))
	material_instance.set_shader_parameter(prefix + "offsets", Vector4(matrix[4], matrix[9], matrix[14], matrix[19]) / 255.0)

func _collect(node: Node, map_grouped: bool = false, filter_input: bool = false) -> void:
	filter_input = filter_input or node.has_meta("color_filter_input")
	if node is Sprite2D and node.has_meta("color_filter"):
		var filter_key := JSON.stringify([node.get_meta("color_filter"), node.get_meta("authored_color", []), node.get_meta("filter_color", []), node.get_meta("filter_premultiplied", true), node.get_meta("coverage_color", []), map_grouped, filter_input, "" if filter_input else node.get_meta("entity", "")])
		var filter_material: ShaderMaterial = _filter_materials.get(filter_key)
		if filter_material == null:
			filter_material = ShaderMaterial.new()
			_filter_materials[filter_key] = filter_material
		filter_material.shader = FILTER_SHADER
		filter_material.set_shader_parameter("source_premultiplied", node.get_meta("filter_premultiplied", true))
		_apply_matrix(filter_material, PackedFloat32Array(node.get_meta("color_filter")))
		if node.has_meta("authored_color"):
			var pre_color: Array = node.get_meta("authored_color")
			filter_material.set_shader_parameter("pre_multiplier", _color(pre_color, 0))
			filter_material.set_shader_parameter("pre_add", _color(pre_color, 4))
		if node.has_meta("coverage_color"):
			filter_material.set_shader_parameter("coverage_enabled", true)
			filter_material.set_shader_parameter("coverage_color", _color(node.get_meta("coverage_color"), 0))
		var post_color = node.get_meta("filter_color") if node.has_meta("filter_color") else null
		if post_color != null:
			filter_material.set_shader_parameter("authored_multiplier", _color(post_color, 0))
			filter_material.set_shader_parameter("authored_add", _color(post_color, 4))
		node.material = filter_material
		node.set_meta("map_color_grouped", map_grouped or filter_input)
		node.set_meta("entity_color_filtered", filter_input)
		node.set_meta("rest_position", node.position)
		_sprites.append(node)
	var authored_group := node is CanvasGroup and ((node.has_meta("entity_anchor") and node.has_meta("source_path")) or node.name in ["bg", "mg", "fg"])
	map_grouped = map_grouped or authored_group
	# Runtime entities can be present before _ready as well as spawned later.
	# Only generated drawing leaves carry authored_color; keep other materials.
	if (node is Sprite2D or node is Polygon2D) and node.has_meta("authored_color") and not node.has_meta("color_filter"):
		var sprite: Node2D = node as Node2D
		var authored: Array = sprite.get_meta("authored_color", [1, 1, 1, 1, 0, 0, 0, 0])
		var ambient: String = sprite.get_meta("ambient", "")
		var phase := float(_sprites.size()) * 1.73 if ambient in ["pulse", "water"] else 0.0
		# Share only within the same transform domain. Entity color changes must
		# never affect another entity, even if their initial colors match.
		var key := JSON.stringify([authored, map_grouped, filter_input, sprite.get_meta("entity", ""), sprite.get_meta("coverage_color", []), ambient, phase, sprite.get_meta("atlas_region", [])])
		var material_instance: ShaderMaterial = _symbol_materials.get(key)
		if material_instance == null:
			material_instance = ShaderMaterial.new()
			_symbol_materials[key] = material_instance
		material_instance.shader = COLOR_SHADER
		if sprite.has_meta("coverage_color"):
			material_instance.set_shader_parameter("coverage_enabled", true)
			material_instance.set_shader_parameter("coverage_color", _color(sprite.get_meta("coverage_color"), 0))
		material_instance.set_shader_parameter("authored_multiplier", _color(authored, 0))
		material_instance.set_shader_parameter("authored_add", _color(authored, 4))
		material_instance.set_shader_parameter("ambient_kind", 2.0 if ambient == "water" else 1.0 if ambient == "pulse" else 0.0)
		material_instance.set_shader_parameter("phase", phase)
		if sprite.has_meta("atlas_region"):
			var region: Array = sprite.get_meta("atlas_region")
			material_instance.set_shader_parameter("texture_region", Vector4(region[0], region[1], region[2], region[3]))
		sprite.material = material_instance
		sprite.set_meta("rest_position", sprite.position)
		sprite.set_meta("map_color_grouped", map_grouped)
		sprite.set_meta("entity_color_filtered", filter_input)
		_sprites.append(sprite)
	if authored_group:
		var material_instance := _new_adjust_material()
		(node as CanvasGroup).material = material_instance
		_map_materials.append(material_instance)
		if node.has_meta("entity_anchor"):
			var entity_name: String = node.get_meta("entity_anchor")
			var groups: Array = _entity_groups.get(entity_name, [])
			groups.append(material_instance)
			_entity_groups[entity_name] = groups
	if node.has_meta("timeline"):
		_timelines.append(node as Node2D)
		node.set_meta("clock", 0.0)
	for child in node.get_children():
		_collect(child, map_grouped or filter_input, filter_input)

static func _color(values: Array, index: int) -> Color:
	return Color(values[index], values[index + 1], values[index + 2], values[index + 3])

func get_sorting_root() -> Node2D:
	var composite_world := _color_composite.get_node_or_null("world") as Node2D if _color_composite else null
	return composite_world if composite_world else get_node("world") as Node2D

func set_color_transform(multiplier: Color = Color.WHITE, additive: Color = Color(0, 0, 0, 0)) -> void:
	_map_multiplier = multiplier
	_map_additive = additive
	for material_instance in _map_materials:
		material_instance.set_shader_parameter("map_multiplier", multiplier)
		material_instance.set_shader_parameter("map_add", additive)
	for sprite in _sprites:
		if not is_instance_valid(sprite):
			continue
		# Converted artwork is colored at its layer/prop group, before runtime
		# entities are drawn. Actors added to world keep their own materials.
		var grouped: bool = sprite.get_meta("map_color_grouped", false)
		sprite.material.set_shader_parameter("map_multiplier", Color.WHITE if grouped else multiplier)
		sprite.material.set_shader_parameter("map_add", Color(0, 0, 0, 0) if grouped else additive)
		var entity: String = sprite.get_meta("entity", "")
		var colors: Array = [Color.WHITE, Color(0, 0, 0, 0)] if sprite.get_meta("entity_color_filtered", false) else _entity_colors.get(entity, [Color.WHITE, Color(0, 0, 0, 0)])
		sprite.material.set_shader_parameter("entity_multiplier", colors[0])
		sprite.material.set_shader_parameter("entity_add", colors[1])

func set_entity_color_transform(entity: String, multiplier: Color = Color.WHITE, additive: Color = Color(0, 0, 0, 0)) -> void:
	_entity_colors[entity] = [multiplier, additive]
	set_color_transform(_map_multiplier, _map_additive)

func set_adjust_color(hue: float, saturation: float, brightness: float, contrast: float) -> void:
	_adjust_color = Vector4(clampf(hue, -180.0, 180.0), clampf(saturation, -100.0, 100.0), clampf(brightness, -100.0, 100.0), clampf(contrast, -100.0, 100.0))
	for material_instance in _map_materials:
		_apply_matrix(material_instance, FlashAdjustColor.matrix(_adjust_color.x, _adjust_color.y, _adjust_color.z, _adjust_color.w), "map_")

func set_entity_adjust_color(entity: String, hue: float, saturation: float, brightness: float, contrast: float) -> void:
	var matrix := FlashAdjustColor.matrix(hue, saturation, brightness, contrast)
	for material_instance in _entity_groups.get(entity, []):
		_apply_matrix(material_instance, matrix)

func set_ambient_enabled(enabled: bool) -> void:
	ambient_enabled = enabled

func set_source_frame(source_path: String, frame: int) -> void:
	for timeline in _timelines:
		if timeline.get_meta("source_path", "") == source_path:
			var data: Dictionary = timeline.get_meta("timeline")
			_select_frame(timeline, frame)
			timeline.set_meta("clock", float(frame) / float(data.fps))
			_timeline_clocks[data.instance_key] = float(frame) / float(data.fps)

func _select_frame(timeline: Node2D, frame: int) -> void:
	var data: Dictionary = timeline.get_meta("timeline")
	var sequence: Array = data.sequence
	var variant: int = int(sequence[posmod(frame, sequence.size())])
	for child in timeline.get_children():
		if child.has_meta("frame_variant"):
			var next_visible: bool = int(child.get_meta("frame_variant")) == variant
			if child.visible != next_visible:
				child.visible = next_visible
				_invalidate_filter_targets(timeline)

func _filter_visible(node: Node) -> bool:
	while node != null:
		if node is CanvasItem and not node.visible:
			return false
		node = node.get_parent()
	return true

func _invalidate_filter_targets(node: Node) -> void:
	while node != null and node != self:
		if node is SubViewport and node.has_meta("map_filter_target"):
			_filter_dirty[node.get_instance_id()] = node
		node = node.get_parent()

func invalidate_filter_contents(node: Node) -> void:
	# Runtime edits outside the built-in timeline/ambient APIs can explicitly
	# invalidate a drawing leaf or a whole filtered subtree.
	_invalidate_filter_targets(node)
	for target in _filter_targets:
		if node.is_ancestor_of(target):
			_filter_dirty[target.get_instance_id()] = target

func _flush_filter_targets() -> void:
	_filter_redraws_last_frame = 0
	for key in _filter_dirty.keys():
		var target: SubViewport = _filter_dirty[key]
		if not is_instance_valid(target):
			_filter_dirty.erase(key)
		elif _filter_visible(target):
			target.render_target_update_mode = SubViewport.UPDATE_ONCE
			_filter_dirty.erase(key)
			_filter_redraw_requests += 1
			_filter_redraws_last_frame += 1

func filter_statistics() -> Dictionary:
	var bytes := 0
	var sizes: Array[Vector2i] = []
	for target in _filter_targets:
		bytes += target.size.x * target.size.y * 4
		sizes.append(target.size)
	return {"filter_targets": _filter_targets.size(), "filter_target_bytes": bytes, "filter_target_sizes": sizes, "filter_materials": _filter_materials.size(), "filter_redraw_requests": _filter_redraw_requests, "filter_redraws_last_frame": _filter_redraws_last_frame, "filter_targets_pending": _filter_dirty.size()}

func _process(delta: float) -> void:
	if source_playback_enabled:
		var active: Dictionary = {}
		for timeline in _timelines:
			if not _filter_visible(timeline):
				continue
			var data: Dictionary = timeline.get_meta("timeline")
			var key: String = data.instance_key
			# Parent frame variants may contain copies of the same child instance.
			# Share its clock across those copies; only replacements restart it.
			if not active.has(key):
				_timeline_clocks[key] = float(_timeline_clocks.get(key, 0.0)) + delta
				active[key] = true
			var clock: float = _timeline_clocks[key]
			timeline.set_meta("clock", clock)
			_select_frame(timeline, int(floor(clock * float(data.fps))))
		for key in _timeline_clocks.keys():
			if not active.has(key):
				_timeline_clocks.erase(key)
	if not ambient_enabled:
		_flush_filter_targets()
		return
	_time += delta
	for index in _sprites.size():
		var sprite: Node2D = _sprites[index]
		if not is_instance_valid(sprite):
			continue
		var ambient: String = sprite.get_meta("ambient", "")
		if ambient.is_empty() or not _filter_visible(sprite):
			continue
		sprite.material.set_shader_parameter("ambient_time", _time)
		if ambient == "snow":
			var rest: Vector2 = sprite.get_meta("rest_position")
			sprite.position = rest + Vector2(sin(_time * 0.25 + index) * 16.0, fmod(_time * 8.0 + index * 7.0, 100.0) - 50.0)
		_invalidate_filter_targets(sprite)
	_flush_filter_targets()

func set_anchor_debug(enabled: bool) -> void:
	_show_anchors = enabled
	queue_redraw()
	if _anchor_overlay:
		_anchor_overlay.queue_redraw()

func _draw() -> void:
	if not _anchor_overlay:
		_draw_anchors()

func _draw_anchors() -> void:
	if not _show_anchors:
		return
	var target: Node2D = _anchor_overlay if _anchor_overlay else self
	for child in get_sorting_root().get_children():
		if child.has_meta("entity_anchor"):
			var p: Vector2 = child.position
			target.draw_line(p - Vector2(8, 0), p + Vector2(8, 0), Color("ffdb87"), 1.5)
			target.draw_line(p - Vector2(0, 8), p + Vector2(0, 8), Color("ffdb87"), 1.5)
			target.draw_circle(p, 3, Color("133f50"))

func statistics() -> Dictionary:
	var textures: Dictionary = {}
	var target_bytes: Dictionary = {}
	var materials: Dictionary = {}
	var visible_count := 0
	for sprite in _sprites:
		if not is_instance_valid(sprite):
			continue
		if _filter_visible(sprite):
			visible_count += 1
		if sprite.material:
			materials[sprite.material.get_instance_id()] = true
		if sprite.texture:
			var backing: Texture2D = sprite.texture
			while backing is AtlasTexture:
				backing = backing.atlas
			textures[backing.get_instance_id()] = backing
			if backing is ViewportTexture:
				target_bytes[backing.get_instance_id()] = sprite.get_meta("filter_target_bytes", 0)
	var texture_bytes := 0
	for texture in textures.values():
		if texture is ViewportTexture:
			# The dummy renderer has no image to read back. Use target storage
			# dimensions, and avoid a GPU readback in real rendering as well.
			texture_bytes += target_bytes.get(texture.get_instance_id(), 0)
			continue
		var image: Image = texture.get_image()
		if image != null:
			texture_bytes += image.get_data_size()
	var result := {"sprites_total": _sprites.size(), "sprites_visible": visible_count, "unique_textures": textures.size(), "texture_image_bytes": texture_bytes, "unique_symbol_materials": materials.size()}
	result.merge(filter_statistics())
	return result
