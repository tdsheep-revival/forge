extends SceneTree
## Builds one map scene inside the throwaway project the host staged for it.
##
## The host runs this script with two user arguments, the job and the report:
##
##     godot --headless --path <project> --script res://bootstrap.gd -- <job> <report>
##
## Nothing is decided here. Every export project holds exactly one scene, so the
## script looks the builder class up, hands it the two paths and quits with the
## code it returned. A builder that is not registered is reported together with
## the recipe that builds it, because a stale or missing library would otherwise
## look like a job that produced nothing.

## The extension class that builds, saves, reloads and inspects the scene.
const BUILDER := "ForgeGodotSceneBuilder"
## The recipe that rebuilds the extension library.
const RECIPE := "just build-godot"

func _init() -> void:
	var arguments := OS.get_cmdline_user_args()
	if arguments.size() < 2:
		push_error(
			"forge-godot: expected the job and the report path, got %d argument(s)"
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
