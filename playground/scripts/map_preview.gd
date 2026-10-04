extends Control
var _map_details_text := ""
var _filter_info_clock := 0.0

const ACTOR = preload("res://scripts/map_test_actor.gd")
const BOUNDS_OVERLAY = preload("res://scripts/map_bounds_overlay.gd")
const CATALOG_PATH := "res://framewright/maps/catalog.json"

# The delivered scene script is git-ignored, so the map root stays untyped and
# resolves its API at run time instead of through a global class name.
var map
var actor: Node2D
var bounds_overlay: Node2D
var canvas := Node2D.new()
var entries: Array[Dictionary] = []
var visible_indices: Array[int] = []
var current_index := 0
var zoom := 1.0
var pan := Vector2.ZERO
var moving := false
var anchors := false
var ambient_enabled := false
var source_playback := true
var adjustments := [0.0, 0.0, 0.0, 0.0] # hue, saturation, brightness, contrast
var color_sliders: Array[HSlider] = []
var color_values: Array[Label] = []
var title_label: Label
var info: Label
var warnings_label: Label
var sidebar: PanelContainer
var search_box: LineEdit
var map_list: ItemList
var zoom_slider: HSlider

func _ready() -> void:
	get_window().content_scale_size = Vector2i(1600, 900)
	get_window().size = Vector2i(1600, 900)
	RenderingServer.set_default_clear_color(Color("0c202d"))
	add_child(canvas)
	_build_ui()
	_load_catalog()
	resized.connect(_layout)

func _load_catalog() -> void:
	var file := FileAccess.open(CATALOG_PATH, FileAccess.READ)
	if file == null:
		warnings_label.text = "Map catalog is missing. Run `tdsheep-forge build maps` first."
		return
	var parsed: Variant = JSON.parse_string(file.get_as_text())
	if not parsed is Dictionary or not parsed.get("entries") is Array:
		warnings_label.text = "Map catalog is invalid. Run `tdsheep-forge build maps` again."
		return
	for entry in parsed.entries:
		if entry is Dictionary and entry.get("status") == "success" and entry.has("scene"):
			entries.append(entry)
	if entries.is_empty():
		warnings_label.text = "No converted map scenes are available."
		return
	_filter_maps("")
	if not visible_indices.is_empty():
		_select_map(0)

func _filter_maps(query: String) -> void:
	if not is_instance_valid(map_list):
		return
	var needle := query.strip_edges().to_lower()
	visible_indices.clear()
	map_list.clear()
	for index in entries.size():
		var entry: Dictionary = entries[index]
		var label := "%s · %s" % [entry.get("name", ""), entry.get("id", "")]
		if needle.is_empty() or label.to_lower().contains(needle):
			visible_indices.append(index)
			map_list.add_item(label)
			map_list.set_item_metadata(map_list.item_count - 1, index)
	if current_index in visible_indices:
		var selected_row := visible_indices.find(current_index)
		map_list.select(selected_row)
	elif not visible_indices.is_empty():
		_select_map(visible_indices[0])

func _select_map(index: int) -> void:
	if entries.is_empty():
		return
	current_index = posmod(index, entries.size())
	if is_instance_valid(map_list):
		var row := visible_indices.find(current_index)
		if row >= 0:
			map_list.select(row)
			map_list.ensure_current_is_visible()
	_load_map()

func _on_map_selected(row: int) -> void:
	if row >= 0 and row < visible_indices.size():
		_select_map(visible_indices[row])

func _load_map() -> void:
	if not is_instance_valid(title_label) or entries.is_empty():
		return
	if is_instance_valid(map):
		canvas.remove_child(map)
		map.queue_free()
	if is_instance_valid(bounds_overlay):
		canvas.remove_child(bounds_overlay)
		bounds_overlay.queue_free()
	map = null
	actor = null
	bounds_overlay = null
	var entry: Dictionary = entries[current_index]
	var packed := load(str(entry.scene)) as PackedScene
	if packed == null:
		title_label.text = "%s · %s" % [entry.get("name", ""), entry.get("id", "")]
		warnings_label.text = "Could not load %s" % entry.get("scene", "")
		info.text = ""
		_layout()
		return
	map = packed.instantiate()
	canvas.add_child(map)
	bounds_overlay = BOUNDS_OVERLAY.new()
	bounds_overlay.set("bounds", _map_frame())
	bounds_overlay.z_index = 100
	canvas.add_child(bounds_overlay)
	map.ambient_enabled = ambient_enabled
	map.source_playback_enabled = source_playback
	map.set_anchor_debug(anchors)
	map.set_adjust_color(adjustments[0], adjustments[1], adjustments[2], adjustments[3])
	actor = Node2D.new()
	actor.set_script(ACTOR)
	actor.position = _map_frame().get_center()
	map.get_sorting_root().add_child(actor)
	zoom = 1.0
	pan = Vector2.ZERO
	zoom_slider.set_value_no_signal(zoom)
	title_label.text = "%s · %s" % [entry.get("name", ""), entry.get("id", "")]
	_update_map_details(entry)
	_layout()

func _update_map_details(entry: Dictionary) -> void:
	# The readable manifest is only available through `playground sync
	# --with-debug`; the runtime diagnostics stand alone without it.
	var manifest_path := "res://debug/maps/%s/map.json" % entry.get("id", "")
	var warnings: Array = []
	var svg_count := 0
	var png_count := 0
	var diagnostics: Dictionary = map.conversion_diagnostics
	if diagnostics.is_empty():
		var manifest_file := FileAccess.open(manifest_path, FileAccess.READ)
		if manifest_file:
			var parsed = JSON.parse_string(manifest_file.get_as_text())
			if parsed is Dictionary:
				diagnostics = parsed.get("diagnostics", {})
	warnings = diagnostics.get("warnings", [])
	svg_count = diagnostics.get("svg_count", diagnostics.get("unique_svg_count", 0))
	png_count = diagnostics.get("png_count", diagnostics.get("unique_png_count", 0))
	var stats = map.statistics()
	var level_text := " · Lv %s" % entry.need_lev if entry.has("need_lev") else ""
	_map_details_text = "%s%s\n%d visible sprites · %d SVG · %d baked PNG\n%.1f MiB texture data" % [entry.get("id", ""), level_text, stats.sprites_visible, svg_count, png_count, float(stats.texture_image_bytes) / 1048576.0]
	_update_filter_info()
	warnings_label.text = "\n".join(warnings) if not warnings.is_empty() else "No conversion warnings"

func _update_filter_info() -> void:
	if not is_instance_valid(map):
		return
	var stats = map.filter_statistics()
	info.text = _map_details_text + "\n%d filter targets · %.2f MiB\n%d filter materials · %d redraw requests\n%d pending · %d requested this frame" % [stats.filter_targets, float(stats.filter_target_bytes)/1048576.0, stats.filter_materials, stats.filter_redraw_requests, stats.filter_targets_pending, stats.filter_redraws_last_frame]

func _layout() -> void:
	if not is_instance_valid(sidebar):
		return
	sidebar.position = Vector2(size.x - 394, 28)
	sidebar.size = Vector2(366, size.y - 56)
	if not is_instance_valid(map):
		return
	var available := Vector2(maxf(100.0, size.x - 430.0), maxf(100.0, size.y - 54.0))
	var frame := _map_frame()
	var fit := minf(available.x / maxf(1.0, frame.size.x), available.y / maxf(1.0, frame.size.y))
	canvas.scale = Vector2.ONE * fit * zoom
	canvas.position = Vector2(18, 22) + available * 0.5 - frame.get_center() * fit * zoom + pan

func _map_frame() -> Rect2:
	if is_instance_valid(map) and map.clip_rect.size.x > 0.0 and map.clip_rect.size.y > 0.0:
		return map.clip_rect
	return map.artwork_bounds

func _build_ui() -> void:
	var header := Label.new()
	header.text = "FRAMEWRIGHT     /     MAP PLAYGROUND"
	header.position = Vector2(24, 18)
	header.add_theme_font_size_override("font_size", 13)
	header.modulate = Color("9bbbc8")
	add_child(header)
	sidebar = PanelContainer.new()
	var style := StyleBoxFlat.new()
	style.bg_color = Color("122c3b")
	style.set_corner_radius_all(12)
	style.content_margin_left = 16
	style.content_margin_right = 16
	style.content_margin_top = 16
	style.content_margin_bottom = 16
	sidebar.add_theme_stylebox_override("panel", style)
	add_child(sidebar)
	var scroll := ScrollContainer.new()
	scroll.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	scroll.size_flags_vertical = Control.SIZE_EXPAND_FILL
	sidebar.add_child(scroll)
	var box := VBoxContainer.new()
	box.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	box.add_theme_constant_override("separation", 8)
	scroll.add_child(box)
	var tag := Label.new()
	tag.text = "MANIFEST MAPS"
	tag.add_theme_font_size_override("font_size", 11)
	tag.modulate = Color("7bc9ce")
	box.add_child(tag)
	title_label = Label.new()
	title_label.add_theme_font_size_override("font_size", 19)
	title_label.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	box.add_child(title_label)
	search_box = LineEdit.new()
	search_box.placeholder_text = "Search map name or ID"
	search_box.text_changed.connect(_filter_maps)
	box.add_child(search_box)
	var navigation := HBoxContainer.new()
	var previous := Button.new()
	previous.text = "‹ Previous"
	previous.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	previous.pressed.connect(func(): _select_map(current_index - 1))
	navigation.add_child(previous)
	var next := Button.new()
	next.text = "Next ›"
	next.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	next.pressed.connect(func(): _select_map(current_index + 1))
	navigation.add_child(next)
	box.add_child(navigation)
	map_list = ItemList.new()
	map_list.custom_minimum_size = Vector2(0, 170)
	map_list.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	map_list.item_selected.connect(_on_map_selected)
	box.add_child(map_list)
	var color_header := Label.new()
	color_header.text = "FLASH ADJUST COLOR"
	color_header.add_theme_font_size_override("font_size", 11)
	color_header.modulate = Color("7bc9ce")
	box.add_child(color_header)
	var color_names := ["Hue", "Saturation", "Brightness", "Contrast"]
	var mins := [-180.0, -100.0, -100.0, -100.0]
	var maxes := [180.0, 100.0, 100.0, 100.0]
	for index in 4:
		var control := VBoxContainer.new()
		control.add_theme_constant_override("separation", 2)
		var header_row := HBoxContainer.new()
		var label := Label.new()
		label.text = color_names[index]
		label.size_flags_horizontal = Control.SIZE_EXPAND_FILL
		header_row.add_child(label)
		var value_label := Label.new()
		value_label.text = "0"
		value_label.horizontal_alignment = HORIZONTAL_ALIGNMENT_RIGHT
		header_row.add_child(value_label)
		control.add_child(header_row)
		var slider := HSlider.new()
		slider.min_value = mins[index]
		slider.max_value = maxes[index]
		slider.step = 1
		slider.value = 0
		slider.size_flags_horizontal = Control.SIZE_EXPAND_FILL
		slider.value_changed.connect(_on_adjustment_changed.bind(index))
		control.add_child(slider)
		box.add_child(control)
		color_sliders.append(slider)
		color_values.append(value_label)
	var color_actions := HBoxContainer.new()
	var reset_color := Button.new()
	reset_color.text = "Reset Color"
	reset_color.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	reset_color.pressed.connect(_reset_color)
	color_actions.add_child(reset_color)
	var reset_view := Button.new()
	reset_view.text = "Reset View"
	reset_view.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	reset_view.pressed.connect(_reset_view)
	color_actions.add_child(reset_view)
	box.add_child(color_actions)
	var ambient := CheckButton.new()
	ambient.text = "Synthetic ambient effects"
	ambient.button_pressed = false
	ambient.toggled.connect(func(value: bool): ambient_enabled = value; if is_instance_valid(map): map.set_ambient_enabled(value))
	box.add_child(ambient)
	var playback := CheckButton.new()
	playback.text = "Source playback"
	playback.button_pressed = source_playback
	playback.toggled.connect(func(value: bool): source_playback = value; if is_instance_valid(map): map.source_playback_enabled = value)
	box.add_child(playback)
	var anchor_toggle := CheckButton.new()
	anchor_toggle.text = "Sorting anchors"
	anchor_toggle.toggled.connect(func(value: bool): anchors = value; if is_instance_valid(map): map.set_anchor_debug(value))
	box.add_child(anchor_toggle)
	var zoom_header := Label.new()
	zoom_header.text = "ZOOM"
	zoom_header.add_theme_font_size_override("font_size", 11)
	box.add_child(zoom_header)
	zoom_slider = HSlider.new()
	zoom_slider.min_value = 0.25
	zoom_slider.max_value = 3.0
	zoom_slider.step = 0.05
	zoom_slider.value = 1.0
	zoom_slider.value_changed.connect(func(value: float): zoom = value; _layout())
	box.add_child(zoom_slider)
	info = Label.new()
	info.add_theme_font_size_override("font_size", 12)
	info.modulate = Color("93b7c5")
	info.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	box.add_child(info)
	warnings_label = Label.new()
	warnings_label.add_theme_font_size_override("font_size", 11)
	warnings_label.modulate = Color("e0ba87")
	warnings_label.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	box.add_child(warnings_label)
	var help := Label.new()
	help.text = "WASD / arrows: move actor · click: place\nMiddle drag: pan · Enter: next map"
	help.add_theme_font_size_override("font_size", 11)
	help.modulate = Color("c1d5df")
	help.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	box.add_child(help)

func _on_adjustment_changed(value: float, index: int) -> void:
	adjustments[index] = value
	color_values[index].text = str(int(value))
	if is_instance_valid(map):
		map.set_adjust_color(adjustments[0], adjustments[1], adjustments[2], adjustments[3])

func _reset_color() -> void:
	for index in adjustments.size():
		adjustments[index] = 0.0
		color_sliders[index].set_value_no_signal(0)
		color_values[index].text = "0"
	if is_instance_valid(map):
		map.set_adjust_color(0, 0, 0, 0)

func _reset_view() -> void:
	zoom = 1.0
	pan = Vector2.ZERO
	zoom_slider.set_value_no_signal(zoom)
	if is_instance_valid(actor) and is_instance_valid(map):
		actor.position = _map_frame().get_center()
	_layout()

func _process(delta: float) -> void:
	_filter_info_clock += delta
	if _filter_info_clock >= 0.5:
		_filter_info_clock = 0.0
		_update_filter_info()
	if not is_instance_valid(actor) or get_viewport().gui_get_focus_owner() is LineEdit:
		return
	var direction := Vector2(float(Input.is_physical_key_pressed(KEY_D) or Input.is_physical_key_pressed(KEY_RIGHT)) - float(Input.is_physical_key_pressed(KEY_A) or Input.is_physical_key_pressed(KEY_LEFT)), float(Input.is_physical_key_pressed(KEY_S) or Input.is_physical_key_pressed(KEY_DOWN)) - float(Input.is_physical_key_pressed(KEY_W) or Input.is_physical_key_pressed(KEY_UP)))
	actor.position += direction.normalized() * 180.0 * delta

func _unhandled_input(event: InputEvent) -> void:
	if event is InputEventMouseButton:
		if event.button_index == MOUSE_BUTTON_MIDDLE:
			moving = event.pressed
		elif event.button_index == MOUSE_BUTTON_LEFT and event.pressed and event.position.x < size.x - 410 and is_instance_valid(map):
			actor.position = map.get_local_mouse_position()
	elif event is InputEventMouseMotion and moving:
		pan += event.relative
		_layout()
	elif event is InputEventKey and event.pressed and not event.echo:
		if event.keycode == KEY_HOME:
			_reset_view()
		elif event.keycode == KEY_ENTER and not is_instance_valid(get_viewport().gui_get_focus_owner()):
			_select_map(current_index + 1)
