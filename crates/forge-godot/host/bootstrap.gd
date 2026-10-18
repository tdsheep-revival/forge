extends SceneTree
## Builds every map scene of one batch inside the throwaway project the host
## staged for it.
##
## The host runs this script with two user arguments, the batch and the report:
##
##     godot --headless --path <project> --script res://bootstrap.gd -- <batch> <report>
##
## Nothing is decided here. Every export project holds the scenes of one build,
## so the script looks the builder class up, hands it the two paths and quits with
## the code it returned. A builder that is not registered is reported together
## with the recipe that builds it, because a stale or missing library would
## otherwise look like a batch that produced nothing.

## The extension class that builds, saves, reloads and inspects the scenes.
const BUILDER := "ForgeGodotSceneBuilder"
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
	if not ClassDB.class_exists(BUILDER):
		push_error(
			"forge-godot: the %s class is not registered; build the extension with `%s`"
			% [BUILDER, RECIPE]
		)
		quit(2)
		return
	var builder: Object = ClassDB.instantiate(BUILDER)
	if builder == null:
		push_error(
			"forge-godot: %s could not be instantiated; build the extension with `%s`"
			% [BUILDER, RECIPE]
		)
		quit(2)
		return
	quit(builder.build(arguments[0], arguments[1]))
