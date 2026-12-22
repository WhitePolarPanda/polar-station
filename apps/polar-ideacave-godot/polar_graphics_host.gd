extends Node
## Lives on the embedded engine thread. Resource references keep native view_create's
## ordinary ResourceLoader cache hot without instantiating a workspace or opening a source.
@export var workspace_scene: PackedScene
var registry = preload("res://view_packages/registry.gd").new()
var selected_script: Script

var prepared_surfaces: Array[Resource] = []

func _ready() -> void:
	registry.selection_changed.connect(_prepare_browser)
	_prepare_browser()

func _prepare_browser() -> void:
	var id: String = registry.current_selection().browser
	# Installed packages keep their normal catalog validation and mount-on-use path.
	var descriptor: Dictionary = registry.browsers.get(id, {})
	var entry: String = descriptor.get("entry", "")
	if id != "depth_forest": prepared_surfaces.clear()
	selected_script = null if entry.is_empty() else load(entry) as Script
	if entry == "res://station_perspective_browser.gd" and OS.get_name() == "macOS":
		selected_script.prepare_font_resources()

# Vulkan takes the MSAA level into account when compiling a pipeline. Use the
# same card and sample count as SpatialView; this work owns no Session model.
func prepare_search_pipelines() -> void:
	if registry.current_selection().browser != "depth_forest" or not prepared_surfaces.is_empty(): return
	var viewport := SubViewport.new()
	viewport.size = Vector2i(96,96)
	viewport.own_world_3d = true
	viewport.msaa_3d = Viewport.MSAA_4X
	add_child(viewport)
	var camera := Camera3D.new()
	camera.position.z = 5
	viewport.add_child(camera)
	viewport.add_child(DirectionalLight3D.new())
	# Compile the opaque, emissive and stencil-write variants together. Godot
	# only weakly caches these resources; keep the surfaces, release the Nodes.
	var plaque = load("res://addons/polar_graphics/depth/spatial_plaque_mesh.gd")
	var sizes := [plaque.PERSPECTIVE_SIZE, plaque.SOURCE_SIZE, plaque.dimensions_for_title("Aa"), plaque.DEFAULT_SIZE]
	for i in sizes.size():
		var reading_surface := i >= 2
		var selected := i % 2 == 1
		var card = plaque.new()
		card.dimensions = sizes[i]
		card.continuous_context_materials = not reading_surface
		card.title = "Aa"
		card.scale = Vector3.ONE * .25
		card.position = Vector3(.7 if selected else -.7, .7 if reading_surface else -.7, 0)
		viewport.add_child(card)
		card.set_reading_surface(reading_surface)
		card.set_selected(selected, selected)
		prepared_surfaces.append_array([card.shell.mesh, card.face_material, card.bevel_material])
	viewport.render_target_update_mode = SubViewport.UPDATE_ONCE
	RenderingServer.force_draw(false)
	viewport.free()
