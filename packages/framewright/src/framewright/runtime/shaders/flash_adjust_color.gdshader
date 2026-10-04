shader_type canvas_item;
render_mode unshaded;

// Each authored layer/prop composites independently before runtime actors are
// Y-sorted into the world. There is no outer CanvasGroup around those actors.
uniform sampler2D screen_texture : hint_screen_texture, repeat_disable, filter_nearest;

uniform vec4 row_r = vec4(1.0, 0.0, 0.0, 0.0);
uniform vec4 row_g = vec4(0.0, 1.0, 0.0, 0.0);
uniform vec4 row_b = vec4(0.0, 0.0, 1.0, 0.0);
uniform vec4 row_a = vec4(0.0, 0.0, 0.0, 1.0);
uniform vec4 offsets = vec4(0.0);
uniform vec4 map_row_r = vec4(1.0, 0.0, 0.0, 0.0);
uniform vec4 map_row_g = vec4(0.0, 1.0, 0.0, 0.0);
uniform vec4 map_row_b = vec4(0.0, 0.0, 1.0, 0.0);
uniform vec4 map_row_a = vec4(0.0, 0.0, 0.0, 1.0);
uniform vec4 map_offsets = vec4(0.0);
uniform vec4 map_multiplier = vec4(1.0);
uniform vec4 map_add = vec4(0.0);

void fragment() {
	vec4 group_modulate = COLOR;
	vec4 source = textureLod(screen_texture, SCREEN_UV, 0.0);
	if (source.a > 0.0001) {
		source.rgb /= source.a;
	}
	vec4 result = vec4(
		dot(source, row_r),
		dot(source, row_g),
		dot(source, row_b),
		dot(source, row_a)
	) + offsets;
	result = clamp(result, vec4(0.0), vec4(1.0));
	if (source.a > 0.0001) {
		result = clamp(result * map_multiplier + map_add, vec4(0.0), vec4(1.0));
	}
	vec4 adjusted = vec4(dot(result, map_row_r), dot(result, map_row_g),
		dot(result, map_row_b), dot(result, map_row_a)) + map_offsets;
	COLOR = group_modulate * clamp(adjusted, vec4(0.0), vec4(1.0));
}
