shader_type canvas_item;

uniform bool coverage_enabled = false;
uniform vec4 coverage_color = vec4(1.0);
uniform vec4 texture_region = vec4(0.0, 0.0, 1.0, 1.0);

uniform vec4 authored_multiplier = vec4(1.0);
uniform vec4 authored_add = vec4(0.0);
uniform vec4 entity_multiplier = vec4(1.0);
uniform vec4 entity_add = vec4(0.0);
uniform vec4 map_multiplier = vec4(1.0);
uniform vec4 map_add = vec4(0.0);
uniform float ambient_time = 0.0;
uniform float ambient_kind = 0.0; // 1: pulse, 2: water
uniform float phase = 0.0;
varying vec4 vertex_modulate;

void vertex() {
	// Fragment COLOR already includes TEXTURE; sample it exactly once below.
	vertex_modulate = COLOR;
}

vec4 transform_color(vec4 value, vec4 multiplier, vec4 additive) {
	// Texture samples contain straight RGB. Flash offsets do not shrink with
	// opacity; empty texture padding has no drawing coverage to transform.
	if (value.a <= 0.0) {
		return vec4(0.0);
	}
	return clamp(value * multiplier + additive, vec4(0.0), vec4(1.0));
}
void fragment() {
	vec2 uv = UV;
	if (ambient_kind > 1.5) {
		vec2 local_uv = (UV - texture_region.xy) / texture_region.zw;
		uv.x += sin(local_uv.y * 40.0 + ambient_time * 0.5) * 0.0015 * texture_region.z;
		uv = clamp(uv, texture_region.xy, texture_region.xy + texture_region.zw);
	}
	vec4 sampled = texture(TEXTURE, uv);
	vec4 source = (coverage_enabled ? vec4(coverage_color.rgb, coverage_color.a * sampled.r) : sampled) * vertex_modulate;
	if (ambient_kind > 0.5 && ambient_kind < 1.5) {
		source.rgb *= 0.94 + 0.06 * sin(ambient_time * 1.3 + phase);
	}
	source = transform_color(source, authored_multiplier, authored_add);
	source = transform_color(source, entity_multiplier, entity_add);
	COLOR = transform_color(source, map_multiplier, map_add);
}
