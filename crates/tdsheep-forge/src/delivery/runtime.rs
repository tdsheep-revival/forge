//! The delivered Godot runtime layer.
//!
//! The scripts and shaders are embedded as bytes, so a binary copied out of the
//! checkout still delivers exactly the files the checkout holds. Nothing here
//! authors, patches or reformats them; the resource paths of the earlier Python
//! pipeline move to the repository root in the cutover commit, and these include
//! paths move with them.
//!
//! The build-time tool scripts are deliberately absent: they serve a throwaway
//! export project and are never delivered.

/// Every delivered runtime file: its project-relative path and its bytes.
pub const RUNTIME_FILES: &[(&str, &[u8])] = &[
    (
        "scripts/flash_adjust_color.gd",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/flash_adjust_color.gd"
        ),
    ),
    (
        "scripts/flash_adjust_color.gd.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/flash_adjust_color.gd.uid"
        ),
    ),
    (
        "scripts/map_scene_2d.gd",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/map_scene_2d.gd"
        ),
    ),
    (
        "scripts/map_scene_2d.gd.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/map_scene_2d.gd.uid"
        ),
    ),
    (
        "scripts/symbol_character_2d.gd",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/symbol_character_2d.gd"
        ),
    ),
    (
        "scripts/symbol_character_2d.gd.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/scripts/symbol_character_2d.gd.uid"
        ),
    ),
    (
        "shaders/flash_adjust_color.gdshader",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/flash_adjust_color.gdshader"
        ),
    ),
    (
        "shaders/flash_adjust_color.gdshader.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/flash_adjust_color.gdshader.uid"
        ),
    ),
    (
        "shaders/flash_color_filter.gdshader",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/flash_color_filter.gdshader"
        ),
    ),
    (
        "shaders/flash_color_filter.gdshader.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/flash_color_filter.gdshader.uid"
        ),
    ),
    (
        "shaders/map_color_transform.gdshader",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/map_color_transform.gdshader"
        ),
    ),
    (
        "shaders/map_color_transform.gdshader.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/map_color_transform.gdshader.uid"
        ),
    ),
    (
        "shaders/symbol_character_effects.gdshader",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/symbol_character_effects.gdshader"
        ),
    ),
    (
        "shaders/symbol_character_effects.gdshader.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/symbol_character_effects.gdshader.uid"
        ),
    ),
    (
        "shaders/symbol_color_transform.gdshader",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/symbol_color_transform.gdshader"
        ),
    ),
    (
        "shaders/symbol_color_transform.gdshader.uid",
        include_bytes!(
            "../../../../packages/framewright/src/framewright/runtime/shaders/symbol_color_transform.gdshader.uid"
        ),
    ),
];
