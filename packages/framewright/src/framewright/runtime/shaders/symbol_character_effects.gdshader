// Applied to SymbolCharacter2D's CanvasGroup after its same-z Sprite2D tracks
// have been composed. This makes the outline follow the character silhouette
// rather than producing seams around individual pieces.
shader_type canvas_item;
render_mode unshaded;

// Flash-style numeric transform values; keep these out of source_color's sRGB
// conversion so authored multipliers and additions retain their exact values.
uniform vec4 color_multiplier = vec4(1.0);
uniform vec4 color_add = vec4(0.0);

uniform vec4 outline_color : source_color = vec4(1.0, 0.9, 0.2, 1.0);
uniform float outline_width : hint_range(0.0, 32.0, 0.25) = 0.0;

uniform vec4 glow_color : source_color = vec4(1.0, 0.72, 0.08, 1.0);
uniform float glow_radius : hint_range(0.0, 48.0, 0.25) = 0.0;
uniform float glow_strength : hint_range(0.0, 2.0, 0.01) = 0.0;

// CanvasGroup supplies its already-composed child result through the screen
// texture. This is deliberately not TEXTURE: CanvasGroup material shaders do
// not have Sprite2D's atlas texture built-ins.
// Keep Godot's conventional name here: CanvasGroup's built-in compositor uses
// the same special screen sampler and enables SCREEN_UV for it.
uniform sampler2D screen_texture : hint_screen_texture, repeat_disable, filter_nearest;

const float FULL_TURN = 6.28318530718;
const int RING_SAMPLES = 12;


float max_alpha_on_ring(float radius, vec2 center_uv, vec2 pixel_size) {
	if (radius <= 0.0) {
		return 0.0;
	}
	float alpha = 0.0;
	for (int sample_index = 0; sample_index < RING_SAMPLES; sample_index++) {
		float angle = FULL_TURN * float(sample_index) / float(RING_SAMPLES);
		vec2 offset = vec2(cos(angle), sin(angle)) * pixel_size * radius;
		alpha = max(alpha, textureLod(screen_texture, center_uv + offset, 0.0).a);
	}
	return alpha;
}


void fragment() {
	// CanvasGroup stores its intermediate colour premultiplied. Convert back to
	// straight alpha before applying Flash-style colour math below.
	vec4 canvas_modulate = COLOR;
	vec2 screen_uv = SCREEN_UV;
	vec2 pixel_size = vec2(1.0) / vec2(textureSize(screen_texture, 0));
	vec4 source = textureLod(screen_texture, screen_uv, 0.0);
	if (source.a > 0.00001) {
		source.rgb /= source.a;
	}
	vec4 character = source * color_multiplier + color_add * source.a;
	character = clamp(character, vec4(0.0), vec4(1.0));

	float source_alpha = source.a;
	float outline_alpha = max(max_alpha_on_ring(outline_width, screen_uv, pixel_size) - source_alpha, 0.0);

	// Sampling both the middle and outer glow rings gives a soft, inexpensive
	// halo while retaining a single predictable shader pass for every monster.
	float glow_alpha = 0.0;
	if (glow_radius > 0.0 && glow_strength > 0.0) {
		float middle = max_alpha_on_ring(glow_radius * 0.5, screen_uv, pixel_size);
		float outer = max_alpha_on_ring(glow_radius, screen_uv, pixel_size);
		glow_alpha = max(max(middle * 0.55, outer * 0.3) - source_alpha, 0.0);
		glow_alpha = clamp(glow_alpha * glow_strength, 0.0, 1.0);
	}

	float glow_a = glow_alpha * glow_color.a;
	float outline_a = outline_alpha * outline_color.a;

	// Compose glow, outline, then the transformed character in premultiplied
	// space; CanvasItem's normal blend mode receives straight-alpha output.
	vec3 premultiplied_rgb = glow_color.rgb * glow_a;
	float result_alpha = glow_a;
	premultiplied_rgb = outline_color.rgb * outline_a + premultiplied_rgb * (1.0 - outline_a);
	result_alpha = outline_a + result_alpha * (1.0 - outline_a);
	premultiplied_rgb = character.rgb * character.a + premultiplied_rgb * (1.0 - character.a);
	result_alpha = character.a + result_alpha * (1.0 - character.a);

	if (result_alpha <= 0.00001) {
		COLOR = vec4(0.0);
	} else {
		// Preserve CanvasGroup modulate/self_modulate. Godot's built-in group
		// compositor also multiplies its sampled result by the incoming COLOR.
		COLOR = canvas_modulate * vec4(premultiplied_rgb / result_alpha, result_alpha);
	}
}
