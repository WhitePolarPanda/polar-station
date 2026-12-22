extends Node
## Each Explorer owns its binding. PolarFileEvents shares native directory watches.
signal changed
var backend
var watcher
var deadline

func initialize(requested:String)->void:
	backend=ClassDB.instantiate("PolarBrowsingConfiguration")
	var path:="res://polar-browsing.itree.json"
	if not FileAccess.file_exists(path):path="res://../../itrees/polar-browsing.itree.json"
	var result=JSON.parse_string(backend.initialize(FileAccess.get_file_as_string(path)))
	if not bool(result.get("ok",false)):push_error(str(result));return
	deadline=preload("res://addons/polar_graphics/deadline.gd").new(_reload,.12)
	watcher=ClassDB.instantiate("PolarFileEvents");add_child(watcher)
	watcher.files_changed.connect(func():deadline.start())
	watcher.watch_failed.connect(_watch_failed)
	if not requested.is_empty():backend.restore_file(requested,_read(requested))
	_watch()

func current()->Dictionary:return JSON.parse_string(backend.current())
func content()->String:return str(backend.content())
func select_file(path:String)->bool:
	var ok:bool=backend.select_file(path,_read(path))
	if ok:_watch()
	changed.emit();return ok
func select_memory(text:String)->bool:
	var ok:bool=backend.select_memory(text)
	if ok:
		deadline.stop()
		_watch()
	return ok

func restore_binding(path:String)->void:
	deadline.stop()
	backend.use_default()
	if not path.is_empty():backend.restore_file(path,_read(path))
	_watch();changed.emit()

func use_default()->void:
	deadline.stop();backend.use_default();_watch();changed.emit()
func _reload()->void:
	var requested:String=str(current().requested_path)
	if requested.is_empty():return
	backend.reload(_read(requested));changed.emit()
func _read(path:String)->String:
	# Missing/partial files are handled by the same Rust last-valid contract.
	var file:=FileAccess.open(path,FileAccess.READ)
	return file.get_as_text() if file!=null else ""
func _watch()->void:
	var path:String=str(current().requested_path)
	var error:String=str(watcher.watch_files(PackedStringArray() if path.is_empty() else PackedStringArray([path])))
	if not error.is_empty():backend.watch_failed(error)
func _watch_failed(message:String)->void:backend.watch_failed(message);changed.emit()
func _exit_tree()->void:
	if deadline!=null:deadline.stop()
