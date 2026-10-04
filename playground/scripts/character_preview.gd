extends Node2D

## Interactive inspection scene for the generated monster catalog.
##
## The catalog is deliberately a small ZIP manifest, while each monster keeps
## its own atlas/timeline package. Selecting a monster therefore only loads the
## package being previewed rather than preloading every generated atlas.

const CATALOG_PATH := "res://framewright/monsters/catalog.zip"
const RUNTIME_SCRIPT_PATH := "res://framewright/scripts/symbol_character_2d.gd"
const SETUP_MESSAGE := "The generated playground is missing. Run `uv run tdsheep-forge playground sync --update-lock` from the repository root, then reopen this scene."
const STAGE_ANCHOR_POINT := Vector2(700.0, 420.0)

# Typed dynamically: the delivered runtime script is git-ignored, so the scene
# has to resolve it at run time instead of relying on a global class name.
var character

var _catalog: Dictionary = {}
var _monster_keys: Array = []
var _user_scale := 1.0

var _monster_option: OptionButton
var _direction_row: HFlowContainer
var _action_row: HFlowContainer
var _direction_buttons: Dictionary = {}
var _action_buttons: Dictionary = {}
var _direction_button_group: ButtonGroup
var _action_button_group: ButtonGroup
var _root_scale_toggle: CheckButton
var _anchor_option: OptionButton
var _show_anchor_toggle: CheckButton
var _highlight_toggle: CheckButton
var _glow_strength_slider: HSlider
var _glow_strength_value: Label
var _scale_slider: HSlider
var _scale_value: Label
var _status: Label
var _anchor_mode := "flash_origin"
var _pivot_horizontal: Line2D
var _pivot_vertical: Line2D


func _ready() -> void:
	if not ResourceLoader.exists(RUNTIME_SCRIPT_PATH):
		# A tracked-files-only checkout has no generated resources; never fail
		# with a parse error, tell the operator what to run instead.
		var message := Label.new()
		message.text = SETUP_MESSAGE
		message.position = Vector2(24.0, 24.0)
		message.custom_minimum_size = Vector2(620.0, 0.0)
		message.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
		add_child(message)
		print(SETUP_MESSAGE)
		return
	character = Node2D.new()
	character.name = "SymbolCharacter2D"
	character.set_script(load(RUNTIME_SCRIPT_PATH))
	add_child(character)
	character.animation_finished.connect(_on_animation_finished)
	_ensure_pivot_marker()
	_build_controls()
	_load_catalog()
	_populate_monsters()
	call_deferred("_place_character_on_stage")


func _build_controls() -> void:
	var overlay := CanvasLayer.new()
	overlay.layer = 10
	add_child(overlay)

	var panel := PanelContainer.new()
	panel.position = Vector2(14.0, 14.0)
	panel.custom_minimum_size = Vector2(292.0, 0.0)
	overlay.add_child(panel)

	var margins := MarginContainer.new()
	margins.add_theme_constant_override("margin_left", 12)
	margins.add_theme_constant_override("margin_top", 10)
	margins.add_theme_constant_override("margin_right", 12)
	margins.add_theme_constant_override("margin_bottom", 10)
	panel.add_child(margins)

	var content := VBoxContainer.new()
	content.add_theme_constant_override("separation", 5)
	margins.add_child(content)

	var title := Label.new()
	title.text = "SWF monster preview"
	title.add_theme_font_size_override("font_size", 18)
	content.add_child(title)

	_monster_option = _add_option(content, "Monster")
	_monster_option.tooltip_text = "Each item resolves through monsters.json and may share a SWF resource."
	_monster_option.item_selected.connect(_on_monster_selected)

	_direction_row = _add_button_row(content, "Direction")
	_action_row = _add_button_row(content, "Action")

	_root_scale_toggle = CheckButton.new()
	_root_scale_toggle.text = "Use authored root scale"
	_root_scale_toggle.tooltip_text = "Keeps the root MovieClip scale from the SWF. Disable it to inspect a unit-scale root while retaining Flash registration translation."
	_root_scale_toggle.toggled.connect(_on_root_scale_toggled)
	content.add_child(_root_scale_toggle)

	_anchor_option = _add_option(content, "Anchor / pivot")
	_anchor_option.tooltip_text = "Flash origin preserves the source registration. Visual bottom and center are inspection alternatives."
	_anchor_option.item_selected.connect(_on_anchor_selected)

	_show_anchor_toggle = CheckButton.new()
	_show_anchor_toggle.text = "Show anchor marker"
	_show_anchor_toggle.button_pressed = true
	_show_anchor_toggle.toggled.connect(_on_show_anchor_toggled)
	content.add_child(_show_anchor_toggle)

	_highlight_toggle = CheckButton.new()
	_highlight_toggle.text = "Hover highlight (tint + outline + glow)"
	_highlight_toggle.toggled.connect(_on_highlight_toggled)
	content.add_child(_highlight_toggle)

	var glow_row := HBoxContainer.new()
	glow_row.add_theme_constant_override("separation", 8)
	content.add_child(glow_row)
	var glow_label := Label.new()
	glow_label.text = "Glow strength"
	glow_label.custom_minimum_size = Vector2(96.0, 0.0)
	glow_row.add_child(glow_label)
	_glow_strength_slider = HSlider.new()
	_glow_strength_slider.min_value = 0.0
	_glow_strength_slider.max_value = 2.0
	_glow_strength_slider.step = 0.01
	_glow_strength_slider.value = character.get_highlight_glow_strength()
	_glow_strength_slider.tooltip_text = "Adjusts the halo intensity used by the hover highlight."
	_glow_strength_slider.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	_glow_strength_slider.value_changed.connect(_on_glow_strength_changed)
	glow_row.add_child(_glow_strength_slider)
	_glow_strength_value = Label.new()
	_glow_strength_value.text = "%.2f" % _glow_strength_slider.value
	_glow_strength_value.custom_minimum_size = Vector2(36.0, 0.0)
	glow_row.add_child(_glow_strength_value)

	var scale_row := HBoxContainer.new()
	scale_row.add_theme_constant_override("separation", 8)
	content.add_child(scale_row)
	var scale_label := Label.new()
	scale_label.text = "Scale"
	scale_label.custom_minimum_size = Vector2(48.0, 0.0)
	scale_row.add_child(scale_label)
	_scale_slider = HSlider.new()
	_scale_slider.min_value = 0.25
	_scale_slider.max_value = 3.0
	_scale_slider.step = 0.05
	_scale_slider.value = 1.0
	_scale_slider.tooltip_text = "Uses one fixed stage scale and never auto-fits individual monsters or actions."
	_scale_slider.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	_scale_slider.value_changed.connect(_on_scale_changed)
	scale_row.add_child(_scale_slider)
	_scale_value = Label.new()
	_scale_value.text = "1.00×"
	_scale_value.custom_minimum_size = Vector2(44.0, 0.0)
	scale_row.add_child(_scale_value)

	var help := Label.new()
	help.text = "Arrows: direction   W: walk   D: die\nH: highlight   [ / ]: monster"
	help.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	help.modulate = Color(0.78, 0.82, 0.9, 1.0)
	content.add_child(help)

	_status = Label.new()
	_status.autowrap_mode = TextServer.AUTOWRAP_WORD_SMART
	_status.modulate = Color(0.85, 0.92, 1.0, 1.0)
	content.add_child(_status)


func _add_option(parent: VBoxContainer, label_text: String) -> OptionButton:
	var label := Label.new()
	label.text = label_text
	parent.add_child(label)
	var option := OptionButton.new()
	option.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	parent.add_child(option)
	return option


func _add_button_row(parent: VBoxContainer, label_text: String) -> HFlowContainer:
	var label := Label.new()
	label.text = label_text
	parent.add_child(label)
	var row := HFlowContainer.new()
	row.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	row.add_theme_constant_override("h_separation", 4)
	row.add_theme_constant_override("v_separation", 4)
	parent.add_child(row)
	return row


func _load_catalog() -> void:
	_catalog.clear()
	var archive := ZIPReader.new()
	if archive.open(CATALOG_PATH) == OK:
		var payload: PackedByteArray = archive.read_file("manifest.json")
		archive.close()
		var manifest = JSON.parse_string(payload.get_string_from_utf8())
		if manifest is Dictionary:
			var entries = manifest.get("entries", {})
			if entries is Dictionary:
				_catalog = entries
	# The catalog is produced by `tdsheep-forge build monsters`; without it the
	# preview stays empty rather than guessing at a package.
	_monster_keys = _catalog.keys()
	_monster_keys.sort()


func _populate_monsters() -> void:
	_monster_option.clear()
	for monster_key in _monster_keys:
		var item_index := _monster_option.item_count
		_monster_option.add_item(str(monster_key))
		_monster_option.set_item_metadata(item_index, monster_key)
	if _monster_option.item_count > 0:
		_monster_option.select(0)
		_on_monster_selected(0)


func _on_monster_selected(item_index: int) -> void:
	if item_index < 0 or item_index >= _monster_option.item_count:
		return
	var monster_key := str(_monster_option.get_item_metadata(item_index))
	var entry: Dictionary = _catalog.get(monster_key, {})
	var animation_path := str(entry.get("package", ""))
	var previous_path: String = character.animation_data_path
	var loaded: bool = not animation_path.is_empty() and character.load_animation_data(animation_path)
	if not previous_path.is_empty() and previous_path != animation_path:
		load(RUNTIME_SCRIPT_PATH).clear_animation_data_cache(previous_path)
	if not loaded:
		_status.text = "Could not load %s" % monster_key
		return
	_refresh_root_and_anchor_controls()
	_populate_directions()
	_populate_actions()
	_update_status()
	call_deferred("_place_character_on_stage")


func _populate_directions() -> void:
	_clear_button_row(_direction_row)
	_direction_buttons.clear()
	_direction_button_group = ButtonGroup.new()
	var directions: Array = character.get_available_directions()
	for raw_direction in directions:
		var direction := str(raw_direction)
		var button := _make_selector_button(
			direction, direction == character.get_direction(), _direction_button_group
		)
		button.tooltip_text = "Switch direction to %s" % direction
		button.pressed.connect(_on_direction_pressed.bind(direction))
		_direction_row.add_child(button)
		_direction_buttons[direction] = button


func _populate_actions() -> void:
	_clear_button_row(_action_row)
	_action_buttons.clear()
	_action_button_group = ButtonGroup.new()
	var actions: Array = character.get_available_actions(character.get_direction())
	for raw_action in actions:
		var action := str(raw_action)
		var button := _make_selector_button(action, action == character.get_action(), _action_button_group)
		button.tooltip_text = "Play %s" % action
		button.pressed.connect(_on_action_pressed.bind(action))
		_action_row.add_child(button)
		_action_buttons[action] = button


func _refresh_root_and_anchor_controls() -> void:
	var root_scale: Vector2 = character.get_authored_root_scale()
	var has_root_scale: bool = character.has_non_unit_authored_root_scale()
	_root_scale_toggle.disabled = not has_root_scale
	_root_scale_toggle.set_pressed_no_signal(character.is_using_authored_root_scale())
	if has_root_scale:
		_root_scale_toggle.text = "Use authored root scale (%.3f × %.3f)" % [root_scale.x, root_scale.y]
	else:
		_root_scale_toggle.text = "Root scale is unit (1.000 × 1.000)"

	_anchor_option.clear()
	var candidates: Dictionary = character.get_anchor_candidates()
	var anchor_entries := [
		["flash_origin", "Flash origin (0, 0)"],
		["visual_bottom", "Visual bottom"],
		["visual_center", "Visual center"],
	]
	for entry in anchor_entries:
		var mode := str(entry[0])
		var point: Vector2 = candidates.get(mode, Vector2.ZERO)
		var index := _anchor_option.item_count
		_anchor_option.add_item("%s  (%.1f, %.1f)" % [str(entry[1]), point.x, point.y])
		_anchor_option.set_item_metadata(index, mode)
	if not candidates.has(_anchor_mode):
		_anchor_mode = "flash_origin"
	for index in range(_anchor_option.item_count):
		if str(_anchor_option.get_item_metadata(index)) == _anchor_mode:
			_anchor_option.select(index)
			break
	_apply_anchor_mode()


func _apply_anchor_mode() -> void:
	var candidates: Dictionary = character.get_anchor_candidates()
	var anchor: Vector2 = candidates.get(_anchor_mode, Vector2.ZERO)
	character.set_anchor(anchor)


func _on_root_scale_toggled(enabled: bool) -> void:
	character.set_use_authored_root_scale(enabled)
	_refresh_root_and_anchor_controls()
	_update_status()
	call_deferred("_place_character_on_stage")


func _on_anchor_selected(index: int) -> void:
	if index < 0 or index >= _anchor_option.item_count:
		return
	_anchor_mode = str(_anchor_option.get_item_metadata(index))
	_apply_anchor_mode()
	_update_status()
	_place_character_on_stage()


func _on_show_anchor_toggled(_enabled: bool) -> void:
	_update_pivot_marker()


func _make_selector_button(label_text: String, selected: bool, button_group: ButtonGroup) -> Button:
	var button := Button.new()
	button.text = label_text.capitalize()
	button.toggle_mode = true
	button.size_flags_horizontal = Control.SIZE_SHRINK_BEGIN
	button.button_group = button_group
	button.button_pressed = selected
	return button


func _clear_button_row(row: HFlowContainer) -> void:
	for child in row.get_children():
		row.remove_child(child)
		child.queue_free()


func _set_selected_button(buttons: Dictionary, selected: String) -> void:
	if not buttons.has(selected):
		return
	var button: Button = buttons[selected]
	button.button_pressed = true


func _on_direction_pressed(direction: String) -> void:
	var directions: Array = character.get_available_directions()
	if not directions.has(direction):
		return
	var actions: Array = character.get_available_actions(direction)
	var action: String = character.get_action()
	if not actions.has(action) and not actions.is_empty():
		action = actions[0]
	character.play(direction, action)
	_set_selected_button(_direction_buttons, direction)
	_populate_actions()
	_update_status()
	call_deferred("_place_character_on_stage")


func _on_action_pressed(action: String) -> void:
	if not character.get_available_actions(character.get_direction()).has(action):
		return
	character.play(character.get_direction(), action)
	_set_selected_button(_action_buttons, action)
	_update_status()
	call_deferred("_place_character_on_stage")


func _on_highlight_toggled(enabled: bool) -> void:
	character.set_hovered(enabled)


func _on_glow_strength_changed(value: float) -> void:
	character.set_highlight_glow_strength(value)
	_glow_strength_value.text = "%.2f" % value


func _on_scale_changed(value: float) -> void:
	_user_scale = value
	_scale_value.text = "%.2f×" % _user_scale
	_place_character_on_stage()


func _ensure_pivot_marker() -> void:
	_pivot_horizontal = Line2D.new()
	_pivot_horizontal.width = 2.0
	_pivot_horizontal.default_color = Color(0.2, 0.95, 1.0, 0.95)
	_pivot_horizontal.z_index = 100
	add_child(_pivot_horizontal)
	_pivot_vertical = Line2D.new()
	_pivot_vertical.width = 2.0
	_pivot_vertical.default_color = Color(0.2, 0.95, 1.0, 0.95)
	_pivot_vertical.z_index = 100
	add_child(_pivot_vertical)


func _update_pivot_marker() -> void:
	if not is_instance_valid(_pivot_horizontal) or not is_instance_valid(_pivot_vertical):
		return
	var visible_marker := _show_anchor_toggle != null and _show_anchor_toggle.button_pressed
	_pivot_horizontal.visible = visible_marker
	_pivot_vertical.visible = visible_marker
	if not visible_marker:
		return
	var point: Vector2 = character.position
	var radius := 9.0
	_pivot_horizontal.points = PackedVector2Array([point + Vector2(-radius, 0.0), point + Vector2(radius, 0.0)])
	_pivot_vertical.points = PackedVector2Array([point + Vector2(0.0, -radius), point + Vector2(0.0, radius)])


func _place_character_on_stage() -> void:
	# Every selected source pivot attaches to the same stage coordinate. Monster
	# and action bounds deliberately do not affect position or scale.
	character.position = STAGE_ANCHOR_POINT
	character.scale = Vector2.ONE * _user_scale
	_update_pivot_marker()


func _update_status() -> void:
	if _monster_option.item_count == 0:
		return
	var monster_key := str(_monster_option.get_item_metadata(_monster_option.selected))
	var entry: Dictionary = _catalog.get(monster_key, {})
	var root_scale: Vector2 = character.get_authored_root_scale()
	var root_scale_mode := "authored" if character.is_using_authored_root_scale() else "unit-root inspection"
	var anchor: Vector2 = character.get_anchor()
	_status.text = "%s → %s\n%s / %s\nroot %.3f × %.3f (%s)\nanchor %.1f, %.1f → stage %.0f, %.0f" % [
		monster_key,
		str(entry.get("res", monster_key)),
		character.get_direction(),
		character.get_action(),
		root_scale.x,
		root_scale.y,
		root_scale_mode,
		anchor.x,
		anchor.y,
		STAGE_ANCHOR_POINT.x,
		STAGE_ANCHOR_POINT.y,
	]


func _unhandled_key_input(event: InputEvent) -> void:
	if not event.pressed or event.echo:
		return
	match event.keycode:
		KEY_LEFT:
			_select_direction("left")
		KEY_RIGHT:
			_select_direction("right")
		KEY_UP:
			_select_direction("up")
		KEY_DOWN:
			_select_direction("down")
		KEY_W:
			_select_action("walk")
		KEY_D:
			_select_action("die")
		KEY_H:
			_highlight_toggle.button_pressed = not _highlight_toggle.button_pressed
			character.set_hovered(_highlight_toggle.button_pressed)
		KEY_BRACKETLEFT:
			_select_relative_monster(-1)
		KEY_BRACKETRIGHT:
			_select_relative_monster(1)


func _select_direction(direction: String) -> void:
	if _direction_buttons.has(direction):
		_set_selected_button(_direction_buttons, direction)
		_on_direction_pressed(direction)


func _select_action(action: String) -> void:
	if _action_buttons.has(action):
		_set_selected_button(_action_buttons, action)
		_on_action_pressed(action)


func _select_relative_monster(offset: int) -> void:
	if _monster_option.item_count == 0:
		return
	var next_index := posmod(_monster_option.selected + offset, _monster_option.item_count)
	_monster_option.select(next_index)
	_on_monster_selected(next_index)


func _on_animation_finished(_direction: String, _action: String) -> void:
	# Death animation intentionally holds on its final drawing.
	pass
