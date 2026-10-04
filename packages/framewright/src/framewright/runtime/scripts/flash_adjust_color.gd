class_name FlashAdjustColor
extends RefCounted
## Adobe fl.motion.AdjustColor's 4 x 5 matrix, in Flash's 0..255 offset units.

const HUE_LUMA_R := 0.213
const HUE_LUMA_G := 0.715
const HUE_LUMA_B := 0.072
const SAT_LUMA_R := 0.3086
const SAT_LUMA_G := 0.6094
const SAT_LUMA_B := 0.0820
const CONTRAST_DELTAS := [
	0.0, 0.01, 0.02, 0.04, 0.05, 0.06, 0.07, 0.08, 0.1, 0.11,
	0.12, 0.14, 0.15, 0.16, 0.17, 0.18, 0.20, 0.21, 0.22, 0.24,
	0.25, 0.27, 0.28, 0.30, 0.32, 0.34, 0.36, 0.38, 0.40, 0.42,
	0.44, 0.46, 0.48, 0.5, 0.53, 0.56, 0.59, 0.62, 0.65, 0.68,
	0.71, 0.74, 0.77, 0.80, 0.83, 0.86, 0.89, 0.92, 0.95, 0.98,
	1.0, 1.06, 1.12, 1.18, 1.24, 1.30, 1.36, 1.42, 1.48, 1.54,
	1.60, 1.66, 1.72, 1.78, 1.84, 1.90, 1.96, 2.0, 2.12, 2.25,
	2.37, 2.50, 2.62, 2.75, 2.87, 3.0, 3.2, 3.4, 3.6, 3.8,
	4.0, 4.3, 4.7, 4.9, 5.0, 5.5, 6.0, 6.5, 6.8, 7.0,
	7.3, 7.5, 7.8, 8.0, 8.4, 8.7, 9.0, 9.4, 9.6, 9.8,
	10.0,
]

static func matrix(hue: float, saturation: float, brightness: float, contrast: float) -> PackedFloat32Array:
	hue = clampf(hue, -180.0, 180.0)
	saturation = clampf(saturation, -100.0, 100.0)
	brightness = clampf(brightness, -100.0, 100.0)
	contrast = clampf(contrast, -100.0, 100.0)
	var radians := deg_to_rad(hue)
	var cosine := cos(radians)
	var sine := sin(radians)
	var hue_matrix := _rows([
		HUE_LUMA_R + cosine * (1.0 - HUE_LUMA_R) - sine * HUE_LUMA_R,
		HUE_LUMA_G - cosine * HUE_LUMA_G - sine * HUE_LUMA_G,
		HUE_LUMA_B - cosine * HUE_LUMA_B + sine * (1.0 - HUE_LUMA_B),
		0.0, 0.0,
		HUE_LUMA_R - cosine * HUE_LUMA_R + sine * 0.143,
		HUE_LUMA_G + cosine * (1.0 - HUE_LUMA_G) + sine * 0.140,
		HUE_LUMA_B - cosine * HUE_LUMA_B - sine * 0.283,
		0.0, 0.0,
		HUE_LUMA_R - cosine * HUE_LUMA_R - sine * (1.0 - HUE_LUMA_R),
		HUE_LUMA_G - cosine * HUE_LUMA_G + sine * HUE_LUMA_G,
		HUE_LUMA_B + cosine * (1.0 - HUE_LUMA_B) + sine * HUE_LUMA_B,
		0.0, 0.0,
		0.0, 0.0, 0.0, 1.0, 0.0,
	])
	var saturation_scale := 1.0 + (3.0 * saturation / 100.0 if saturation > 0.0 else saturation / 100.0)
	var inverse := 1.0 - saturation_scale
	var saturation_matrix := _rows([
		SAT_LUMA_R * inverse + saturation_scale, SAT_LUMA_G * inverse, SAT_LUMA_B * inverse, 0.0, 0.0,
		SAT_LUMA_R * inverse, SAT_LUMA_G * inverse + saturation_scale, SAT_LUMA_B * inverse, 0.0, 0.0,
		SAT_LUMA_R * inverse, SAT_LUMA_G * inverse, SAT_LUMA_B * inverse + saturation_scale, 0.0, 0.0,
		0.0, 0.0, 0.0, 1.0, 0.0,
	])
	var contrast_index := absf(contrast)
	var contrast_x: float
	if contrast < 0.0:
		contrast_x = 127.0 + contrast / 100.0 * 127.0
	else:
		var lower_index := int(floor(contrast_index))
		var fraction := contrast_index - float(lower_index)
		var contrast_delta: float = CONTRAST_DELTAS[lower_index]
		if fraction > 0.0 and lower_index < CONTRAST_DELTAS.size() - 1:
			contrast_delta = lerpf(contrast_delta, CONTRAST_DELTAS[lower_index + 1], fraction)
		contrast_x = contrast_delta * 127.0 + 127.0
	var contrast_scale := contrast_x / 127.0
	var contrast_offset := 0.5 * (127.0 - contrast_x)
	var contrast_matrix := _rows([
		contrast_scale, 0.0, 0.0, 0.0, contrast_offset,
		0.0, contrast_scale, 0.0, 0.0, contrast_offset,
		0.0, 0.0, contrast_scale, 0.0, contrast_offset,
		0.0, 0.0, 0.0, 1.0, 0.0,
	])
	var brightness_matrix := _rows([
		1.0, 0.0, 0.0, 0.0, brightness,
		0.0, 1.0, 0.0, 0.0, brightness,
		0.0, 0.0, 1.0, 0.0, brightness,
		0.0, 0.0, 0.0, 1.0, 0.0,
	])
	# Adobe fl.motion composes hue, contrast, brightness, then saturation.
	return _multiply(saturation_matrix, _multiply(brightness_matrix, _multiply(contrast_matrix, hue_matrix)))

static func _rows(values: Array) -> PackedFloat32Array:
	var result := PackedFloat32Array()
	for value in values:
		result.append(float(value))
	return result

static func _multiply(left: PackedFloat32Array, right: PackedFloat32Array) -> PackedFloat32Array:
	var result := PackedFloat32Array()
	result.resize(20)
	for row in 4:
		for column in 4:
			var value := 0.0
			for inner in 4:
				value += left[row * 5 + inner] * right[inner * 5 + column]
			result[row * 5 + column] = value
		result[row * 5 + 4] = left[row * 5 + 4]
		for inner in 4:
			result[row * 5 + 4] += left[row * 5 + inner] * right[inner * 5 + 4]
	return result
