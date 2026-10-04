extends SceneTree
## Save a generated scene as a compressed binary resource.
##
## Usage:
##   godot --headless --path PROJECT --script res://tools/save_compressed_scene.gd -- JOB.json
## Job:
##   {"scene": "res://framewright/maps/<id>/map.tscn",
##    "output": "res://framewright/maps/<id>/map.scn"}
##
## The binary scene references its dependencies by path, so the result stays
## reproducible across clean builds and needs no resource-ID pinning.

func _init() -> void:
	var arguments := OS.get_cmdline_user_args()
	if arguments.is_empty():
		push_error("save_compressed_scene.gd requires a job JSON path")
		quit(1)
		return
	var job: Variant = JSON.parse_string(FileAccess.get_file_as_string(arguments[0]))
	if typeof(job) != TYPE_DICTIONARY or not job.has("scene") or not job.has("output"):
		push_error("save_compressed_scene.gd needs a JSON object with 'scene' and 'output'")
		quit(1)
		return
	var scene: Resource = load(str(job["scene"]))
	if scene == null:
		push_error("Could not load %s" % job["scene"])
		quit(1)
		return
	var error := ResourceSaver.save(scene, str(job["output"]), ResourceSaver.FLAG_COMPRESS)
	if error != OK:
		push_error("ResourceSaver.save failed for %s with error %d" % [job["output"], error])
		quit(1)
		return
	print("saved=", job["output"])
	quit()
