// Flash CXFORM for one compiler-emitted symbol track.
//
// The converter serializes multipliers followed by 8-bit additions normalized
// to 0..1. Additions are scaled by source alpha so transparent atlas padding
// cannot turn into a coloured rectangle.
shader_type canvas_item;

// These are numeric transform values, not display colours. In particular, do
// not mark them source_color: Godot's sRGB conversion would change authored
// Flash multiplier/addition values.
uniform vec4 color_multiplier = vec4(1.0);
uniform vec4 color_add = vec4(0.0);

void fragment() {
	vec4 source = texture(TEXTURE, UV) * COLOR;
	vec4 transformed = source * color_multiplier + color_add * source.a;
	COLOR = clamp(transformed, vec4(0.0), vec4(1.0));
}
