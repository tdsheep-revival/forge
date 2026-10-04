"""Pure SVG serialization for packed atlas pages."""

import re
from collections import Counter

from .models import AtlasPage

ATLAS_RASTER_SCALE = 2


def share_svg_paths(svg: str) -> str:
    """Intern identical leaf paths without changing coordinates or paint order.

    Keep definitions/referenced IDs untouched. Each use inherits from the same
    enclosing groups as the original path, including their effects and opacity.
    Only intern paths when the definition plus references saves source bytes.
    """
    if "fw_shared_path_" in svg:
        return svg
    # Generated paths are self-closing; quoted attributes may contain '>'.
    pattern = re.compile(r'<path\b(?:[^>"\']|"[^"]*"|\'[^\']*\')*/>')
    definitions = []
    replacements = {}
    for path, count in Counter(pattern.findall(svg)).items():
        if count < 2 or re.search(r'\s(?:id|class|style)=', path):
            continue
        identifier = f"fw_shared_path_{len(definitions)}"
        reference = f'<use xlink:href="#{identifier}"/>'
        definition = path.replace("<path", f'<path id="{identifier}"', 1)
        if len(definition) + count * len(reference) >= count * len(path):
            continue
        definitions.append(definition)
        replacements[path] = reference
    if not definitions:
        return svg
    svg = pattern.sub(lambda match: replacements.get(match[0], match[0]), svg)
    if 'xmlns:xlink=' not in svg:
        svg = svg.replace('<svg ', '<svg xmlns:xlink="http://www.w3.org/1999/xlink" ', 1)
    end = svg.index('>') + 1
    return svg[:end] + '<defs>' + ''.join(definitions) + '</defs>' + svg[end:]


def render_atlas_page(page: AtlasPage) -> str:
    body = "".join(
        f'<g transform="translate({asset.x} {asset.y})">{asset.body}</g>'
        for asset in page.assets
    )
    return share_svg_paths(
        f'<svg xmlns="http://www.w3.org/2000/svg" '
        f'width="{page.width * ATLAS_RASTER_SCALE}" '
        f'height="{page.height * ATLAS_RASTER_SCALE}" '
        f'viewBox="0 0 {page.width} {page.height}">{body}</svg>\n'
    )
