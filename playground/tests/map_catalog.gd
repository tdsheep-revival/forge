class_name MapCatalog
extends RefCounted
## Catalog-driven map selection for the benchmarks and capture tools.
##
## No map is named here. A tool asks for the maps an operator named through the
## environment and otherwise falls back to every converted map.

const CATALOG_PATH := "res://framewright/maps/catalog.json"


static func ids() -> PackedStringArray:
	"""Every successfully converted map, in catalog order."""
	var parsed: Variant = JSON.parse_string(FileAccess.get_file_as_string(CATALOG_PATH))
	var result := PackedStringArray()
	if parsed is Dictionary and parsed.get("entries") is Array:
		for entry in parsed.entries:
			if entry is Dictionary and entry.get("id") != null:
				result.append(str(entry.id))
	return result


static func selected(variable: String) -> PackedStringArray:
	"""The maps named through ``variable``, or the whole catalog when unset."""
	var requested := OS.get_environment(variable).strip_edges()
	if requested.is_empty():
		return ids()
	return requested.split(",", false)


static func scene_path(map_id: String) -> String:
	return "res://framewright/maps/%s/map.scn" % map_id
