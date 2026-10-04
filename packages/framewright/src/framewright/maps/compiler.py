"""Compile named map display lists without executing their ActionScript.

Paths are depth paths (root/2/55); /fN segments disambiguate timeline variants.
All transforms and bounds remain in Flash pixels. Scene nodes are editable.
"""
import hashlib
import json
import math
import re
import shutil
import subprocess
import tempfile
from dataclasses import asdict
from fractions import Fraction
from pathlib import Path

from framewright.animation.flatten import TimelineFlattener
from framewright.core.errors import ConversionError
from framewright.core.geometry import IDENTITY, Matrix, Rect, fmt
from framewright.core.models import ShapeDefinition, SpriteDefinition, TextDefinition
from framewright.rendering.effects import (
    color_transform_json,
    compose_color_transforms,
    filter_padding,
    filters_svg,
)
from framewright.rendering.svg import shape_svg_body
from framewright.rendering.symbols import StaticSymbolCompiler

from ..exporters.namespace import ROOT_NAMESPACE, namespace_path
from ..swf.selection import select_export
from .text import text_svg_body

LAYERS = {"bg": -20, "mg": -10, "world": 0, "fg": 20}

#: Delivered runtime scene script, shared by every generated map scene.
DEFAULT_RUNTIME_SCRIPT = namespace_path(ROOT_NAMESPACE, "scripts", "map_scene_2d.gd")


def compile_map(document, export=None, config=None):
    config = config or {}
    name, root_id = select_export(document, export)
    if not export and len(document.exports) > 1:
        raise ConversionError("Multiple exports: choose one with --symbol.")
    scale = config.get("raster_scale", 2.0)
    if not isinstance(scale, (float, int)) or not math.isfinite(scale) or not 0 < scale <= 8:
        raise ConversionError("raster_scale must be a finite number in (0, 8].")
    overrides = config.get("placements", {})
    if not isinstance(overrides, dict) or any(not isinstance(v, dict) for v in overrides.values()):
        raise ConversionError("placements must map depth paths to configuration objects.")
    used_overrides = set()
    nodes, assets, shape_keys, text_keys, warnings, definitions = [], {}, {}, {}, [], {}
    static_symbols = StaticSymbolCompiler(document)
    flattener = TimelineFlattener(document, static_symbols)
    extent = None

    def shape_asset(shape):
        if shape.character_id in shape_keys:
            return shape_keys[shape.character_id]
        b = shape.bounds
        body = shape_svg_body(shape, IDENTITY, "shape")
        if not body:
            shape_keys[shape.character_id] = None
            return None
        # Include viewBox in the hash: identical paths with different bounds differ.
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="{fmt(max(b.width, .1)*scale)}" '
               f'height="{fmt(max(b.height, .1)*scale)}" '
               f'viewBox="{fmt(b.min_x)} {fmt(b.min_y)} {fmt(max(b.width,.1))} {fmt(max(b.height,.1))}">{body}</svg>\n')
        key = hashlib.sha256(svg.encode()).hexdigest()[:20]
        assets[key] = {"svg": svg, "bounds": b.json(), "raster_scale": scale, "format": "svg"}
        shape_keys[shape.character_id] = key
        return key

    def text_asset(definition, filters=()):
        cache_key = (definition.character_id, tuple(filters))
        if cache_key in text_keys:
            return text_keys[cache_key]
        body, text_metadata = text_svg_body(document, definition)
        b = definition.bounds
        if filters:
            pad_x, pad_y = filter_padding(filters)
            expanded = b.expanded(pad_x, pad_y)
            translated = f'<g transform="translate({fmt(pad_x-b.min_x)} {fmt(pad_y-b.min_y)})">{body}</g>'
            body = filters_svg(translated, filters, f"text_{definition.character_id}")
            b = expanded
            asset_scale = 2.0
            asset_format = "png"
        else:
            asset_scale = scale
            asset_format = "svg"
        svg = (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{fmt(max(b.width,.1)*asset_scale)}" '
            f'height="{fmt(max(b.height,.1)*asset_scale)}" '
            f'viewBox="{fmt(b.min_x if not filters else 0)} {fmt(b.min_y if not filters else 0)} {fmt(max(b.width,.1))} {fmt(max(b.height,.1))}">{body}</svg>\n'
        )
        key = hashlib.sha256(svg.encode()).hexdigest()[:20]
        assets[key] = {"svg": svg, "bounds": b.json(), "raster_scale": asset_scale, "format": asset_format,
                       "effect_kind": "filter" if filters else None, "text": text_metadata}
        text_keys[cache_key] = key
        return key

    def add_node(parent, label, matrix=IDENTITY, **metadata):
        if len(nodes) >= 20000:
            raise ConversionError("Map exceeds 20,000 scene nodes; split the export.")
        node_id = f"n{len(nodes)}"
        nodes.append({"id": node_id, "parent": parent, "label": label, "matrix": matrix.json(), **metadata})
        return node_id

    for layer, z in LAYERS.items():
        nodes.append({
            "id": layer,
            "parent": None,
            "label": layer,
            "matrix": IDENTITY.json(),
            "z": z,
            "y_sort": layer == "world",
        })

    flat_asset_keys = {}

    def register_flat_assets():
        for symbol, (body, bounds) in flattener.asset_specs.items():
            if symbol in flat_asset_keys:
                continue
            prefix, _, character_text = symbol.partition(":")
            if prefix == "character" and character_text.isdigit():
                definition = document.definition(int(character_text))
                if isinstance(definition, ShapeDefinition):
                    flat_asset_keys[symbol] = shape_asset(definition)
                    continue
            bake = prefix in ("filter", "mask", "group", "blend")
            asset_scale = 2.0 if bake else scale
            width, height = max(bounds.width, .1), max(bounds.height, .1)
            svg = (
                f'<svg xmlns="http://www.w3.org/2000/svg" width="{fmt(width*asset_scale)}" '
                f'height="{fmt(height*asset_scale)}" viewBox="0 0 {fmt(width)} {fmt(height)}">{body}</svg>\n'
            )
            key = hashlib.sha256(svg.encode()).hexdigest()[:20]
            assets[key] = {
                "svg": svg,
                "bounds": bounds.json(),
                "raster_scale": asset_scale,
                "format": "png" if bake else "svg",
                "effect_kind": prefix if bake else None,
            }
            flat_asset_keys[symbol] = key
        return flat_asset_keys

    def period_in_source_frames(character_id):
        source_fps = document.frame_rate or 24.0
        periods = []
        seen = set()

        def collect(current):
            if current in seen:
                return
            seen.add(current)
            definition = document.definition(current)
            if not isinstance(definition, SpriteDefinition):
                return
            fps = definition.frame_rate or source_fps
            if len(definition.frames) > 1:
                ticks = Fraction(len(definition.frames) * source_fps / fps).limit_denominator(10000)
                periods.append(max(1, ticks.numerator))
            for frame in definition.frames:
                for placement in frame.values():
                    collect(placement.character_id)

        collect(character_id)
        result = math.lcm(*periods) if periods else 1
        if result > 4096:
            raise ConversionError(f"Effect group {character_id} has a {result}-frame combined cycle; refusing excessive baked output.")
        return result

    def has_direct_mask_or_blend(definition):
        return any(
            placement.clip_depth or placement.blend_mode not in (0, 1)
            for frame in definition.frames
            for placement in frame.values()
        )

    def visit(character_id, parent, local, world, color, source_path, entity, stack=(), instance_path="root", filters=(), blend_mode=0):
        nonlocal extent
        if character_id in stack:
            raise ConversionError(f"Recursive map definition at {source_path}.")
        definition = document.definition(character_id)
        if filters and all(f.kind == "color_matrix" and len(f.color_matrix) == 20
                           and f.color_matrix[19] <= 0 for f in filters):
            # Keep each filter as a separate compositing boundary: clamping
            # between matrices prevents safely multiplying a filter chain.
            # Positive alpha offsets can draw outside source coverage and keep
            # the raster path's expanded filter rectangle for now.
            holder = add_node(parent, source_path, local, source_path=source_path,
                              color_filter=list(filters[-1].color_matrix),
                              filter_color=color_transform_json(color), filter_entity=entity)
            for visual_filter in reversed(filters[:-1]):
                holder = add_node(holder, source_path + "/color_filter",
                                  color_filter=list(visual_filter.color_matrix))
            visit(character_id, holder, IDENTITY, world, None, source_path, entity,
                  stack, instance_path, filters=(), blend_mode=blend_mode)
            return
        if isinstance(definition, TextDefinition):
            key = text_asset(definition, filters)
            b = Rect(*assets[key]["bounds"]).transformed(world)
            extent = b if extent is None else extent.union(b)
            add_node(parent, source_path, local, asset=key, color=color_transform_json(color), entity=entity, source_path=source_path)
            definitions[str(character_id)] = {"kind": "text", "asset": key, **assets[key].get("text", {})}
            return
        if isinstance(definition, ShapeDefinition):
            if filters:
                symbol = flattener._static_asset(character_id, filters)
                register_flat_assets()
                key = flat_asset_keys[symbol]
                b = flattener.asset_specs[symbol][1]
            else:
                key = shape_asset(definition)
                b = definition.bounds
            if key is None:
                return
            b = b.transformed(world)
            extent = b if extent is None else extent.union(b)
            add_node(parent, source_path, local, asset=key, color=color_transform_json(color), entity=entity, source_path=source_path)
            definitions[str(character_id)] = {"kind": "shape", "asset": key}
            return

        if filters or has_direct_mask_or_blend(definition):
            definitions[str(character_id)] = {
                "kind": "sprite",
                "labels": definition.labels,
                "frames": [[dict(depth=d, **asdict(p)) for d, p in sorted(f.items())] for f in definition.frames],
                "representation": "baked_effect_states",
            }
            source_fps = document.frame_rate or 24.0
            sample_count = period_in_source_frames(character_id)
            sampled = []
            state_ids = {}
            sequence = []
            for tick in range(sample_count):
                entries = flattener.flatten_loop_time(definition, tick / source_fps)
                if filters and entries:
                    symbol = flattener._bake_visual_group(entries, filters)
                    entries = [type(entries[0])(source_path, symbol, IDENTITY)]
                visual_state = json.dumps(
                    [[entry.symbol, entry.matrix.json(), entry.color_transform] for entry in entries],
                    separators=(",", ":"),
                )
                state_index = state_ids.get(visual_state)
                if state_index is None:
                    state_index = len(sampled)
                    state_ids[visual_state] = state_index
                    sampled.append(entries)
                sequence.append(state_index)
            register_flat_assets()
            holder = add_node(parent, source_path, local, source_path=source_path)
            if sample_count > 1:
                nodes[-1]["timeline"] = {"sequence": sequence, "fps": source_fps, "instance_key": instance_path}
            definitions[str(character_id)]["sample_fps"] = source_fps
            definitions[str(character_id)]["sample_sequence"] = sequence
            for state_index, entries in enumerate(sampled):
                frame_node = add_node(holder, f"state_{state_index}", frame_variant=state_index, visible=state_index == 0)
                for entry_index, entry in enumerate(entries):
                    key = flat_asset_keys[entry.symbol]
                    asset = assets[key]
                    entry_world = world.multiply(entry.matrix)
                    b = Rect(*asset["bounds"]).transformed(entry_world)
                    extent = b if extent is None else extent.union(b)
                    child_color = color_transform_json(compose_color_transforms(color, entry.color_transform))
                    add_node(
                        frame_node,
                        entry.path or f"entry_{entry_index}",
                        entry.matrix,
                        asset=key,
                        color=child_color,
                        entity=entity,
                        source_path=entry.path,
                    )
            if not sampled:
                return
            return

        holder = add_node(parent, source_path, local, source_path=source_path)
        frames = definition.frames
        if not frames:
            return
        definitions[str(character_id)] = {
            "kind": "sprite", "labels": definition.labels,
            "frames": [[dict(depth=d, **asdict(p)) for d, p in sorted(f.items())] for f in frames],
        }
        unique, sequence = [], []
        for frame in frames:
            # Instance identity matters even when visual fields match.
            if frame not in unique:
                unique.append(frame)
            sequence.append(unique.index(frame))
        if len(frames) > 1:
            nodes[-1]["timeline"] = {"sequence": sequence, "fps": definition.frame_rate or document.frame_rate, "instance_key": instance_path}
        for index, frame in enumerate(unique):
            fp = holder
            path = source_path
            if len(frames) > 1:
                fp = add_node(holder, f"frame_{index}", frame_variant=index, visible=index == 0)
                path += f"/f{index}"
            for depth, placement in sorted(frame.items()):
                child_definition = document.definition(placement.character_id)
                if isinstance(child_definition, SpriteDefinition) and not any(child_definition.frames):
                    # A filter on an empty MovieClip has no visible output.
                    continue
                if placement.clip_depth:
                    raise ConversionError(f"Unconsumed mask depth range at {path}/{depth}.")
                child_path = f"{path}/{depth}"
                override = overrides.get(child_path, {})
                if child_path in overrides:
                    used_overrides.add(child_path)
                if override.get("exclude", False):
                    continue
                child_world = world.multiply(placement.matrix)
                child_local = placement.matrix
                child_parent, child_entity = fp, entity
                layer = override.get("layer")
                if source_path == "root":
                    layer = layer or (placement.name if placement.name in ("bg", "mg", "fg") else "world" if re.fullmatch(r"u\d+", placement.name or "") else "bg")
                    if placement.name is None and not override:
                        warnings.append(f"Unnamed root artwork {child_path} retained in background source order; configure layer if needed.")
                if layer:
                    if layer not in LAYERS:
                        raise ConversionError(f"Unknown layer {layer!r} at {child_path}.")
                    if len(stack) and (len(frames) > 1 or any(len(document.sprites[s].frames) > 1 for s in stack if s in document.sprites)):
                        raise ConversionError(f"Cannot lift an animated ancestor's child at {child_path}.")
                    child_parent = layer
                    child_local = child_world
                    if layer == "world":
                        anchor = override.get("anchor", [child_world.tx, child_world.ty])
                        if len(anchor) != 2 or not all(isinstance(v, (int, float)) and math.isfinite(v) for v in anchor):
                            raise ConversionError(f"Invalid anchor at {child_path}.")
                        child_entity = override.get("entity", placement.name or child_path)
                        child_parent = add_node("world", child_entity, Matrix(tx=anchor[0], ty=anchor[1]), entity_anchor=child_entity, source_path=child_path)
                        child_local = Matrix(child_world.a, child_world.b, child_world.c, child_world.d, child_world.tx-anchor[0], child_world.ty-anchor[1])
                visit(placement.character_id, child_parent, child_local, child_world,
                      compose_color_transforms(color, placement.color_transform), child_path, child_entity, stack+(character_id,),
                      f"{instance_path}/{depth}:{placement.instance_id}", filters=placement.filters, blend_mode=placement.blend_mode)
    visit(root_id, "bg", IDENTITY, IDENTITY, None, "root", "")
    missing = set(overrides)-used_overrides
    if missing:
        raise ConversionError(f"Configuration paths not found: {sorted(missing)}")
    map_clip_rect = document.map_clip_rect_for(name)
    if map_clip_rect is None:
        # Keep the compiler useful for synthetic fixtures and standalone SWFs;
        # manifest conversion separately requires the source MapMc class.
        map_clip_rect = extent or Rect(0, 0, 1, 1)
    return {
        "version": 2,
        "source": {
            "file": document.source_path.name,
            "sha256": hashlib.sha256(document.source_path.read_bytes()).hexdigest(),
            "export": name,
            "character_id": root_id,
            "fps": document.frame_rate,
            "stage": document.stage.json(),
        },
        "bounds": (extent or Rect(0, 0, 1, 1)).json(),
        "clip_rect": map_clip_rect.json(),
        "clip_rect_source": f"{name}.frame1 -> MapMc.endX/endY" if document.map_clip_rect_for(name) is not None else "artwork_bounds_fallback",
        "nodes": nodes,
        "assets": assets,
        "definitions": definitions,
        "diagnostics": {
            "warnings": warnings,
            "actionscript_executed": False,
            "default_frame": 0,
            "unique_svg_count": sum(asset.get("format", "svg") == "svg" for asset in assets.values()),
            "unique_asset_count": len(assets),
            "unique_png_count": sum(asset.get("format") == "png" for asset in assets.values()),
            "baked_effect_groups": sum(asset.get("format") == "png" for asset in assets.values()),
            "deduplicated_state_count": sum(
                max(0, len(definition.get("sample_sequence", [])) - len(set(definition.get("sample_sequence", []))))
                for definition in definitions.values()
            ),
            "embedded_font_count": len(getattr(document, "fonts", {})),
            "embedded_text_count": sum(definition.get("kind") == "text" for definition in definitions.values()),
        },
    }


def scene_text(manifest, resource_dir, runtime_script=DEFAULT_RUNTIME_SCRIPT):
    """Emit a PackedScene; all actual drawing nodes are visible to the editor."""
    quote = json.dumps
    lines = [f"[gd_scene load_steps={len(manifest['assets']) + 2} format=3]", '',
             f'[ext_resource type="Script" path="{runtime_script}" id="runtime"]']
    for key in manifest['assets']:
        extension = manifest['assets'][key].get('format', 'svg')
        lines.append(f'[ext_resource type="Texture2D" path="{resource_dir}/symbols/{key}.{extension}" id="a_{key}"]')
    clip = manifest.get('clip_rect', manifest['bounds'])
    lines += ['', '[node name="Map" type="Node2D"]', 'script = ExtResource("runtime")',
              'artwork_bounds = Rect2({})'.format(', '.join(map(fmt, manifest['bounds']))),
              'clip_rect = Rect2({})'.format(', '.join(map(fmt, clip)))]
    if 'presentation' in manifest:
        lines.append('gui_safe_rect = Rect2({})'.format(', '.join(map(fmt, manifest['presentation']['gui_safe_rect']))))
    lines += ['', '[node name="ColorComposite" type="Node2D" parent="."]']
    paths = {}
    for n in manifest['nodes']:
        parent = paths[n['parent']] if n['parent'] else 'ColorComposite'
        node_name = n['id']
        paths[n['id']] = node_name if parent == '.' else parent+'/'+node_name
        node_type = 'CanvasGroup' if 'color_filter' in n or 'entity_anchor' in n or n['id'] in ('bg', 'mg', 'fg') else 'Node2D'
        lines += ['', f'[node name="{node_name}" type="{node_type}" parent="{parent}"]',
                  'transform = Transform2D({})'.format(', '.join(map(fmt, n['matrix']))),
                  f'metadata/label = {quote(n["label"])}']
        if 'z' in n: lines.append(f'z_index = {n["z"]}')
        if n.get('y_sort'): lines.append('y_sort_enabled = true')
        if n.get('visible') is False: lines.append('visible = false')
        if 'color_filter' in n:
            lines += ['clear_margin = 0.0', 'fit_margin = 0.0']
        for key in ('entity_anchor', 'source_path', 'frame_variant', 'timeline', 'color_filter', 'filter_color', 'filter_entity'):
            if key in n: lines.append(f'metadata/{key} = {json.dumps(n[key])}')
        if 'asset' in n:
            asset = manifest['assets'][n['asset']]
            b, s = asset['bounds'], asset['raster_scale']
            lines += ['', f'[node name="Art" type="Sprite2D" parent="{paths[n["id"]]}"]',
                      f'texture = ExtResource("a_{n["asset"]}")', 'centered = false',
                      f'position = Vector2({fmt(b[0])}, {fmt(b[1])})', f'scale = Vector2({fmt(1/s)}, {fmt(1/s)})',
                      f'metadata/entity = {quote(n.get("entity", ""))}',
                      f'metadata/authored_color = {json.dumps(n.get("color") or [1,1,1,1,0,0,0,0])}']
            if n.get('ambient'):
                lines.append(f'metadata/ambient = {quote(n["ambient"])}')
    return '\n'.join(lines)+'\n'


def write_map(manifest, output, resource_dir, runtime_script=DEFAULT_RUNTIME_SCRIPT):
    output = output.resolve()
    namespace_path(resource_dir)
    # Remove only obsolete files owned by the previous generated manifest.
    previous = json.loads((output/'map.json').read_text()) if (output/'map.json').exists() else {}
    (output/'symbols').mkdir(parents=True, exist_ok=True)
    metadata = {**manifest, 'assets': {}}
    png_jobs = []
    for key, asset in manifest['assets'].items():
        extension = asset.get('format', 'svg')
        asset_path = output/'symbols'/f'{key}.{extension}'
        record = {k: v for k, v in asset.items() if k != 'svg' and v is not None}
        record['path'] = namespace_path(resource_dir, 'symbols', f'{key}.{extension}')
        metadata['assets'][key] = record
        if extension == 'svg':
            asset_path.write_text(asset['svg'])
        elif extension == 'png':
            # A content-addressed raster already represents the same SVG.
            # Avoid re-rendering unrelated effects with a different backend.
            if not asset_path.is_file() or key not in previous.get('assets', {}):
                png_jobs.append({'key': key, 'svg': asset['svg'], 'output': str(asset_path)})
        else:
            raise ConversionError(f'Unknown generated map asset format {extension!r}.')

    rasterizer = None
    if png_jobs:
        resvg = shutil.which('resvg')
        if not resvg:
            raise ConversionError(
                'Baked map groups require resvg on PATH; install resvg to convert maps with '
                'masks, filters, or blend modes.'
            )
        rasterizer = 'resvg'
        with tempfile.TemporaryDirectory(prefix='framewright-resvg-') as temporary:
            temporary_dir = Path(temporary)
            for index, job in enumerate(png_jobs):
                source = temporary_dir/f'{index}.svg'
                source.write_text(job['svg'])
                result = subprocess.run(
                    [resvg, str(source), job['output']], capture_output=True, text=True, check=False
                )
                if result.returncode:
                    raise ConversionError(f"resvg failed for {job['key']}: {(result.stderr or result.stdout).strip()}")
    for old_key, old_asset in previous.get('assets', {}).items():
        if not re.fullmatch(r'[a-zA-Z0-9_-]+', old_key):
            continue
        old_extension = old_asset.get('format', 'svg') if isinstance(old_asset, dict) else 'svg'
        current_extension = manifest['assets'].get(old_key, {}).get('format', 'svg')
        if old_key not in manifest['assets'] or current_extension != old_extension:
            old_path = output/'symbols'/f'{old_key}.{old_extension}'
            old_path.unlink(missing_ok=True)
            old_path.with_name(old_path.name + '.import').unlink(missing_ok=True)

    metadata['diagnostics'] = {
        **manifest['diagnostics'],
        'rasterizer': rasterizer,
        'svg_count': sum(a.get('format', 'svg') == 'svg' for a in manifest['assets'].values()),
        'png_count': sum(a.get('format') == 'png' for a in manifest['assets'].values()),
        'svg_bytes': sum(len(a['svg'].encode()) for a in manifest['assets'].values() if a.get('format', 'svg') == 'svg'),
        'png_bytes': sum((output/'symbols'/f"{key}.png").stat().st_size for key, a in manifest['assets'].items() if a.get('format') == 'png'),
        'scene_sprite_count': sum('asset' in n for n in manifest['nodes']),
        'estimated_texture_bytes_rgba8': sum(math.ceil(a['bounds'][2]*a['raster_scale'])*math.ceil(a['bounds'][3]*a['raster_scale'])*4 for a in manifest['assets'].values()),
    }
    (output/'map.json').write_text(json.dumps(metadata, indent=2)+'\n')
    (output/'map.tscn').write_text(scene_text(manifest, resource_dir, runtime_script))
    return metadata
