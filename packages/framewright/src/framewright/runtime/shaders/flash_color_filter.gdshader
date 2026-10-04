shader_type canvas_item;
render_mode unshaded;
varying vec4 vertex_modulate;
void vertex() { vertex_modulate = COLOR; }
uniform bool source_premultiplied = true;
uniform vec4 pre_multiplier = vec4(1.0);
uniform vec4 pre_add = vec4(0.0);
uniform bool coverage_enabled = false;
uniform vec4 coverage_color = vec4(1.0);
uniform vec4 row_r = vec4(1.0, 0.0, 0.0, 0.0);
uniform vec4 row_g = vec4(0.0, 1.0, 0.0, 0.0);
uniform vec4 row_b = vec4(0.0, 0.0, 1.0, 0.0);
uniform vec4 row_a = vec4(0.0, 0.0, 0.0, 1.0);
uniform vec4 offsets = vec4(0.0);
uniform vec4 authored_multiplier = vec4(1.0);
uniform vec4 authored_add = vec4(0.0);
uniform vec4 entity_multiplier = vec4(1.0);
uniform vec4 entity_add = vec4(0.0);
uniform vec4 map_multiplier = vec4(1.0);
uniform vec4 map_add = vec4(0.0);
void fragment() {
    vec4 modulate = vertex_modulate;
    vec4 source = texture(TEXTURE, UV);
    if (coverage_enabled) { source = vec4(coverage_color.rgb, coverage_color.a * source.r); }
    if (source.a > 0.0) {
        if (source_premultiplied) { source.rgb /= source.a; }
        source = clamp(source * pre_multiplier + pre_add, vec4(0.0), vec4(1.0));
        vec4 result = clamp(vec4(dot(source, row_r), dot(source, row_g),
            dot(source, row_b), dot(source, row_a)) + offsets, vec4(0.0), vec4(1.0));
        if (result.a > 0.0) {
            result = clamp(result * authored_multiplier + authored_add, vec4(0.0), vec4(1.0));
        }
        if (result.a > 0.0) {
            result = clamp(result * entity_multiplier + entity_add, vec4(0.0), vec4(1.0));
            result = clamp(result * map_multiplier + map_add, vec4(0.0), vec4(1.0));
        }
        COLOR = modulate * result;
    } else {
        COLOR = vec4(0.0);
    }
}
