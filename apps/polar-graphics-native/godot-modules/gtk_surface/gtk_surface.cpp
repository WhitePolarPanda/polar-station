#include "core/extension/godot_instance.h"
#include "core/extension/libgodot.h"
#include "core/input/input.h"
#include "core/os/os.h"
#include "main/main.h"
#include "core/input/input_event.h"
#include "drivers/gles3/rasterizer_gles3.h"
#include "scene/main/scene_tree.h"
#include "scene/main/node.h"
#include "scene/main/window.h"
#include "scene/main/viewport.h"
#include "scene/resources/packed_scene.h"
#ifdef MACOS_ENABLED
#include "scene/resources/font.h"
#include "scene/theme/theme_db.h"
#endif
#include "core/io/resource_loader.h"
#include "core/io/json.h"
#include "core/object/message_queue.h"
#include "core/object/class_db.h"
#include "core/object/callable_mp.h"
#include "servers/rendering/rendering_server.h"
#include "servers/display/display_server_headless.h"

// The host owns context/FBO creation. No GDK dependency enters Godot.
class GtkSurfaceDisplay : public DisplayServerHeadless {
    Size2i size;
    Callable rect_changed;
public:
    explicit GtkSurfaceDisplay(Size2i p_size) : size(p_size) {}
    String get_name() const override { return "gtk_surface"; }
    float screen_get_scale(int = DisplayServerEnums::SCREEN_OF_MAIN_WINDOW) const override { return surface_scale_value; }
    static float surface_scale_value;
    int get_screen_count() const override { return 1; }
    Size2i screen_get_size(int = DisplayServerEnums::SCREEN_OF_MAIN_WINDOW) const override { return size; }
    Rect2i screen_get_usable_rect(int = DisplayServerEnums::SCREEN_OF_MAIN_WINDOW) const override { return Rect2i(Point2i(), size); }
    Vector<DisplayServerEnums::WindowID> get_window_list() const override { return {DisplayServerEnums::MAIN_WINDOW_ID}; }
    int window_get_current_screen(DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) const override { return 0; }
    Size2i window_get_size(DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) const override { return size; }
    Size2i window_get_size_with_decorations(DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) const override { return size; }
    void window_set_size(Size2i p_size, DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) override {
        if (size == p_size) return;
        size = p_size;
        if (rect_changed.is_valid()) rect_changed.call(Rect2i(Point2i(), size));
    }
    void window_set_rect_changed_callback(const Callable &p_callback, DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) override { rect_changed = p_callback; }
    DisplayServerEnums::WindowMode window_get_mode(DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) const override { return DisplayServerEnums::WINDOW_MODE_WINDOWED; }
    bool window_can_draw(DisplayServerEnums::WindowID = DisplayServerEnums::MAIN_WINDOW_ID) const override { return true; }
    bool can_any_window_draw() const override { return true; }
    void gl_window_make_current(DisplayServerEnums::WindowID) override {} // Already current on GTK thread.
    void swap_buffers() override {} // GTK composites after the render callback.
    DisplayServerEnums::VSyncMode window_get_vsync_mode(DisplayServerEnums::WindowID) const override { return DisplayServerEnums::VSYNC_DISABLED; }
    static Vector<String> drivers() { return {"opengl3"}; }
    static DisplayServer *create(const String &, DisplayServerEnums::WindowMode, DisplayServerEnums::VSyncMode, uint32_t, const Vector2i *, const Vector2i &resolution, int, DisplayServerEnums::Context, int64_t, Error &error) {
        error = OK;
        RasterizerGLES3::make_current(true);
        return memnew(GtkSurfaceDisplay(resolution));
    }
};

#include "native_rd.h"
#include "engine_thread.h"
#include <string>

// The legacy OpenGL API still uses its caller's current context.
static std::atomic<EngineThread *> engine_thread{nullptr};
static EngineThread *remote_owner() {
    auto *owner = engine_thread.load(std::memory_order_acquire);
    return owner && !owner->is_owner() ? owner : nullptr;
}

float GtkSurfaceDisplay::surface_scale_value = 1;
static bool native_mobile = false;
static GodotInstance *instance;
static Ref<RefCounted> event_bridge;
static float surface_scale = 1;
using HostEvent = void (*)(const char *, void *);
struct EmbeddedView { SubViewport *viewport = nullptr; bool visible = true; bool dirty = true; HostEvent callback = nullptr; void *context = nullptr; };
static HashMap<uint64_t, EmbeddedView> views;
static uint64_t next_view = 1;
static SubViewport *input_view = nullptr;
static GLuint present_fbo = 0;
static void deliver_input(const Ref<InputEvent> &event) {
    if (input_view) input_view->push_input(event, true);
    else Input::get_singleton()->parse_input_event(event);
}
static uint64_t readback_calls;
static PFNGLREADPIXELSPROC real_read_pixels;
static PFNGLGETTEXIMAGEPROC real_get_tex_image;
static void GLAD_API_PTR count_read_pixels(GLint x, GLint y, GLsizei w, GLsizei h, GLenum format, GLenum type, void *data) {
    ++readback_calls;
    real_read_pixels(x,y,w,h,format,type,data);
}
static void GLAD_API_PTR count_get_tex_image(GLenum target, GLint level, GLenum format, GLenum type, void *data) {
    ++readback_calls;
    real_get_tex_image(target,level,format,type,data);
}
static void init_level(void *, GDExtensionInitializationLevel) {}
static GDExtensionBool init_extension(GDExtensionInterfaceGetProcAddress, GDExtensionClassLibraryPtr, GDExtensionInitialization *init) {
    init->minimum_initialization_level = GDEXTENSION_INITIALIZATION_CORE;
    init->initialize = init_level;
    init->deinitialize = init_level;
    init->userdata = nullptr;
    return true;
}

extern "C" LIBGODOT_API int polar_godot_start(int argc, char **argv, int width, int height, unsigned int fbo) {
    if (instance || width < 1 || height < 1) return 0;
    for (int i=0;i<argc;i++) if (String(argv[i]) == "native_rd") native_mobile=true;
    if (native_mobile) register_native_rd();
    else if (!fbo) return 0;
    DisplayServer::register_create_function("gtk_surface", GtkSurfaceDisplay::create, GtkSurfaceDisplay::drivers);
    GLES3::TextureStorage::system_fbo = fbo;
    instance = static_cast<GodotInstance *>(libgodot_create_godot_instance(argc, argv, init_extension));
    if (!instance || !instance->start()) return 0;
#ifdef MACOS_ENABLED
    // CoreText implicit fallback can choose an unavailable downloadable font.
    // Use the installed CJK family through Godot's existing SystemFont loader.
    Ref<SystemFont> font;
    font.instantiate();
    font->set_font_names({"Hiragino Sans GB", "Heiti SC", "Arial Unicode MS", "sans-serif"});
    ThemeDB::get_singleton()->set_fallback_font(font);
    ThemeDB::get_singleton()->get_default_theme()->set_default_font(font);
#endif
    DisplayServer::get_singleton()->window_set_size(Size2i(width, height));
    if (native_mobile) {
        RenderingServer::get_singleton()->set_render_loop_enabled(false);
        SceneTree::get_singleton()->get_root()->set_size(Size2i(2,2));
        RID root = SceneTree::get_singleton()->get_root()->get_viewport_rid();
        RenderingServer::get_singleton()->viewport_attach_to_screen(root, Rect2(), DisplayServerEnums::INVALID_WINDOW_ID);
        RenderingServer::get_singleton()->viewport_set_update_mode(root, RSE::VIEWPORT_UPDATE_DISABLED);
        return rd != nullptr;
    }
    real_read_pixels = glad_glReadPixels;
    real_get_tex_image = glad_glGetTexImage;
    glad_glReadPixels = count_read_pixels;
    glad_glGetTexImage = count_get_tex_image;
    return 1;
}
// Called from the native adapter's background loader. Publish only a ready
// owner; querying pre-start statistics must never wait for engine startup.
extern "C" LIBGODOT_API int polar_godot_start_owned(int argc, char **argv) {
    static EngineThread owner;
    int ok = owner.call([&] { return polar_godot_start(argc, argv, 2, 2, 0); });
    if (ok) engine_thread.store(&owner, std::memory_order_release);
    return ok;
}
extern "C" LIBGODOT_API void polar_godot_surface_scale(float scale) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_surface_scale(scale); });

    surface_scale = scale;
    GtkSurfaceDisplay::surface_scale_value = scale;
    if (instance && SceneTree::get_singleton() && SceneTree::get_singleton()->get_root() && SceneTree::get_singleton()->get_root()->get_content_scale_factor() != scale)
        SceneTree::get_singleton()->get_root()->set_content_scale_factor(scale);
}
extern "C" LIBGODOT_API int polar_godot_needs_frame() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_needs_frame(); });

    if (!instance) return 1;
    Node *scene = SceneTree::get_singleton()->get_current_scene();
    return !scene || !scene->has_method("needs_continuous_frames") || bool(scene->call("needs_continuous_frames"));
}
extern "C" LIBGODOT_API int polar_godot_frame(int width, int height, unsigned int fbo) {
    if (!instance || !fbo) return 1;
    GLES3::TextureStorage::system_fbo = fbo;
    DisplayServer::get_singleton()->window_set_size(Size2i(width, height));
    polar_godot_surface_scale(surface_scale);
    Main::force_redraw(); // GTK presents a fresh framebuffer for every render callback.
    bool done = instance->iteration();
    return done ? (OS::get_singleton()->get_exit_code() ? -1 : 1) : 0;
}
extern "C" LIBGODOT_API void polar_godot_stop() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_stop(); });

    if (!instance) return;
    views.clear();
    input_view = nullptr;
    if (present_fbo) { glDeleteFramebuffers(1, &present_fbo); present_fbo = 0; }
    event_bridge.unref();
    libgodot_destroy_godot_instance(instance);
    instance = nullptr;
    if (native_mobile) stop_native_rd();
}
// Event processing is independent of drawing. GTK holds the engine context.
extern "C" LIBGODOT_API int polar_godot_events_fd() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_events_fd(); });

    if (!instance) return -1;
    if (event_bridge.is_null() && ClassDB::class_exists("PolarGraphicsEvents"))
        event_bridge = Ref<RefCounted>(Object::cast_to<RefCounted>(ClassDB::instantiate("PolarGraphicsEvents")));
    return event_bridge.is_valid() ? int(event_bridge->call("wake_fd")) : -1;
}
extern "C" LIBGODOT_API int64_t polar_godot_dispatch_events() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_dispatch_events(); });

    if (event_bridge.is_null()) return -1;
    event_bridge->call("dispatch");
    MessageQueue::get_singleton()->flush();
    return int64_t(event_bridge->call("next_delay"));
}
extern "C" LIBGODOT_API uint64_t polar_godot_readbacks() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_readbacks(); });
 return readback_calls; }

extern "C" LIBGODOT_API void polar_godot_pointer_event(int kind, double x, double y, double dx, double dy, int button, int pressed, unsigned int mask, unsigned int modifiers, int double_click) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_pointer_event(kind, x, y, dx, dy, button, pressed, mask, modifiers, double_click); });

    if (!instance) return;
    if (kind == 0) {
        Ref<InputEventMouseMotion> event;
        event.instantiate();
        event->set_position(Vector2(x,y));
        event->set_global_position(Vector2(x,y));
        event->set_relative(Vector2(dx,dy));
        event->set_button_mask(static_cast<MouseButtonMask>(mask));
        event->set_shift_pressed(modifiers & 1);
        event->set_ctrl_pressed(modifiers & 4);
        event->set_alt_pressed(modifiers & 8);
        deliver_input(event);
    } else {
        Ref<InputEventMouseButton> event;
        event.instantiate();
        event->set_position(Vector2(x,y));
        event->set_global_position(Vector2(x,y));
        event->set_button_index(static_cast<MouseButton>(button));
        if (kind == 3) event->set_factor(Math::abs(dy));
        event->set_button_mask(static_cast<MouseButtonMask>(mask));
        event->set_double_click(double_click);
        event->set_shift_pressed(modifiers & 1);
        event->set_ctrl_pressed(modifiers & 4);
        event->set_alt_pressed(modifiers & 8);
        event->set_pressed(pressed);
        deliver_input(event);
    }
}
extern "C" LIBGODOT_API void polar_godot_pointer(int kind, double x, double y, double dx, double dy, int button, int pressed) {
    polar_godot_pointer_event(kind,x,y,dx,dy,button,pressed,pressed ? 1u : 0u,0,0);
}
extern "C" LIBGODOT_API void polar_godot_magnify(double x, double y, double factor, unsigned int modifiers) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_magnify(x, y, factor, modifiers); });

    if (!instance || !Math::is_finite(factor) || factor <= 0) return;
    Ref<InputEventMagnifyGesture> event;
    event.instantiate(); event->set_position(Vector2(x,y)); event->set_factor(factor);
    event->set_shift_pressed(modifiers & 1); event->set_ctrl_pressed(modifiers & 4); event->set_alt_pressed(modifiers & 8);
    deliver_input(event);
}
extern "C" LIBGODOT_API void polar_godot_pan_event(double x, double y, double dx, double dy, unsigned int modifiers, unsigned int phase) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_pan_event(x, y, dx, dy, modifiers, phase); });

    if (!instance || !Math::is_finite(dx) || !Math::is_finite(dy)) return;
    Ref<InputEventPanGesture> event;
    event.instantiate(); event->set_position(Vector2(x,y)); event->set_delta(Vector2(dx,dy));
    event->set_shift_pressed(modifiers & 1); event->set_ctrl_pressed(modifiers & 4); event->set_alt_pressed(modifiers & 8);
    event->set_meta("scroll_started", bool(phase & 1));
    event->set_meta("scroll_ended", bool(phase & 2));
    event->set_meta("scroll_momentum", bool(phase & 4));
    deliver_input(event);
}
extern "C" LIBGODOT_API void polar_godot_pan(double x, double y, double dx, double dy, unsigned int modifiers) {
    polar_godot_pan_event(x, y, dx, dy, modifiers, 0);
}
extern "C" LIBGODOT_API void polar_godot_key(unsigned int unicode, unsigned int keyval, int pressed, unsigned int modifiers) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_key(unicode, keyval, pressed, modifiers); });

    if (!instance) return;
    Key key = static_cast<Key>(keyval >= 'a' && keyval <= 'z' ? keyval - 32 : keyval);
    switch (keyval) {
        case 0xff0d: key=Key::ENTER; break;
        case 0xff1b: key=Key::ESCAPE; break;
        case 0xff08: key=Key::BACKSPACE; break;
        case 0xff09: key=Key::TAB; break;
        case 0xff51: key=Key::LEFT; break;
        case 0xff52: key=Key::UP; break;
        case 0xff53: key=Key::RIGHT; break;
        case 0xff54: key=Key::DOWN; break;
        case 0xffff: key=Key::KEY_DELETE; break;
    }
    Ref<InputEventKey> event;
    event.instantiate();
    event->set_keycode(key);
    event->set_unicode(unicode);
    event->set_pressed(pressed);
    event->set_shift_pressed(modifiers & 1);
    event->set_ctrl_pressed(modifiers & 4);
    event->set_alt_pressed(modifiers & 8);
    deliver_input(event);
}
extern "C" LIBGODOT_API int polar_godot_check_state() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_check_state(); });

    if (!instance) return 0;
    Node *scene = SceneTree::get_singleton()->get_current_scene();
    if (!scene) return 0;
    return !String(scene->get("focused_id")).is_empty() && bool(scene->get("opened"));
}

#include "register_types.h"
void initialize_gtk_surface_module(ModuleInitializationLevel level) {}
void uninitialize_gtk_surface_module(ModuleInitializationLevel level) {}

extern "C" LIBGODOT_API void polar_godot_camera(double *yaw, double *distance) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_camera(yaw, distance); });

    if (!instance) return;
    Node *scene = SceneTree::get_singleton()->get_current_scene();
    if (!scene) return;
    *yaw = double(scene->get("orbit_yaw"));
    *distance = double(scene->get("wanted_distance"));
}

static void notify_host(EmbeddedView &view, const char *json) {
    if (!engine_thread.load(std::memory_order_relaxed)) {
        view.callback(json, view.context);
        return;
    }
    EngineThread::notify([fn = view.callback, context = view.context, text = std::string(json)] {
        fn(text.c_str(), context);
    });
}

// Pushed scene state; callback strings are borrowed only for the duration of the call.
static void host_state_changed(Dictionary state, uint64_t id) {
    EmbeddedView *view = views.getptr(id);
    if (!view) return;
    view->dirty = true;
    if (!view->callback) return;
    Dictionary event; event["kind"] = "state"; event["state"] = state;
    CharString json = JSON::stringify(event).utf8();
    notify_host(*view, json.get_data());
}
static void host_focus_search(uint64_t id) {
    EmbeddedView *view = views.getptr(id);
    if (view && view->callback) notify_host(*view, "{\"kind\":\"focus_search\"}");
}
static void host_open_source(String path, uint64_t id) {
    EmbeddedView *view = views.getptr(id);
    if (!view || !view->callback) return;
    Dictionary event; event["kind"] = "open_source"; event["path"] = path;
    CharString json = JSON::stringify(event).utf8();
    notify_host(*view, json.get_data());
}
static void host_child_entered(Node *content, uint64_t id) {
    if (content->has_signal("host_open_source"))
        content->connect("host_open_source", callable_mp_static(host_open_source).bind(id));
    if (content->has_signal("host_state_changed"))
        content->connect("host_state_changed", callable_mp_static(host_state_changed).bind(id));
    if (content->has_signal("host_focus_search"))
        content->connect("host_focus_search", callable_mp_static(host_focus_search).bind(id));
}
extern "C" LIBGODOT_API void polar_godot_view_subscribe(uint64_t id, HostEvent callback, void *context) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_subscribe(id, callback, context); });

    EmbeddedView *view = views.getptr(id);
    if (!view) return;
    view->callback = callback; view->context = context;
    Node *content = view->viewport->get_child_count() ? view->viewport->get_child(0) : nullptr;
    if (callback && content && content->has_method("host_state")) host_state_changed(content->call("host_state"), id);
}
extern "C" LIBGODOT_API void polar_godot_prepare_search_pipelines() {
    if (auto *owner = remote_owner()) return owner->call([] { polar_godot_prepare_search_pipelines(); });
    if (!instance || !views.is_empty()) return;
    Node *scene = SceneTree::get_singleton()->get_current_scene();
    if (scene && scene->has_method("prepare_search_pipelines")) scene->call("prepare_search_pipelines");
}
extern "C" LIBGODOT_API void polar_godot_view_command(uint64_t id, const char *action, const char *query) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_command(id, action, query); });

    EmbeddedView *view = views.getptr(id);
    if (!view || !action || !query) return;
    Node *content = view->viewport->get_child_count() ? view->viewport->get_child(0) : nullptr;
    if (!content || !content->has_method("host_command")) return;
    view->dirty = true;
    content->call("host_command", String::utf8(action), String::utf8(query));
}

// Stable view identity belongs to the caller; native RD scenes live on the engine owner.
extern "C" LIBGODOT_API uint64_t polar_godot_view_create(const char *identity, const char *scene) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_create(identity, scene); });

    if (!instance) return 0;
    Ref<PackedScene> packed = ResourceLoader::load(String::utf8(scene));
    if (packed.is_null()) return 0;
    Node *content = packed->instantiate();
    if (!content) return 0;
    SubViewport *viewport = memnew(SubViewport);
    viewport->set_size(Size2i(1, 1));
    viewport->set_embedding_subwindows(true);
    viewport->set_use_own_world_3d(true);
    viewport->set_update_mode(SubViewport::UPDATE_DISABLED);
    content->set_meta("view_id", String::utf8(identity));
    content->set_meta("native_controls", true);
    uint64_t id = next_view++;
    views.insert(id, EmbeddedView{viewport, true, true});
    viewport->connect("child_entered_tree", callable_mp_static(host_child_entered).bind(id));
    SceneTree::get_singleton()->get_root()->add_child(viewport);
    viewport->add_child(content);
    return id;
}
extern "C" LIBGODOT_API void polar_godot_view_configure(uint64_t id, int width, int height, float scale, int visible) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_configure(id, width, height, scale, visible); });

    EmbeddedView *view = views.getptr(id);
    if (!view || width < 1 || height < 1 || scale <= 0) return;
    Size2i size(width, height), logical(MAX(1, int(width / scale)), MAX(1, int(height / scale)));
    // Unmap allocations may be logical-sized. Only a visible configuration
    // supplies authoritative pixels/DPI; retain its logical layout while hidden.
    if (visible && (view->viewport->get_size() != size || view->viewport->get_size_2d_override() != logical)) {
        view->viewport->set_size(size);
        view->viewport->set_size_2d_override(logical);
        view->viewport->set_size_2d_override_stretch(true);
        view->dirty = true;
    }
    if (bool(visible) != view->visible) {
        view->dirty = true;
        Node *content = view->viewport->get_child_count() ? view->viewport->get_child(0) : nullptr;
        if (content && content->has_method("host_visibility_changed")) content->call("host_visibility_changed", bool(visible));
    }
    view->visible = visible;
    view->viewport->set_process_mode(visible ? Node::PROCESS_MODE_INHERIT : Node::PROCESS_MODE_DISABLED);
    if (!visible) {
        bool release_target = view->viewport->get_size() != Size2i(2,2);
        view->viewport->set_update_mode(SubViewport::UPDATE_DISABLED);
        // Godot releases the old render target on resize. Keep the scene and
        // logical override intact; restore physical pixels before the next draw.
        view->viewport->set_size(Size2i(2, 2));
        // RD defers destruction until its in-flight frames complete. Drain once
        // at this visibility boundary, without rendering or scheduling a timer.
        if (native_mobile && release_target)
            for (uint32_t i=0;i<=rd->get_frame_delay();i++) rd->swap_buffers(false);
    }
}
extern "C" LIBGODOT_API int polar_godot_view_needs_frame(uint64_t id) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_needs_frame(id); });

    EmbeddedView *view = views.getptr(id);
    if (!view || !view->visible) return 0;
    Node *content = view->viewport->get_child_count() ? view->viewport->get_child(0) : nullptr;
    return view->dirty || (content && content->has_method("needs_continuous_frames") && bool(content->call("needs_continuous_frames")));
}
extern "C" LIBGODOT_API void polar_godot_view_input(uint64_t id) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_input(id); });

    EmbeddedView *view = views.getptr(id);
    input_view = view ? view->viewport : nullptr;
    if (view) view->dirty = true;
}
extern "C" LIBGODOT_API int polar_godot_step(unsigned int fbo) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_step(fbo); });

    if (!instance || (!native_mobile && !fbo)) return 1;
    if (!native_mobile) GLES3::TextureStorage::system_fbo = fbo;
    for (KeyValue<uint64_t, EmbeddedView> &entry : views) {
        if (polar_godot_view_needs_frame(entry.key)) {
            entry.value.viewport->set_update_mode(SubViewport::UPDATE_ONCE);
            entry.value.dirty = false;
        }
    }
    Main::force_redraw();
    bool done=instance->iteration();
    if (native_mobile && !done) RenderingServer::get_singleton()->draw(false,1.0/60.0);
    return done ? 1 : 0;
}
extern "C" LIBGODOT_API int polar_godot_view_present_context(uint64_t id, int width, int height, unsigned int destination, unsigned int read_fbo) {
    EmbeddedView *view = views.getptr(id);
    if (!view || !read_fbo) return 0;
    RID texture = RenderingServer::get_singleton()->viewport_get_texture(view->viewport->get_viewport_rid());
    GLuint handle = GLuint(RenderingServer::get_singleton()->texture_get_native_handle(texture));
    if (!handle) { view->dirty = true; return 0; }
    GLint read = 0, draw = 0;
    glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &read);
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &draw);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, read_fbo);
    glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, handle, 0);
    if (glCheckFramebufferStatus(GL_READ_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
        glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw);
        view->dirty = true;
        return 0;
    }
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, destination);
    GLboolean scissor = glIsEnabled(GL_SCISSOR_TEST);
    glDisable(GL_SCISSOR_TEST);
    // Godot render-target textures and GTK framebuffer coordinates have opposite Y origins.
    glBlitFramebuffer(0, height, width, 0, 0, 0, width, height, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    if (scissor) glEnable(GL_SCISSOR_TEST);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw);
    return 1;
}
// GTK uses one retained context. AppKit supplies a per-context read FBO, because
// framebuffer objects (unlike textures) are not shared across OpenGL contexts.
extern "C" LIBGODOT_API int polar_godot_view_present(uint64_t id, int width, int height, unsigned int destination) {
    if (!destination) return 0;
    if (!present_fbo) glGenFramebuffers(1, &present_fbo);
    return polar_godot_view_present_context(id, width, height, destination, present_fbo);
}
extern "C" LIBGODOT_API void polar_godot_view_destroy(uint64_t id) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_destroy(id); });

    EmbeddedView *view = views.getptr(id);
    if (!view) return;
    if (input_view == view->viewport) input_view = nullptr;
    view->callback = nullptr; view->context = nullptr;
    memdelete(view->viewport);
    views.erase(id);
}

// Generic native resource handles; host surfaces own their presentation lifetime.
static RID native_view_texture(uint64_t id) {
    EmbeddedView *view=views.getptr(id);
    if (!view || !rd) return RID();
    auto *server=RenderingServer::get_singleton();
    return server->texture_get_rd_texture(server->viewport_get_texture(view->viewport->get_viewport_rid()));
}
extern "C" LIBGODOT_API uint64_t polar_godot_native_device() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_native_device(); });
return rd_resource(RenderingDevice::DRIVER_RESOURCE_LOGICAL_DEVICE);}
extern "C" LIBGODOT_API uint64_t polar_godot_native_queue() {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_native_queue(); });
return rd_resource(RenderingDevice::DRIVER_RESOURCE_COMMAND_QUEUE);}
extern "C" LIBGODOT_API uint64_t polar_godot_view_native_texture(uint64_t id) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_view_native_texture(id); });

    RID texture=native_view_texture(id);
    return texture.is_valid() ? rd->get_driver_resource(RenderingDevice::DRIVER_RESOURCE_TEXTURE,texture,0) : 0;
}
#ifdef VULKAN_ENABLED
extern "C" LIBGODOT_API void *polar_godot_export_create(uint64_t id,int width,int height,int *fd,uint64_t *size) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_export_create(id, width, height, fd, size); });

    RID source=native_view_texture(id);if(!source.is_valid())return nullptr;
    auto *image=new NativeExport;
    *fd=image->create(source,width,height,size);
    if(*fd<0){delete image;return nullptr;}return image;
}
extern "C" LIBGODOT_API int polar_godot_export_semaphore(void *image,int ready) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_export_semaphore(image, ready); });
return image ? static_cast<NativeExport*>(image)->semaphore_fd(ready) : -1;}
extern "C" LIBGODOT_API int polar_godot_export_copy(void *image,uint64_t id) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_export_copy(image, id); });
RID source=native_view_texture(id);return image && source.is_valid() && static_cast<NativeExport*>(image)->copy(source);}
extern "C" LIBGODOT_API void polar_godot_export_destroy(void *image) {
    if (auto *owner = remote_owner()) return owner->call([&] { return polar_godot_export_destroy(image); });
delete static_cast<NativeExport*>(image);}
#endif
