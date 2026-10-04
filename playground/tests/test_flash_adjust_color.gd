extends SceneTree

var failures := 0

func check(condition: bool, message: String) -> void:
	if not condition:
		failures += 1
		push_error(message)

func close(actual: float, expected: float, message: String, tolerance: float = 0.0001) -> void:
	check(absf(actual - expected) <= tolerance, "%s: got %.7f, expected %.7f" % [message, actual, expected])

func _initialize() -> void:
	call_deferred("_run")

func _run() -> void:
	var shader_file := FileAccess.open("res://framewright/shaders/flash_adjust_color.gdshader", FileAccess.READ)
	check(shader_file != null, "CanvasGroup adjustment shader could not be opened")
	if shader_file:
		var shader_source := shader_file.get_as_text()
		check(shader_source.contains("hint_screen_texture") and shader_source.contains("SCREEN_UV"), "Map-wide adjustment must sample the composed CanvasGroup image")
		check(shader_source.contains("source.rgb /= source.a") and shader_source.contains(") + offsets;"), "CanvasGroup color adjustment must unpremultiply before applying the Flash matrix")
		check(not shader_source.contains("texture(TEXTURE, UV)"), "CanvasGroup adjustment must not sample a sprite texture")
	var neutral := FlashAdjustColor.matrix(0, 0, 0, 0)
	var expected_identity := [1.0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0]
	for index in expected_identity.size():
		close(neutral[index], expected_identity[index], "neutral matrix coefficient %d" % index)
	var grayscale := FlashAdjustColor.matrix(0, -100, 0, 0)
	for row in 3:
		close(grayscale[row * 5], 0.3086, "grayscale red weight")
		close(grayscale[row * 5 + 1], 0.6094, "grayscale green weight")
		close(grayscale[row * 5 + 2], 0.0820, "grayscale blue weight")
	var brightness := FlashAdjustColor.matrix(0, 0, 50, 0)
	close(brightness[4], 50, "Flash brightness offset")
	close(brightness[9], 50, "Flash brightness offset green")
	var hue := FlashAdjustColor.matrix(90, 0, 0, 0)
	close(hue[0], 0, "Flash hue 90 red coefficient")
	close(hue[2], 1, "Flash hue 90 blue coefficient")
	var combined := FlashAdjustColor.matrix(90, -50, 25, 50)
	var reference := [
		0.1698784, 0.638297, 1.1918246, 0, -38.5,
		0.5258784, 1.493297, -0.0191754, 0, -38.5,
		-0.4041216, 2.068297, 0.3358246, 0, -38.5,
		0, 0, 0, 1, 0,
	]
	for index in reference.size():
		close(combined[index], reference[index], "combined Flash reference coefficient %d" % index, 0.0003)
	var clamped := FlashAdjustColor.matrix(900, 200, 200, 200)
	check(clamped.size() == 20, "matrix must remain 4 x 5")
	var alpha := FlashAdjustColor.matrix(-180, 100, -100, 100)
	check(alpha[15] == 0 and alpha[16] == 0 and alpha[17] == 0 and alpha[18] == 1 and alpha[19] == 0, "AdjustColor must preserve alpha")
	print("FLASH_ADJUST_COLOR_TESTS: ", "PASS" if failures == 0 else "FAIL", " (", failures, " failures)")
	quit(1 if failures else 0)
