extends SceneTree
## Measures the textures a build staged into this project.
##
## The host runs this script with two user arguments, the batch and the report:
##
##     godot --headless --path <project> --script res://measure.gd -- <batch> <report>
##
## Nothing is decided here either. The batch names every map's jobs and where
## their pixel and coverage dumps go; the class the batch is handed to reads the
## imported textures back and writes one report per job. A batch of one job is the
## same form, so a caller that measures a single plan takes this path too. A class
## that is not registered is reported together with the recipe that builds it,
## because a stale or missing library would otherwise look like a barrier that
## measured nothing.

## The extension class that measures imported textures.
const IMAGES := "ForgeGodotImages"
## The recipe that rebuilds the extension library.
const RECIPE := "just build-godot"

func _init() -> void:
	var arguments := OS.get_cmdline_user_args()
	if arguments.size() < 2:
		push_error(
			"forge-godot: expected the batch and the report path, got %d argument(s)"
			% arguments.size()
		)
		quit(2)
		return
	if not ClassDB.class_exists(IMAGES):
		push_error(
			"forge-godot: the %s class is not registered; build the extension with `%s`"
			% [IMAGES, RECIPE]
		)
		quit(2)
		return
	var images: Object = ClassDB.instantiate(IMAGES)
	if images == null:
		push_error(
			"forge-godot: %s could not be instantiated; build the extension with `%s`"
			% [IMAGES, RECIPE]
		)
		quit(2)
		return
	quit(images.measure(arguments[0], arguments[1]))
