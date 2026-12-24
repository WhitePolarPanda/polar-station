//! Polar Station lifecycle hook compiled only into the managed Ghostty build.
//!
//! The native adapter owns Workspace behavior and Ghostty GTK reconciliation;
//! Rust owns Session runtime, terminal bytes, transport recovery, and relays.

const global = @import("../../../global.zig");

const std = @import("std");
const adw = @import("adw");
const gio = @import("gio");
const glib = @import("glib");
const gobject = @import("gobject");
const gtk = @import("gtk");
const gdk = @import("gdk");
const Application = @import("../class/application.zig").Application;
const Window = @import("../class/window.zig").Window;
const application_refresh = @import("application_refresh.zig");
const controller_model = @import("control_center/model.zig");
const control_center_intent = @import("control_center/intent.zig");
const controller_pane = @import("controller_pane.zig");
const host_frame_batch = @import("host_frame_batch.zig");
const ipc_client = @import("ipc_client.zig");
const attention_interaction = @import("attention_interaction.zig");
const inbox = @import("inbox.zig");
const codex_window = @import("codex_window.zig");
const connector_window = @import("connector_window.zig");
const presentation_executor = @import("presentation_executor.zig");
const lgp_workspace = @import("lgp_workspace.zig");
const StationContent = @import("station_content.zig").Content;
// Public native content factory. No terminal Session is synthesized.
pub const DisplaySurface = @import("display_surface.zig").DisplaySurface;
const protocol = @import("protocol.zig");
const resources = @import("resources.zig");
const resources_panel = @import("resources_window.zig");
const file_browser = @import("file_browser_pane.zig");
const native_file_launcher = @import("native_file_launcher.zig");
const settings = @import("settings.zig");
const station_theme = @import("theme.zig");
const settings_panel = @import("settings_window.zig");
const session_runtime = @import("session_runtime.zig");
const shortcuts = @import("shortcuts.zig");
const workspace_relay = @import("workspace_relay.zig");
const diagnostics_page = @import("diagnostics_page.zig");
const native_hooks = @import("native_content_hooks.zig");
const desktop_ffi = @import("polar_station_c");

const DiagnosticsEntry = struct {
    owner: *State,
    pane: []u8,
    display: ?*DisplaySurface,
    page: ?*diagnostics_page.Page = null,
    host: *Window,
};

const DiagnosticSelection = struct {
    entry: *DiagnosticsEntry,
    group: []const u8,
    row: []const u8,
};
const PendingDiagnosticEditor = struct {
    selection: DiagnosticSelection,
    action: []u8,

    fn deinit(self: PendingDiagnosticEditor, allocator: std.mem.Allocator) void {
        allocator.free(self.selection.group);
        allocator.free(self.selection.row);
        allocator.free(self.action);
    }
};
const DiagnosticEditorKind = enum { voice, connection };
const DiagnosticAttachment = struct {
    page: *diagnostics_page.Page,
    widget: *gtk.Widget,
    lease: ?@import("auxiliary_window.zig").ContentLease = null,
    group: []u8,
    row: []u8,
};
const DiagnosticsDictateTrial = struct {
    page: *diagnostics_page.Page,
    has_saved_audio: bool = false,
    result: *gtk.TextView,
    phase: enum { starting, recording, transcribing, rewriting, delivering, failed, cancelled, review, pending, unknown } = .starting,
};

const PendingControlEffectKind = enum {
    connection_update,
    ssh_target,
    session_create,
    session_restart,
    resume_lookup,
    session_registration,
    quick_create,
    session_rename,
    session_kill,
    session_editor,
    diagnostics,
    session_replacement,
    session_retirement,
};

const PendingControlEffect = struct {
    kind: PendingControlEffectKind,
    controller_id: u64,
    selection_json: ?[]u8 = null,
    end_token: u64 = 0,
};

const BackendState = enum {
    starting,
    connecting,
    ready,
    unavailable,
};

const PendingSessionShow = struct {
    dispatch: []const u8, workspace: []const u8, tab: []const u8, pane: []const u8,
    execution: []const u8, session: []const u8, window: []const u8,
    generation: u64, deadline: i64, reused: bool,
    fn deinit(self: PendingSessionShow, a:std.mem.Allocator) void {
        inline for(.{self.dispatch,self.workspace,self.tab,self.pane,self.execution,self.session,self.window}) |value| a.free(value);
    }
};

const State = struct {
    allocator: std.mem.Allocator,
    app: *Application,
    frontend_instance_id: []u8,
    frontend_generation: u64,
    client: ipc_client.Client,
    pending_session_show: ?PendingSessionShow = null,
    executor: presentation_executor.Executor,
    window_executors: std.ArrayListUnmanaged(*presentation_executor.Executor) = .empty,
    lgp: ?*lgp_workspace.Workspace = null,
    diagnostics: std.StringHashMapUnmanaged(*DiagnosticsEntry) = .empty,
    workspace_font_save: ?struct { revision: u64, controller_id: u64 } = null,
    columbus_prompt_request: ?[]u8 = null,
    columbus_prompt_saving: bool = false,
    prompt_editor: ?*@import("settings_text_editor.zig").Panel = null,
    prompt_pane: ?struct { id: []u8, field: []u8, display: *DisplaySurface, host: *Window } = null,
    pending_diagnostic_editor: ?PendingDiagnosticEditor = null,
    diagnostic_editor_idle: c_uint = 0,
    diagnostic_editors: std.EnumArray(DiagnosticEditorKind, ?DiagnosticAttachment) = .initFill(null),
    diagnostic_trial: ?DiagnosticsDictateTrial = null,
    diagnostic_host: @import("auxiliary_window.zig").EmbeddedHost = .{
        .close = diagnosticConnectionClosed,
        .keep_editing = diagnosticEditorKept,
    },
    diagnostics_engine: @import("diagnostics_interaction.zig").Engine = .{},
    controller_model: controller_model.Model,
    session_cache: session_runtime.Cache,
    attention_engine: attention_interaction.Engine = .{},
    file_browsers: std.StringHashMapUnmanaged(struct { pane: *file_browser.Pane, display: *DisplaySurface }) = .empty,
    resources_model: resources.Model,
    resources_panel: resources_panel.Panel,
    theme: station_theme.Controller,
    settings_model: settings.Model,
    settings_panel: settings_panel.Panel,
    inbox_model: inbox.Model,
    codex_window: codex_window.Window,
    connector_window: connector_window.Panel,
    resources_refresh: application_refresh.Gate = .{},
    resources_refresh_request_id: ?[]u8 = null,
    control_refresh: application_refresh.Gate = .{},
    control_refresh_request_id: ?[]u8 = null,
    pending_control_effects: std.StringHashMapUnmanaged(PendingControlEffect) = .empty,
    controllers: std.ArrayListUnmanaged(*controller_pane.Controller) = .empty,
    next_controller_sequence: u64 = 1,
    next_request_sequence: u64 = 1,
    backend_state: BackendState = .starting,
    workspace_tabs_enabled: bool = false,
    workspace_tabs_sent: ?struct { id: u64, revision: u64 } = null,
    workspace_tabs_sequence: u64 = 0,
    ssh_startup_notified: bool = false,
    native_dirty: bool = true,
    closing: bool = false,
    quitting: bool = false,
    pending_resume: ?struct { controller: u64, token: u64, revision: u64 } = null,
    pending_relay: ?struct { request: workspace_relay.Request, revision: u64, initial: u64 } = null,
    quit_ready: bool = false,
    restore_initialized: bool = false,
    pending_unbound_windows: usize = 0,
    resource_file_flow: @import("resource_file_open.zig").Adapter = .{},
    resource_file_presentation: @import("file_open_presentation.zig").Presentation = .{},
    repairing_native_transfer: bool = false,
    backend_page: ?*@import("backend_window.zig").Page = null,

    fn executorForWindow(self: *State, window: *Window) ?*presentation_executor.Executor {
        if (self.executor.managed_window == window) return &self.executor;
        for (self.window_executors.items) |executor| if (executor.managed_window == window) return executor;
        return null;
    }
    fn executorForWorkspace(self: *State, workspace_id: []const u8) ?*presentation_executor.Executor {
        if (self.executor.managed_window != null) if (self.executor.nativeWorkspaceSnapshot()) |snapshot| {
            if (std.mem.eql(u8, snapshot.workspace_id, workspace_id)) return &self.executor;
        };
        for (self.window_executors.items) |executor| {
            if (executor.managed_window == null) continue;
            const snapshot = executor.nativeWorkspaceSnapshot() orelse continue;
            if (std.mem.eql(u8, snapshot.workspace_id, workspace_id)) return executor;
        }
        return null;
    }
    fn activeExecutor(self: *State) *presentation_executor.Executor {
        if (activeGhosttyWindow(self.app)) |window| {
            if (self.executorForWindow(window)) |executor| return executor;
        }
        return &self.executor;
    }
    fn controllerExecutor(self: *State, controller_id: u64) ?*presentation_executor.Executor {
        if (controller_id == 0) return self.activeExecutor();
        const controller = controllerById(self, controller_id) orelse return null;
        return self.executorForWindow(controller.host_window);
    }
    fn ensureWindowExecutor(self: *State, window: *Window) !*presentation_executor.Executor {
        if (self.executorForWindow(window)) |executor| return executor;
        if (self.executor.managed_window == null) {
            if (self.pending_unbound_windows > 0) {
                self.pending_unbound_windows -= 1;
                self.executor.workspace.unbound = true;
            } else {
                self.executor.workspace.unbound = false;
                if (self.executor.workspace.workspace_id) |id| self.allocator.free(id);
                self.executor.workspace.workspace_id = null;
                if (self.executor.nativeWorkspaceSnapshot()) |snapshot| {
                    if (self.executorForWorkspace(snapshot.workspace_id) != null) self.executor.workspace.unbound = true;
                }
            }
            self.executor.managed_window = window;
            return &self.executor;
        }
        const executor = try self.allocator.create(presentation_executor.Executor);
        errdefer self.allocator.destroy(executor);
        executor.* = try presentation_executor.Executor.initWindow(&self.executor, null);
        errdefer executor.deinit();
        try self.window_executors.ensureUnusedCapacity(self.allocator, 1);
        if (self.pending_unbound_windows > 0) self.pending_unbound_windows -= 1;
        executor.managed_window = window;
        self.window_executors.appendAssumeCapacity(executor);
        return executor;
    }
    fn initializeWindowRestoration(self: *State) void {
        if (!self.executor.catalog_loaded or self.restore_initialized) return;
        self.restore_initialized = true;
        // Startup mounts only the selected Workspace. Saved open IDs are
        // bookkeeping, never an instruction to create additional windows.
    }
    fn rememberOpenWindows(self: *State) void {
        if (!self.restore_initialized or self.quitting) return;
        var ids: std.ArrayListUnmanaged([]const u8) = .empty;
        defer ids.deinit(self.allocator);
        if (self.executor.managed_window != null) if (self.executor.nativeWorkspaceSnapshot()) |snapshot| {
            ids.append(self.allocator, snapshot.workspace_id) catch return;
        };
        for (self.window_executors.items) |executor| {
            if (executor.managed_window == null) continue;
            if (executor.nativeWorkspaceSnapshot()) |snapshot| ids.append(self.allocator, snapshot.workspace_id) catch return;
        }
        self.executor.rememberOpenWindows(ids.items) catch {
            self.controller_model.setLocalError("Window state could not be saved");
        };
    }

    fn syncWindowSelections(self: *State) bool {
        var changed = self.executor.adoptNativeTabSelection() catch false;
        if (changed) self.executor.activateSelectedConversation();
        for (self.window_executors.items) |executor| {
            const adopted = executor.adoptNativeTabSelection() catch false;
            if (adopted) executor.activateSelectedConversation();
            changed = adopted or changed;
        }
        return changed;
    }

    fn identity(self: *const State) protocol.FrontendIdentity {
        return .{
            .frontend_instance_id = self.frontend_instance_id,
            .frontend_generation = self.frontend_generation,
        };
    }

    fn deinit(self: *State) void {
        if (self.pending_relay) |*relay| relay.request.deinit();
        if(self.pending_session_show) |pending| pending.deinit(self.allocator);
        clearPendingDiagnosticEditor(self);
        for (std.enums.values(DiagnosticEditorKind)) |kind| detachDiagnosticEditor(self, kind, false);
        clearDiagnosticTrial(self);
        self.closing = true;
        if(self.backend_page)|page|page.deinit();
        clearResourceFile(self);
        self.resource_file_presentation.deinit();
        for (self.controllers.items) |controller| controller.deinit();
        self.controllers.deinit(self.allocator);
        // Retirement hooks must run before their borrowed LGP controller is freed.
        for (self.window_executors.items) |executor| {
            executor.deinit();
            self.allocator.destroy(executor);
        }
        self.window_executors.deinit(self.allocator);
        self.executor.deinit();
        self.diagnostics.deinit(self.allocator);
        self.diagnostics_engine.deinit();
        @import("graphics_surface.zig").shutdown();
        if (self.lgp) |lgp| lgp.destroy();
        self.client.deinit();
        self.controller_model.deinit();
        self.attention_engine.deinit();
        self.session_cache.deinit();
        self.resource_file_flow.deinit();
        self.resources_model.deinit();
        self.resources_panel.deinit();
        self.file_browsers.deinit(self.allocator);
        self.theme.deinit();
        self.settings_model.deinit();
        self.settings_panel.deinit();
        if (self.columbus_prompt_request) |id| self.allocator.free(id);
        if (self.prompt_editor) |editor| editor.destroy();
        self.inbox_model.deinit();
        self.codex_window.deinit();
        self.connector_window.deinit();
        if (self.resources_refresh_request_id) |value| {
            self.allocator.free(value);
        }
        if (self.control_refresh_request_id) |value| {
            self.allocator.free(value);
        }
        clearPendingControlEffects(self);
        self.pending_control_effects.deinit(self.allocator);
        self.allocator.free(self.frontend_instance_id);
        self.* = undefined;
    }

    fn presentMigratedSettings(self:*State) void {
        const catalog=if(self.executor.workspace.catalog)|*value|value else return;
        for(catalog.value.legacy_settings) |*scope| {
            if(!scope.pending) continue;
            const executor=self.executorForWorkspace(scope.workspace_id) orelse continue;
            const window=executor.managed_window orelse continue;
            const controller=ensureWindowController(self,window) orelse continue;
            scope.pending=false;
            controller.openSettings(.{.page="setup",.remote=scope.remote});
        }
    }

    fn publishTabLayout(self: *State) void {
        if (!self.workspace_tabs_enabled or self.backend_state != .ready) return;
        const catalog = self.activeExecutor().nativeWorkspaceCatalog() orelse return;
        const workspace = catalog.selected() orelse return;
        const id = std.hash.Wyhash.hash(0, workspace.workspace_id);
        if (self.workspace_tabs_sent) |last| {
            if (last.id == id and last.revision == catalog.catalog_revision) return;
        }
        self.workspace_tabs_sequence +%= 1;
        var buf: [48]u8 = undefined;
        const request_id = std.fmt.bufPrint(&buf, "tabs-{d}", .{self.workspace_tabs_sequence}) catch return;
        const bytes = std.json.Stringify.valueAlloc(self.allocator, .{
            .type = "extension_request",
            .request = .{
                .extension = "polar.station.workspace-tabs",
                .version = 1,
                .request_id = request_id,
                .timeout_ms = 2000,
                .payload = .{ .workspace_id = workspace.workspace_id, .revision = catalog.catalog_revision },
            },
        }, .{}) catch return;
        defer self.allocator.free(bytes);
        self.client.sendJson(bytes) catch return;
        self.workspace_tabs_sent = .{ .id = id, .revision = catalog.catalog_revision };
    }

    fn renderControllers(self: *State) void {
        self.publishTabLayout();
        self.presentMigratedSettings();
        renderDiagnostics(self);
        self.rememberOpenWindows();
        for (self.controllers.items) |controller| {
            if (controller.workspace_manager) |manager| refreshWorkspaceManager(self, controller, manager);
        }
        if (activeGhosttyWindow(self.app)) |window| {
            if (self.executorForWindow(window)) |executor| {
                if (executor.pane_badge_mode != .hidden)
                    executor.setPaneBadgeMode(window, executor.pane_badge_mode, self.client.workspace_source);
            }
        }
        for (self.controllers.items) |controller| {
            if (!controller.isOrphaned()) {
                if (self.executorForWindow(controller.host_window)) |executor| {
                    if (self.lgp) |lgp| if (executor.nativeWorkspaceSnapshot()) |snapshot| {
                        _ = lgp.bindWindow(controller.host_window, snapshot.workspace_id) catch {};
                    };
                }
                controller.render();
            }
        }
        refreshFoldedButton(&self.executor);
        for (self.window_executors.items) |executor| refreshFoldedButton(executor);
        refreshTmuxStatusPreview(self);
    }

    fn pruneOrphanedControllers(self: *State) void {
        var index: usize = 0;
        while (index < self.controllers.items.len) {
            const controller = self.controllers.items[index];
            if (!controller.isOrphaned()) {
                index += 1;
                continue;
            }
            controller.deinit();
            _ = self.controllers.orderedRemove(index);
        }
        index = 0;
        while (index < self.window_executors.items.len) {
            const executor = self.window_executors.items[index];
            if (executor.managed_window != null) { index += 1; continue; }
            executor.deinit();
            self.allocator.destroy(executor);
            _ = self.window_executors.orderedRemove(index);
        }
    }
};

var state: ?State = null;

pub fn dictateShortcut(pressed: bool) void {
    if (state) |*current| if (current.lgp) |lgp| lgp.dictateShortcut(pressed, true);
}
pub fn dictateShortcutEdge(pressed: bool) void {
    if (state) |*current| if (current.lgp) |lgp| lgp.dictateShortcut(pressed, false);
}
pub fn voiceShortcutBinding() []const u8 {
    if (state) |*current| if (current.lgp) |lgp| return @import("dictate.zig").string(lgp.dictate.presentation(),"shortcut_binding");
    return "";
}
pub fn voiceHostStatus() []const u8 {
    if (state) |*current| return switch (current.backend_state) { .ready => "connected", .unavailable => "offline", else => "unknown" };
    return "unknown";
}
pub fn voiceExternalAccess() []const u8 {
    if (state) |*current| if (current.lgp) |lgp| return if (lgp.dictate.external_editors != null) "not_required" else "unknown";
    return "unknown";
}
pub fn showVoiceHistory(widget: *gtk.Widget) bool {
    const window = widget.getRoot() orelse return false;
    if (state) |*current| if (current.lgp) |lgp| {
        var bars = lgp.composers.valueIterator();
        while (bars.next()) |bar| {
            if (bar.*.host.as(gtk.Widget).getRoot() != window) continue;
            bar.*.dictate_menu.popup();
            return true;
        }
    };
    return false;
}
pub fn bindVoiceMenuSummary(key: []const u8, target: *gtk.Label) void {
    if (state) |*current| if (current.settings_panel.voicePanel()) |voice| voice.bindSummary(key,target);
}
pub fn dictateVoiceSettingError(message:[]const u8)void{if(state)|*current|current.settings_panel.showError(message);}
pub fn dictateShortcutBinding(trigger: []const u8) void {
    if (state) |*current| if (current.lgp) |lgp| {
        lgp.dictate.shortcutBinding(trigger);
        if (current.settings_panel.voice) |voice| voice.refreshSummaries();
    };
}
pub fn dictateShortcutStatus(status_: []const u8) void {
    if (state) |*current| if (current.lgp) |lgp| lgp.dictate.shortcutStatus(status_);
}
pub fn dictateShortcutLost() void {
    if (state) |*current| if (current.lgp) |lgp| { lgp.dictate.shortcutLost(); };
}

pub fn init(app: *Application) !void {
    ipc_client.trace(1, "", 0);
    if (state != null) return error.AlreadyInitialized;
    const allocator = std.heap.c_allocator;
    const socket_path = try ipc_client.resolveSocketPath(allocator);
    defer allocator.free(socket_path);
    const override = std.c.getenv("POLAR_TMUX_IPC_SOCKET");
    if (override == null or std.c.getenv("POLAR_STATION_PRIVATE_CLIENT") != null) {
        if (!desktop_ffi.polar_station_desktop_lease()) return error.DesktopLeaseUnavailable;
    }
    const frontend_instance_id = try std.fmt.allocPrint(
        allocator,
        "linux-ghostty-{d}-{d}",
        .{ std.os.linux.getpid(), @as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toNanoseconds())) },
    );
    errdefer allocator.free(frontend_instance_id);
    const frontend_generation: u64 = 1;
    const registration = try protocol.encodeRegistration(
        allocator,
        .{
            .frontend_instance_id = frontend_instance_id,
            .frontend_generation = frontend_generation,
        },
    );
    defer allocator.free(registration);
    const client = try ipc_client.Client.init(
        allocator,
        socket_path,
        registration,
        wakeApplication,
        app,
    );
    state = .{
        .allocator = allocator,
        .app = app,
        .frontend_instance_id = frontend_instance_id,
        .frontend_generation = frontend_generation,
        .client = client,
        .executor = presentation_executor.Executor.init(
            allocator,
            app,
            .{
                .frontend_instance_id = frontend_instance_id,
                .frontend_generation = frontend_generation,
            },
        ),
        .controller_model = controller_model.Model.init(allocator),
        .session_cache = session_runtime.Cache.init(allocator),
        .resources_model = resources.Model.init(allocator),
        .resources_panel = resources_panel.Panel.init(
            allocator,
            app,
            resourceAction,
            undefined,
        ),
        .theme = station_theme.Controller.init(allocator, app),
        .settings_model = settings.Model.init(allocator),
        .settings_panel = settings_panel.Panel.init(allocator, app, settingsAction, undefined),
        .inbox_model = inbox.Model.init(allocator),
        .codex_window = codex_window.Window.init(allocator, app, sendCodexPayload, undefined),
        .connector_window = connector_window.Panel.init(allocator, app, sendCodexPayload, undefined),
    };
    state.?.resources_panel.action_context = &state.?;
    state.?.resources_panel.projection_fn = resourceEditorProjection;
    state.?.settings_panel.action_context = &state.?;
    state.?.codex_window.context = &state.?;
    state.?.connector_window.context = &state.?;
    errdefer {
        if (state) |*current| current.deinit();
        state = null;
    }
    const prompt_editor = try @import("settings_text_editor.zig").Panel.create(allocator);
    state.?.prompt_editor = prompt_editor;
    state.?.settings_panel.prompt_editor = prompt_editor;
    prompt_editor.presentation_context = &state.?;
    prompt_editor.expand = expandSettingsPrompt;
    prompt_editor.collapse = returnSettingsPrompt;
    prompt_editor.close = closeSettingsPrompt;
    prompt_editor.dialog_parent = settingsPromptDialogParent;
    const notice_type = glib.VariantType.new("s");
    defer notice_type.free();
    const notice_action = gio.SimpleAction.new("polar-station-inbox", notice_type);
    defer notice_action.unref();
    _ = gio.SimpleAction.signals.activate.connect(notice_action, *Application, notificationActivated, app, .{});
    app.as(gio.ActionMap).addAction(notice_action.as(gio.Action));
    try state.?.client.start();
    state.?.controller_model.workspace_source = state.?.client.workspace_source;
    state.?.lgp = try lgp_workspace.Workspace.create(allocator, app, sendLgpFrame, openLgpContent, &state.?);
    state.?.lgp.?.dictate.settings_context = &state.?;
    state.?.lgp.?.dictate.show_settings = showVoiceSettings;
    state.?.lgp.?.save_mode = saveChatMode;
    state.?.lgp.?.send_session = sendStationSession;
    state.?.lgp.?.terminal_selection = terminalSelection;
    state.?.lgp.?.retry_host = retryChatHost;
    state.?.lgp.?.ensure_terminal = ensureLgpTerminal;
    state.?.lgp.?.terminal_state = lgpTerminalState;
    state.?.lgp.?.manage_connections = chatManageConnections;
    state.?.lgp.?.choose_idea_session = chooseIdeaSession;
    state.?.executor.content_hooks = diagnosticsHooks(&state.?);
    state.?.executor.content_lifecycle.submit_context = &state.?.client;
    state.?.executor.content_lifecycle.submit_content = submitPaneContent;
    state.?.executor.content_lifecycle.submit_native_state = submitNativeState;
    state.?.executor.enqueueInitialStateRead() catch |err| {
        state.?.controller_model.setLocalError(@errorName(err));
    };
    _ = gtk.Application.signals.window_removed.connect(app.as(gtk.Application), ?*anyopaque, nativeWindowRemoved, null, .{});
    _ = gtk.Application.signals.window_added.connect(app.as(gtk.Application), ?*anyopaque, nativeWindowAdded, null, .{});
    _ = gobject.Object.signals.notify.connect(app.as(gobject.Object), ?*anyopaque, nativePropertyChanged, null, .{ .detail = "active-window" });
    var windows = @as(?*glib.List, app.as(gtk.Application).getWindows());
    while (windows) |node| : (windows = node.f_next) {
        const window: *gtk.Window = @ptrCast(@alignCast(node.f_data orelse continue));
        observeNativeWindow(window);
    }
    if (state) |*current| syncFocusCycleActions(current);
}

pub fn tick(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        ipc_client.trace(25, current.frontend_instance_id, current.frontend_generation);
        if (!current.native_dirty and !current.client.hasPending()) return;
        const native_changed = current.native_dirty;
        current.native_dirty = false;
        var batch: host_frame_batch.Batch = .{};
        if (native_changed) batch.requestRender();
        ipc_client.trace(22, current.frontend_instance_id, current.frontend_generation);
        bindActiveManagedWindow(current, app);
        while (batch.canPop()) {
            var event = current.client.pop() orelse break;
            defer event.deinit(current.allocator);
            switch (event) {
                .request_failed => |value| {
                    if (std.mem.startsWith(u8, value.request_id, settings.tmux_preview_prefix)) {
                        current.settings_panel.finishTmuxPreview(value.request_id, null);
                        continue;
                    }
                    var handled = current.codex_window.requestFailed(value.request_id, value.message);
                    if(current.backend_page)|page|handled=page.requestFailed(value.request_id,value.message) or handled;
                    for (current.controllers.items) |controller| if (controller.workspace_manager) |manager| { handled = manager.transfer.requestFailed(value.request_id,value.message) or handled; };
                    handled = current.connector_window.requestFailed(value.request_id, value.message) or handled;
                    for (current.controllers.items) |controller| {
                        controller.columbusFailed(value.request_id);
                        if (controller.connections) |connections| handled = connections.requestFailed(value.request_id, value.message) or handled;
                    }
                    if (current.pending_control_effects.fetchRemove(value.request_id)) |pending| {
                        handled = true;
                        releaseCreationReservation(current, pending.value);
                        presentRejectedControlEffect(current, pending.value, value.message, null);
                        current.allocator.free(pending.key);
                        if (pending.value.selection_json) |json| current.allocator.free(json);
                    }
                    inline for (.{ .{ "control_refresh_request_id", "control_refresh" }, .{ "resources_refresh_request_id", "resources_refresh" } }) |pair| {
                        if (@field(current, pair[0])) |id| if (std.mem.eql(u8, id, value.request_id)) {
                            handled = true;
                            current.allocator.free(id); @field(current, pair[0]) = null; @field(current, pair[1]).failed();
                        };
                    }
                    if (current.columbus_prompt_request) |id| if (std.mem.eql(u8,id,value.request_id)) {
                        failColumbusPrompt(current,value.message);
                        continue;
                    };
                    if (std.mem.eql(u8,value.api,"settings_v1")) current.settings_panel.edit_lease.failed(value.request_id);
                    if (!value.cancelled) {
                        if (std.mem.eql(u8, value.api, "settings_v1")) {
                            current.settings_panel.showError(value.message); handled = true;
                        } else if (std.mem.eql(u8, value.api, "resources_v1")) {
                            current.resources_panel.showError(value.message); handled = true;
                        }
                    }
                    if (!handled and !value.cancelled) current.controller_model.setLocalError(value.message);
                    batch.requestRender();
                },
                .connecting => |value| {
                    if (current.lgp) |lgp| lgp.disconnected(value.generation);
                    backendBecameUnavailable(current, .connecting);
                    current.controller_model.connection = .connecting;
                },
                .unavailable => |value| {
                    if (current.lgp) |lgp| lgp.disconnected(value.generation);
                    current.controller_model.setLocalError(value.message);
                    if(current.backend_page)|page|if(page.waiting_registration){page.problem(value.message);backendWindowsSensitive(current,true);};
                    backendBecameUnavailable(current, .unavailable);
                    current.renderControllers();
                },
                .backend_completed => |bytes| {
                    if(current.backend_page)|page|page.receiveBackend(bytes);
                    const result=std.json.parseFromSlice(struct{request_id:[]const u8,@"error":?[]const u8=null},current.allocator,bytes,.{.ignore_unknown_fields=true}) catch null;
                    if(result)|v|{defer v.deinit();if(std.mem.eql(u8,v.value.request_id,"client-preferences"))if(v.value.@"error")|message|current.controller_model.setLocalError(message);}
                },
                .ready => |value| {
                    current.client.syncBackendSocket() catch {};
                    if(current.lgp)|lgp|lgp.dictate.backendReady();
                    if (current.attention_engine.dispatch(current.allocator, .{ .type = "reconnect" })) |output| output.deinit() else |_| {}
                    batch.observedFrame();
                    handleHostFrame(current, value.generation, value.frame, &batch);
                },
                .frame => |value| {
                    if (current.backend_state != .ready) continue;
                    batch.observedFrame();
                    if (current.lgp) |lgp| {
                        if (lgp.hostFrame(value.generation, value.payload)) continue;
                    }
                    handleHostFrame(current, value.generation, value.payload, &batch);
                },
                .session_completed => |response| {
                    if (current.lgp) |lgp| lgp.sessionCompleted(response);
                },
                .native_state_completed => |response| {
                    current.client.syncBackendSocket() catch {};
                    const owner = if (current.executor.pending_lifecycle) |pending| pending.owner else current.activeExecutor();
                    const failed_window = if (current.workspace_font_save != null)
                        null
                    else if (owner) |executor| executor.managed_window else null;
                    var edit_failed = false;
                    const changed = current.executor.applyNativeStateResponse(response) catch |err| failed: {
                        edit_failed = true;
                        std.log.warn("Polar Station native persistence completion failed: {s}", .{@errorName(err)});
                        // A failed admitted save cancels Quit as well as the
                        // mutation. Do not hide it behind a later successful flush.
                        current.quitting = false;
                        current.controller_model.setLocalError(@errorName(err));
                        if (failed_window) |window| {
                            const parsed = std.json.parseFromSlice(struct { @"error": ?[]const u8 = null }, current.allocator, response, .{ .ignore_unknown_fields = true }) catch break :failed true;
                            defer parsed.deinit();
                            showNativeError(current, window, "Workspace", parsed.value.@"error" orelse @errorName(err));
                        }
                        break :failed true;
                    };
                    completePendingRelay(current, edit_failed);
                    if (current.pending_resume) |pending| {
                        if (pending.revision == current.executor.acknowledged_revision) {
                            current.pending_resume = null;
                            if (controllerById(current, pending.controller)) |controller| {
                                if (controller.editor_submission == pending.token and controller.session_create_window != null) {
                                    if (edit_failed) controller.sessionCreateRejected("The original Tab could not be saved.")
                                    else controller.sessionCreateAccepted();
                                }
                            }
                        }
                    }
                    if(current.backend_page)|page|{
                        const saved=std.json.parseFromSlice(struct{revision:u64,@"error":?[]const u8=null},current.allocator,response,.{.ignore_unknown_fields=true}) catch null;
                        if(saved)|v|{defer v.deinit();page.saved(v.value.revision,v.value.@"error"!=null);}
                    }
                    for (current.controllers.items) |controller| if (controller.workspace_manager) |manager| {
                        manager.importReceipt(response);
                    };
                    completeWorkspaceFontSave(current, response);
                    current.publishTabLayout();
                    for (current.controllers.items) |controller| refreshWorkspaceFont(controller);
                    current.initializeWindowRestoration();
                    // Window callbacks during a lifecycle save cannot write a
                    // competing snapshot. Recompute from live windows once the
                    // transaction finishes instead of dropping that update.
                    if (!edit_failed) current.rememberOpenWindows();
                    finishQuitIfDrained(current);
                    if (changed) batch.requestRender();
                },
                .content_completed => |response| {
                    current.activeExecutor().applyContentResponse(response) catch |err| {
                        std.log.warn("Polar Station ignored content response: {s}", .{@errorName(err)});
                    };
                    for (current.window_executors.items) |executor| {
                        if (executor == current.activeExecutor()) continue;
                        executor.applyContentResponse(response) catch {};
                    }
                    if (current.activeExecutor() != &current.executor) current.executor.applyContentResponse(response) catch {};
                    if (current.lgp) |lgp| lgp.terminalViewsChanged();
                    completeSessionShow(current);
                    // Focus, retirement and recovery remain Pane-local. Their
                    // accepted status does not change the Workspace View.
                },
            }
        }
        if (batch.takeSessionProjection()) {
            closeCompletedCodexPanes(current, &current.executor);
            for (current.window_executors.items) |executor| closeCompletedCodexPanes(current, executor);
            current.controller_model.applySessionRuntime(
                &current.session_cache,
            );
            batch.requestRender();
        }
        if (current.syncWindowSelections()) batch.requestRender();
        if (batch.takeRender()) current.renderControllers();
        // A native focus event also matters when selection was already adopted
        // or a composer mounted after that observation. Reuse the idempotent
        // input selection path after mounting; catalog mutation is not its gate.
        if (native_changed) current.activeExecutor().activateSelectedConversation();
        if (current.client.hasPending()) current.app.wakeup();
        syncFocusCycleActions(current);
    }
}

fn closeCompletedCodexPanes(current: *State, executor: *presentation_executor.Executor) void {
    // remove_pane replaces the workspace snapshot. Never retain borrowed
    // identifiers across the commit or remove a rebound or foreign terminal.
    while (executor.nativeWorkspaceSnapshot()) |snapshot| {
        const id = find: {
            for (snapshot.tabs) |tab| {
                for (tab.panes) |pane| {
                    if (pane.isTerminal() and pane.source == null and
                        current.session_cache.shouldCloseCodexPane(pane.execution_target_id, pane.tmux_session_id))
                        break :find current.allocator.dupe(u8, pane.id) catch return;
                }
            }
            return;
        };
        defer current.allocator.free(id);
        _ = executor.applyNativeWorkspaceAction(.{ .remove_pane = .{ .pane_id = id } }) catch |err| {
            std.log.warn("Could not close completed Codex view: {s}", .{@errorName(err)});
            return;
        };
        const updated = executor.nativeWorkspaceSnapshot() orelse return;
        if (updated.pane(id) != null) return;
    }
}

fn submitNativeState(context: ?*anyopaque, request: []const u8) !void {
    const client: *ipc_client.Client = @ptrCast(@alignCast(context orelse return error.NotStarted));
    try client.nativeStateJson(request);
}

fn submitPaneContent(context: ?*anyopaque, socket_path: []const u8, request: []const u8) !void {
    const client: *ipc_client.Client = @ptrCast(@alignCast(context orelse return error.ContentWorkerUnavailable));
    try client.sendContentJson(socket_path, request);
}

fn diagnosticsHooks(current: *State) native_hooks.Hooks {
    return .{ .context = current, .host_socket = selectedBackendSocket, .on_created = diagnosticsCreated, .on_retired = diagnosticsRetired,
        .on_selected = diagnosticsSelected, .on_activated = diagnosticsActivated,
        .on_deselected = diagnosticsDeselected, .on_seed_file = diagnosticsSeedFile, .on_non_input = diagnosticsNonInput };
}

fn diagnosticsCreated(context: ?*anyopaque, pane: []const u8, window: []const u8, host: *Window, content: StationContent, display: *DisplaySurface) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (content.kind == .file_browser) {
        const browser = file_browser.Pane.create(current.allocator, host.as(gtk.Window), sendFileBrowser, current, content.location) catch return;
        const id = current.allocator.dupe(u8, pane) catch { browser.destroy(); return; };
        current.file_browsers.put(current.allocator, id, .{ .pane = browser, .display = display }) catch {
            current.allocator.free(id);
            browser.destroy();
            return;
        };
        const click = gtk.GestureClick.new();
        click.as(gtk.GestureSingle).setButton(1);
        click.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.GestureClick.signals.pressed.connect(click, *file_browser.Pane, fileBrowserPressed, browser, .{});
        browser.root.as(gtk.Widget).addController(click.as(gtk.EventController));
        display.surface.stationSetExternalWidget(browser.root.as(gtk.Widget));
        browser.start();
        return;
    }
    if (content.kind == .settings_pane) {
        const open = gtk.Button.newWithLabel("Open Layout");
        _ = gtk.Button.signals.clicked.connect(open, *Window, openLegacyLayout, host, .{});
        display.surface.stationSetExternalWidget(open.as(gtk.Widget));
        return;
    }
    if(content.kind == .unavailable) {
        const transfer=@import("workspace_transfer_window.zig");
        const view=transfer.local(current.allocator,.{.action="reference_view",.reference=content.reference}) catch return;defer view.deinit();
        var detail:std.ArrayList(u8)=.empty;defer detail.deinit(current.allocator);
        const details=transfer.field(view.value,"details");
        if(details==.array)for(details.array.items)|item|if(item==.string){detail.appendSlice(current.allocator,"\n") catch return;detail.appendSlice(current.allocator,item.string) catch return;};
        const text=std.fmt.allocPrintSentinel(current.allocator,"{s}\n\n{s}\n{s}",.{transfer.string(view.value,"title"),transfer.string(view.value,"message"),detail.items},0) catch return;defer current.allocator.free(text);
        const label=gtk.Label.new(text);label.setWrap(1);label.setSelectable(1);display.surface.stationSetExternalWidget(label.as(gtk.Widget));return;
    }
    if(content.kind == .tool_setup) {
        var copy=@import("tool_setup_surface.zig").loadCopy(current.allocator) catch return;
        defer copy.deinit();
        const text=std.fmt.allocPrintSentinel(current.allocator,"{s}\n\n{s}",.{copy.value.restored_title,copy.value.restored_detail},0) catch return;
        defer current.allocator.free(text);
        const label=gtk.Label.new(text);label.setWrap(1);label.setSelectable(1);
        display.surface.stationSetExternalWidget(label.as(gtk.Widget));return;
    }
    if (current.lgp) |lgp| lgp.hooks().created(pane, window, host, content, display);
    if (content.kind == .settings_text) {
        const editor = current.prompt_editor orelse return;
        if (!std.mem.eql(u8, content.field, "columbus_review")) _ = current.settings_panel.voicePanel();
        if (current.prompt_pane) |old| {
            if(old.display != display) old.display.surface.stationRetireExternalWidget();
            current.allocator.free(old.id);current.allocator.free(old.field);
        }
        current.prompt_pane = .{ .id=current.allocator.dupe(u8,pane) catch return, .field=current.allocator.dupe(u8,content.field) catch return, .display=display, .host=host };
        if(editor.field==null or !std.mem.eql(u8,editor.field.?,content.field)) editor.input(.{ .type="edit", .field=content.field });
        // Restoration changes the shared presentation once, without creating another Pane.
        if(!editor.expanded) editor.input(.{ .type="expand" });
        if (editor.borrowEditor()) |widget| display.surface.stationSetExternalWidget(widget);
        return;
    }
    if (content.kind != .local_diagnostics and content.kind != .remote_hosts) return;
    const entry = current.allocator.create(DiagnosticsEntry) catch return;
    const owned_pane = current.allocator.dupe(u8, pane) catch { current.allocator.destroy(entry); return; };
    entry.* = .{ .owner = current, .pane = owned_pane, .display = display, .host = host };
    const page = diagnostics_page.Page.create(current.allocator,
        if (content.kind == .local_diagnostics) .local else .remote,
        entry, diagnosticsAction, diagnosticsRefresh) catch {
        current.allocator.free(owned_pane); current.allocator.destroy(entry); return;
    };
    entry.page = page;
    page.on_editor_close = diagnosticsCloseEditor;
    page.on_unmap = diagnosticsUnmapped;
    current.diagnostics.put(current.allocator, owned_pane, entry) catch {
        page.deinit(); current.allocator.free(owned_pane); current.allocator.destroy(entry); return;
    };
    display.surface.stationSetExternalWidget(page.widget());
    _ = current.settings_panel.voicePanel();
    renderDiagnostics(current);
    refreshDiagnostics(current);
}

fn diagnosticsRetired(context: ?*anyopaque, pane: []const u8, display: *DisplaySurface) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.file_browsers.get(pane)) |entry| if (entry.display == display) {
        if (current.lgp) |lgp| lgp.input(.{ .type = "close", .pane_id = pane });
        if (current.file_browsers.fetchRemove(pane)) |removed| current.allocator.free(removed.key);
        display.surface.stationRetireExternalWidget();
        entry.pane.destroy();
        return;
    };
    if (current.prompt_pane) |entry| if (entry.display == display) {
        current.prompt_pane=null;
        display.surface.stationRetireExternalWidget();
        current.allocator.free(entry.id);current.allocator.free(entry.field);
        if (current.prompt_editor) |editor| editor.returned();
    };
    if (current.diagnostics.get(pane)) |entry| if (entry.display == display) {
        if (current.pending_diagnostic_editor) |pending| {
            if (pending.selection.entry == entry) clearPendingDiagnosticEditor(current);
        }
        for (std.enums.values(DiagnosticEditorKind)) |kind| {
            if (current.diagnostic_editors.get(kind)) |attachment| {
                if (attachment.page == entry.page) detachDiagnosticEditor(current, kind, false);
            }
        }
        if (current.diagnostic_trial) |trial| {
            if (trial.page == entry.page) clearDiagnosticTrial(current);
        }
        _ = current.diagnostics.remove(pane);
        display.surface.stationRetireExternalWidget();
        if (entry.page) |page| page.deinit();
        current.allocator.free(entry.pane);
        current.allocator.destroy(entry);
    };
    if (current.lgp) |lgp| lgp.hooks().retired(pane, display);
}

fn diagnosticsSelected(context: ?*anyopaque, pane: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.lgp) |lgp| lgp.hooks().selected(pane);
}
fn diagnosticsActivated(context: ?*anyopaque, pane: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.prompt_pane) |entry| if (std.mem.eql(u8,entry.id,pane)) {
        if (current.prompt_editor) |editor| editor.focus();
        return;
    };
    if (current.lgp) |lgp| lgp.hooks().activated(pane);
}
fn diagnosticsDeselected(context: ?*anyopaque, host: *Window, pane: []const u8, target: []const u8, session: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.lgp) |lgp| lgp.hooks().deselected(host, pane, target, session);
}
// A legacy layout may request input before the restored terminal is observable.
// Retry only the still selected, unresolved terminal on its ready edge.
pub fn refreshRestoredInput(window: *Window, pane: []const u8) void {
    const current = if (state) |*value| value else return;
    const lgp = current.lgp orelse return;
    const bar = lgp.ensureWindow(window) catch return;
    if (!std.mem.eql(u8, bar.pane_id orelse return, pane)) return;
    const meta = (bar.metadata orelse return).value;
    if (!lgp_workspace.boolean(meta, "can_refresh")) return;
    const policy = lgp_workspace.field(meta, "bar") orelse return;
    if (!std.mem.eql(u8, lgp_workspace.string(policy, "mode") orelse return, "terminal")) return;
    lgp.input(.{ .type = "refresh_input", .lease = lgp_workspace.field(meta, "generic_lease") orelse return });
}

fn diagnosticsSeedFile(context: ?*anyopaque, host: *Window, pane: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.lgp) |lgp| lgp.hooks().seedFile(host, pane);
}
fn diagnosticsNonInput(context: ?*anyopaque, host: *Window, pane: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.lgp) |lgp| lgp.hooks().nonInput(host, pane);
}

fn settingsPromptDialogParent(context:?*anyopaque) ?*gtk.Window {
    const current:*State=@ptrCast(@alignCast(context orelse return null));
    return if(activeGhosttyWindow(current.app)) |window| window.as(gtk.Window) else null;
}
pub fn settingsPromptInWindow(window:?*Window) bool {
    const current=if(state)|*value|value else return false;
    const editor=current.prompt_editor orelse return false;
    if(!editor.expanded or !editor.requires_close) return false;
    return if(current.prompt_pane) |pane| pane.host==window else false;
}
pub fn settingsPromptRemoved(window:?*Window,candidate:@import("workspace_rendering.zig").Snapshot) bool {
    if(!settingsPromptInWindow(window)) return false;
    const current=&state.?;const entry=current.prompt_pane orelse return false;
    for(candidate.tabs) |tab| for(tab.panes) |pane| if(std.mem.eql(u8,pane.id,entry.id)) return false;
    return true;
}
pub fn settingsPromptPersistenceFailed(message:[]const u8) void {
    if(state) |*current| {current.controller_model.setLocalError(message);current.renderControllers();}
}
pub fn confirmSettingsPromptRetirement(executor:*presentation_executor.Executor) void {
    if(executor.pendingSetupCloseRequired()) {
        @import("tool_setup_surface.zig").confirmClose(executor.pendingCloseParent(),executor,setupLifecycleCloseCompleted);return;
    }
    setupLifecycleCloseCompleted(executor,true);
}
fn setupLifecycleCloseCompleted(context:?*anyopaque,accepted:bool) void {
    const executor:*presentation_executor.Executor=@ptrCast(@alignCast(context orelse return));
    if(!accepted) {executor.resolveEditorRetirement(false);return;}
    if(!executor.pendingPromptCloseRequired()) {executor.resolveEditorRetirement(true);return;}
    const current=if(state)|*value|value else {executor.resolveEditorRetirement(false);return;};
    const editor=current.prompt_editor orelse {executor.resolveEditorRetirement(false);return;};
    if(!editor.confirmClose(executor,settingsPromptRetirementCompleted)) executor.resolveEditorRetirement(false);
}
fn settingsPromptRetirementCompleted(context:?*anyopaque,accepted:bool) void {
    const executor:*presentation_executor.Executor=@ptrCast(@alignCast(context orelse return));
    executor.resolveEditorRetirement(accepted);
}
fn promptWindowCloseCompleted(context:?*anyopaque,accepted:bool) void {
    const window:*Window=@ptrCast(@alignCast(context orelse return));
    defer window.as(gobject.Object).unref();
    if(accepted) _=closeManagedWindow(window);
}
fn promptQuitCompleted(_: ?*anyopaque,accepted:bool) void {
    if(!accepted) return;
    const current=if(state)|*value|value else return;
    beginSetupQuitConfirmation(current);
}

fn expandSettingsPrompt(context: ?*anyopaque, field_name: []const u8) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if (current.prompt_pane) |entry| if(std.mem.eql(u8,entry.field,field_name)) {
        if(current.prompt_editor) |editor| editor.focus();
        return;
    };
    const executor = if(current.prompt_pane) |entry| current.executorForWindow(entry.host) orelse current.activeExecutor() else current.activeExecutor();
    const replacement: ?[]const u8 = if(current.prompt_pane) |entry| entry.id else null;
    executor.openContent(.{ .kind=.settings_text, .field=field_name },replacement) catch |err| {
        current.controller_model.setLocalError(@errorName(err)); return;
    };
    current.native_dirty=true;current.app.wakeup();
}
fn returnSettingsPrompt(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    openSettingsRoute(current,.{.page="voice", .section="instructions"});
    closeSettingsPrompt(context);
}
fn closeSettingsPrompt(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    const entry=current.prompt_pane orelse return;
    if(current.prompt_editor) |editor| editor.captureSelection();
    const executor=current.executorForWindow(entry.host) orelse return;
    const id=current.allocator.dupe(u8,entry.id) catch return;defer current.allocator.free(id);
    _=executor.applyNativeWorkspaceAction(.{.remove_pane=.{.pane_id=id}}) catch |err| {
        current.controller_model.setLocalError(@errorName(err));return;
    };
    current.native_dirty=true;current.app.wakeup();
}

fn renderDiagnostics(current: *State) void {
    if (current.diagnostics.count() == 0) return;
    var targets: std.ArrayListUnmanaged([]const u8) = .empty;
    defer targets.deinit(current.allocator);
    var local = false;
    var pages = current.diagnostics.valueIterator();
    while (pages.next()) |entry| {
        const page = entry.*.page orelse continue;
        if (page.widget().getParent() == null) continue;
        if (page.kind == .local) local = true;
        targets.append(current.allocator, page.inspectionTarget() orelse continue) catch return;
    }
    const projection = current.controller_model.projection();
    dispatchDiagnostics(current, .{ .type = "facts", .generation = current.client.currentGeneration(), .facts = .{
        .host = switch (current.backend_state) { .ready => "connected", .unavailable => "offline", else => "unknown" },
        .connections = if (projection) |p| @as(?controller_model.Connections, p.connections) else null,
        .inspection_targets = targets.items,
        .inspection_supported = if (projection) |p| @as(?bool, p.target_tools_inspection) else null,
        .voice = if (if (local) current.settings_panel.voice else null) |voice| .{
            .microphone = "not_required",
            .external_input_requested = true,
            .external_input_permission = voiceExternalAccess(),
            .setup_trial_verified = voice.setup_trial_verified,
            .direct_asr = voice.direct_asr,
            .account_signed_in = voice.account_connected,
            .input_name = if (voice.device_names.getString(voice.devices.getSelected())) |name| @as(?[]const u8, std.mem.span(name)) else null,
            .account_checking = voice.checking_account,
            .account_error = voice.account_error,
            .service_available = voice.service_available,
            .input_device = if (voice.input_available) |available| @as(?[]const u8, if (available) "available" else "missing") else null,
        } else null,
    }});

}

fn refreshHostClicked(_: *gtk.Button, entry: *DiagnosticsEntry) callconv(.c) void {
    diagnosticsRefresh(entry);
}
fn diagnosticsRefresh(context: ?*anyopaque) void {
    const entry: *DiagnosticsEntry = @ptrCast(@alignCast(context orelse return));
    const page = entry.page orelse return;
    const target = page.inspectionTarget() orelse return;
    dispatchDiagnostics(entry.owner, .{ .type = "refresh_target", .target = target });
}
fn diagnosticsReturnToEditor(context: ?*anyopaque) void {
    const entry: *DiagnosticsEntry = @ptrCast(@alignCast(context orelse return));
    const controller = ensureWindowController(entry.owner, entry.host) orelse return;
    if (!controller.editor_behind_diagnostics or !controller.editor_open) return;
    controller.editor_behind_diagnostics = false;
    controller.editorInput(.{ .type = "returned_from_diagnostics" });
    controller.presentEditorAfterSetup();
}
fn refreshDiagnostics(current: *State) void { dispatchDiagnostics(current, .{ .type = "refresh" }); }
pub fn dictatePlaybackControls() ?*gtk.MediaControls {
    const current = if (state) |*value| value else return null;
    const voice = current.settings_panel.voicePanel() orelse return null;
    return voice.playback_controls;
}
pub fn listenToDictate(id: []const u8) void {
    const current = if (state) |*value| value else return;
    if (current.settings_panel.voicePanel()) |voice| voice.listenToRecording(id);
}
fn diagnosticsAction(context: ?*anyopaque, group: []const u8, row: []const u8, bytes: []const u8) void {
    const entry: *DiagnosticsEntry = @ptrCast(@alignCast(context orelse return));
    if (std.mem.startsWith(u8,bytes,"listen:")) { listenToDictate(bytes["listen:".len..]); return; }
    if (std.mem.eql(u8, bytes, "recheck_voice_account")) {
        if (entry.owner.settings_panel.voicePanel()) |voice| voice.recheckAccount();
        return;
    }
    const action = std.json.parseFromSlice(std.json.Value, entry.owner.allocator, bytes, .{}) catch return;
    defer action.deinit();
    const controller = ensureWindowController(entry.owner, entry.host) orelse return;
    dispatchDiagnosticsFromSelection(entry.owner, .{ .type = "action", .action = action.value },
        controller.controller_id, .{ .entry = entry, .group = group, .row = row });
}
fn dispatchDiagnostics(current: *State, input: anytype) void { dispatchDiagnosticsFrom(current, input, 0); }
fn dispatchDiagnosticsFrom(current: *State, input: anytype, controller_id: u64) void {
    dispatchDiagnosticsFromSelection(current, input, controller_id, null);
}
fn dispatchDiagnosticsFromSelection(current: *State, input: anytype, controller_id: u64, selection: ?DiagnosticSelection) void {
    var output = current.diagnostics_engine.dispatch(current.allocator, input) catch return;
    defer output.deinit();
    const bytes = std.json.Stringify.valueAlloc(current.allocator, output.value.projection, .{}) catch return;
    defer current.allocator.free(bytes);
    var pages = current.diagnostics.valueIterator();
    while (pages.next()) |entry| if (entry.*.page) |page| {
        page.update(bytes, output.value.busy) catch {};
        page.setMessage(output.value.message);
    };
    for (output.value.effects) |effect| {
        if (std.mem.eql(u8, effect.type, "read")) {
            sendDiagnosticsRead(current, controller_id, effect.token, effect.request orelse continue);
        } else if (std.mem.eql(u8,effect.type,"setup_result")) {
                toolSetupResult(controller_id,effect.status orelse continue);
            } else if(std.mem.eql(u8,effect.type,"launch_setup")) {
            launchToolSetup(.{.controller_id=controller_id,.token=effect.token,.kind=.diagnostics},effect.setup orelse continue,effect.replace_setup_id);
        } else if(std.mem.eql(u8,effect.type,"focus_setup")) {
            focusToolSetup(controller_id,effect.setup_id orelse continue);
        } else if (effect.action) |action| {
            if (selection) |origin| diagnosticsPresent(current, origin, action);
        }
    }
}
fn sendDiagnosticsRead(current: *State, controller_id:u64, token: u64, request: control_center_intent.EditorRequest) void {
    const projection = current.controller_model.projection() orelse {
        diagnosticsComplete(current, controller_id, token, null, "Station Host is unavailable."); return;
    };
    const id = nextRequestId(current) orelse return;
    const payload = control_center_intent.encodeAction(current.allocator, id, current.frontend_instance_id,
        projection.control_revision, .{ .session_editor = .{ .request = request, .generation = token } }) catch {
        current.allocator.free(id); return;
    };
    defer current.allocator.free(payload);
    current.pending_control_effects.put(current.allocator, id, .{ .kind = .diagnostics, .controller_id = controller_id, .end_token = token }) catch {
        current.allocator.free(id); diagnosticsComplete(current, controller_id, token, null, "Cannot track setup result."); return;
    };
    current.client.sendJson(payload) catch {
        _ = current.pending_control_effects.remove(id); current.allocator.free(id);
        diagnosticsComplete(current, controller_id, token, null, "Station Host did not accept the setup request.");
    };
}
pub fn launchToolSetup(source:@import("tool_setup_surface.zig").Source,setup:@import("tool_setup_surface.zig").Launch,replace_setup_id:?[]const u8) void {
    const current=if(state) |*value| value else return;
    if(source.controller_id == 0 or controllerById(current,source.controller_id) == null) {
        toolSetupStarted(source,"The originating workspace is unavailable.");return;
    }
    const executor=current.controllerExecutor(source.controller_id) orelse {
        toolSetupStarted(source,"The originating workspace is unavailable.");return;
    };
    executor.launchSetup(.{.setup=setup,.source=source,.replace_setup_id=replace_setup_id}) catch |err| {
        toolSetupStarted(source,@errorName(err));return;
    };
    if(executor.managed_window) |window| window.as(gtk.Window).present();
}
pub fn focusToolSetup(controller_id:u64,id:[]const u8) void {
    const current=if(state) |*value| value else return;
    if(controller_id==0) return;
    const executor=current.controllerExecutor(controller_id) orelse return;
    executor.focusSetup(id) catch {};
    if(executor.managed_window) |window| window.as(gtk.Window).present();
}
pub fn toolSetupResult(controller_id:u64,status:@import("tool_setup_surface.zig").Status) void {
    const current=if(state) |*value| value else return;
    const executor=current.controllerExecutor(controller_id) orelse return;
    executor.setupResult(status) catch |err| {
        current.controller_model.setLocalError(@errorName(err));return;
    };
    if(status.close) current.renderControllers();
}
pub fn retryToolSetup(source:@import("tool_setup_surface.zig").Source) void {
    const current=if(state) |*value| value else return;
    const controller=controllerById(current,source.controller_id) orelse return;
    const input=.{.type="retry_setup",.token=source.token};
    switch(source.kind) {
        .connections=>if(controller.connections) |panel| panel.retrySetup(source.token),
        .diagnostics=>dispatchDiagnosticsFrom(current,input,source.controller_id),
        .editor=>controller.editorInput(input),
    }
}
pub fn toolSetupStarted(source:@import("tool_setup_surface.zig").Source,failure:?[]const u8) void {
    const current=if(state) |*value| value else return;
    switch(source.kind) {
        .connections=>if(controllerById(current,source.controller_id)) |controller| { if(controller.connections) |panel| panel.setupStarted(source.token,failure); },
        .diagnostics=>dispatchDiagnosticsFrom(current,.{.type="setup_started",.token=source.token,.@"error"=failure},source.controller_id),
        .editor=>if(controllerById(current,source.controller_id)) |controller| {
            controller.editorInput(.{.type="setup_started",.token=source.token,.@"error"=failure});
            if(failure != null) controller.presentEditorAfterSetup();
        },
    }
}
pub fn toolSetupExited(source:@import("tool_setup_surface.zig").Source,code:?u32) void {
    const current=if(state) |*value| value else return;
    switch(source.kind) {
        .connections=>if(controllerById(current,source.controller_id)) |controller| { if(controller.connections) |panel| panel.setupExited(source.token,code); },
        .diagnostics=>dispatchDiagnosticsFrom(current,.{.type="setup_exited",.token=source.token,.exit_code=code},source.controller_id),
        .editor=>if(controllerById(current,source.controller_id)) |controller| {
            controller.editorInput(.{.type="setup_exited",.token=source.token,.exit_code=code});
            controller.presentEditorAfterSetup();
        },
    }
}
fn diagnosticsCloseEditor(context: ?*anyopaque, group: []const u8, row: []const u8) void {
    const entry: *DiagnosticsEntry = @ptrCast(@alignCast(context orelse return));
    for (std.enums.values(DiagnosticEditorKind)) |kind| {
        const attachment = entry.owner.diagnostic_editors.get(kind) orelse continue;
        if (attachment.page != entry.page or !std.mem.eql(u8, attachment.group, group) or !std.mem.eql(u8, attachment.row, row)) continue;
        if (kind == .connection) clearPendingDiagnosticEditor(entry.owner);
        if (attachment.lease) |lease| {
            if (lease.close_policy) |policy| {
                policy.close(policy.context);
                return;
            }
        }
        detachDiagnosticEditor(entry.owner, kind, true);
        return;
    }
}
fn diagnosticsUnmapped(context: ?*anyopaque) void {
    const entry: *DiagnosticsEntry = @ptrCast(@alignCast(context orelse return));
    const attachment = entry.owner.diagnostic_editors.get(.voice) orelse return;
    if (attachment.page != entry.page) return;
    const voice = entry.owner.settings_panel.voice orelse return;
    if (attachment.widget == voice.microphone_setup.as(gtk.Widget)) detachDiagnosticEditor(entry.owner, .voice, false);
}
fn diagnosticConnectionClosed(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    detachDiagnosticEditor(current, .connection, false);
    // Finish the old form's Save/Discard callback before rebinding its widgets.
    if (current.pending_diagnostic_editor != null and current.diagnostic_editor_idle == 0) {
        current.diagnostic_editor_idle = glib.idleAdd(openPendingDiagnosticEditor, current);
    }
}
fn openPendingDiagnosticEditor(raw: ?*anyopaque) callconv(.c) c_int {
    const current: *State = @ptrCast(@alignCast(raw orelse return 0));
    current.diagnostic_editor_idle = 0;
    const pending = current.pending_diagnostic_editor orelse return 0;
    current.pending_diagnostic_editor = null;
    defer pending.deinit(current.allocator);
    const selection = pending.selection;
    const page = selection.entry.page orelse return 0;
    if (page.widget().getMapped() != 0) {
        diagnosticsAction(selection.entry, selection.group, selection.row, pending.action);
    }
    return 0;
}
fn diagnosticEditorKept(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    clearPendingDiagnosticEditor(current);
}
fn clearPendingDiagnosticEditor(current: *State) void {
    if (current.diagnostic_editor_idle != 0) {
        _ = glib.Source.remove(current.diagnostic_editor_idle);
        current.diagnostic_editor_idle = 0;
    }
    if (current.pending_diagnostic_editor) |pending| pending.deinit(current.allocator);
    current.pending_diagnostic_editor = null;
}
fn deferDiagnosticEditor(current: *State, selection: DiagnosticSelection, action: std.json.Value) !void {
    const allocator = current.allocator;
    const group = try allocator.dupe(u8, selection.group);
    errdefer allocator.free(group);
    const row = try allocator.dupe(u8, selection.row);
    errdefer allocator.free(row);
    const bytes = try std.json.Stringify.valueAlloc(allocator, action, .{});
    clearPendingDiagnosticEditor(current);
    current.pending_diagnostic_editor = .{
        .selection = .{ .entry = selection.entry, .group = group, .row = row },
        .action = bytes,
    };
}
fn detachDiagnosticEditor(current: *State, kind: DiagnosticEditorKind, discard_microphone: bool) void {
    const slot = current.diagnostic_editors.getPtr(kind);
    const attachment = slot.* orelse return;
    slot.* = null;
    attachment.page.detachEditor(attachment.widget);
    if (attachment.lease) |lease| lease.restore();
    current.allocator.free(attachment.group);
    current.allocator.free(attachment.row);
    if (current.settings_panel.voice) |voice| {
        if (attachment.widget == voice.microphone_setup.as(gtk.Widget)) {
            voice.cancelTests();
            if (discard_microphone) voice.discardMicrophone();
        }
    }
}
fn clearDiagnosticTrial(current: *State) void {
    const trial = current.diagnostic_trial orelse return;
    current.diagnostic_trial = null;
    if (current.lgp) |lgp| {
        if (lgp.dictate.editor == trial.result) lgp.dictate.cancel();
    }
    trial.page.detachEditor(trial.result.as(gtk.Widget));
}
pub fn diagnosticsDictateSucceeded(editor: *gtk.TextView) void {
    const current = if (state) |*value| value else return;
    const trial = current.diagnostic_trial orelse return;
    if (trial.result != editor) return;
    trial.result.getBuffer().setText("", 0);
    dispatchDiagnostics(current, .{ .type = "dictate_trial_succeeded" });
}

pub fn diagnosticsDictateProgress(editor: *gtk.TextView, phase: []const u8, failure: []const u8, retry_id: ?[]const u8) void {
    const current = if (state) |*value| value else return;
    const trial = if (current.diagnostic_trial) |*value| value else return;
    if (trial.result != editor) return;
    const next = std.meta.stringToEnum(@TypeOf(trial.phase), phase) orelse return;
    if (next == trial.phase and trial.has_saved_audio == (retry_id != null)) return;
    trial.has_saved_audio = retry_id != null;
    trial.phase = next;
    dispatchDiagnostics(current, .{ .type = "dictate_trial_progress", .phase = phase, .retry_id = retry_id, .@"error" = if (failure.len > 0) @as(?[]const u8, failure) else null });
}

fn diagnosticsPresent(current: *State, selection: DiagnosticSelection, action: std.json.Value) void {
    const field = @import("dictate.zig").string;
    const kind = field(action, "type");
    if (std.mem.eql(u8, kind, "manage_services")) {
        const controller = ensureWindowController(current, selection.entry.host) orelse return;
        if (!std.mem.eql(u8, field(action,"target_id"), "local")) {
            if (controller.connections) |panel| if (!@import("connections_window.zig").Panel.prepareHostNavigation(panel)) return;
        }
        controller.openSettings(.{ .page = "host_services", .target = field(action,"target_id"), .section = field(action,"section") });
        return;
    }
    if (std.mem.eql(u8, kind, "reconnect_host")) {
        current.client.retryNow() catch {};
        return;
    }
    if (std.mem.eql(u8, kind, "retry_dictate_trial")) {
        const id = field(action, "operation_id");
        if (current.diagnostic_trial) |trial| if (current.lgp) |lgp| {
            if (lgp.dictate.editor == trial.result and std.mem.eql(u8, field(lgp.dictate.panelValue(), "operation_id"), id)) {
                lgp.dictate.panelAction("retry_saved");
                return;
            }
        };
        dispatchDiagnostics(current, .{ .type = "dictate_trial_progress", .phase = "failed", .@"error" = "Start a new test to record again." });
        return;
    }
    const page = selection.entry.page orelse return;
    if (std.mem.eql(u8, kind, "try_dictate")) {
        clearDiagnosticTrial(current);
        const result = gtk.TextView.new();
        _ = result.as(gobject.Object).refSink();
        defer result.as(gobject.Object).unref();
        result.as(gtk.Widget).setSizeRequest(-1, 54);
        result.as(gtk.Widget).setVisible(0);
        result.setWrapMode(.word_char);
        page.setEditor(selection.group, selection.row, result.as(gtk.Widget), null) catch {
            dispatchDiagnostics(current, .{ .type = "dictate_trial_progress", .phase = "failed", .@"error" = "The test field is unavailable." });
            return;
        };
        current.diagnostic_trial = .{ .page = page, .result = result };
        const started = if (current.lgp) |lgp| lgp.dictate.startSetupTrial(result) else false;
        if (!started) diagnosticsDictateProgress(result, "failed", "Dictate is unavailable. Check audio input or finish the current recording.", null);
        return;
    }
    const editor_kind: DiagnosticEditorKind = if (std.mem.eql(u8, kind, "edit_voice_setup")) .voice
        else .connection;
    if (current.diagnostic_editors.get(editor_kind)) |attachment| {
        if (attachment.page == page and std.mem.eql(u8, attachment.group, selection.group) and std.mem.eql(u8, attachment.row, selection.row)) return;
        if (attachment.lease) |lease| if (lease.close_policy) |policy| {
            deferDiagnosticEditor(current, selection, action) catch return;
            policy.close(policy.context);
            return;
        };
        detachDiagnosticEditor(current, editor_kind, false);
    }
    if (editor_kind == .connection) clearPendingDiagnosticEditor(current);
    attachDiagnosticEditor(current, page, selection, editor_kind, action) catch |err| page.setMessage(@errorName(err));
}

fn attachDiagnosticEditor(current: *State, page: *diagnostics_page.Page, selection: DiagnosticSelection, editor_kind: DiagnosticEditorKind, action: std.json.Value) !void {
    const field = @import("dictate.zig").string;
    const kind = field(action, "type");
    const group = try current.allocator.dupe(u8, selection.group);
    errdefer current.allocator.free(group);
    const row = try current.allocator.dupe(u8, selection.row);
    errdefer current.allocator.free(row);
    var lease: ?@import("auxiliary_window.zig").ContentLease = null;
    errdefer if (lease) |value| value.restore();
    const microphone = std.mem.eql(u8, kind, "edit_voice_setup") and std.mem.eql(u8, field(action, "section"), "microphone");
    const widget = switch (editor_kind) {
        .voice => blk: {
            const voice = current.settings_panel.voicePanel() orelse return error.VoiceSettingsUnavailable;
            const section = field(action, "section");
            const box = if (std.mem.eql(u8, section, "account")) voice.account_setup
                else if (microphone) voice.microphone_setup
                else if (std.mem.eql(u8, section, "service")) voice.service_setup
                else return error.UnknownVoiceSetupSection;
            break :blk box.as(gtk.Widget);
        },
        .connection => blk: {
            const controller = ensureWindowController(current, selection.entry.host) orelse return error.WorkspaceUnavailable;
            const destination = if (std.mem.eql(u8, kind, "edit_codex_endpoint")) "codex"
                else if (std.mem.eql(u8, kind, "edit_polar_connection")) "polar"
                else if (std.mem.eql(u8, kind, "add_machine_connection")) "add_machine"
                else "connection";
            const object_id = field(action, if (std.mem.eql(u8, destination, "codex")) "endpoint_id" else "connection_id");
            lease = controller.embedConnections(field(action, "target_id"), destination, object_id);
            break :blk (lease orelse return error.ConnectionEditorUnavailable).widget;
        },
    };
    try page.setEditor(group, row, widget, if (microphone) "Cancel" else "Close details");
    current.diagnostic_editors.getPtr(editor_kind).* = .{ .page = page, .widget = widget, .lease = lease, .group = group, .row = row };
    if (lease) |value| {
        const host = &current.diagnostic_host;
        host.context = current;
        value.bind(host);
    }
}

fn diagnosticsComplete(current: *State, controller_id:u64, token: u64, payload: ?[]const u8, failure: ?[]const u8) void {
    if (payload) |bytes| {
        const parsed = std.json.parseFromSlice(std.json.Value, current.allocator, bytes, .{}) catch {
            diagnosticsComplete(current, controller_id, token, null, "Invalid setup response."); return;
        };
        defer parsed.deinit();
        const response = @import("dictate.zig").field(parsed.value, "response");
        const result = @import("dictate.zig").field(@import("dictate.zig").field(response, "result"), "result");
        dispatchDiagnosticsFrom(current, .{ .type = "complete", .token = token, .result = result },controller_id);
    } else { dispatchDiagnosticsFrom(current, .{ .type = "complete", .token = token, .@"error" = failure orelse "Setup result is unconfirmed." },controller_id); }
}

/// Control Center visibility changes only on explicit user activation.
pub fn toggleControlCenter(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        const host_window = activeGhosttyWindow(app) orelse return;
        const executor = current.ensureWindowExecutor(host_window) catch return;
        executor.setManagedWindow(host_window);
        const controller = ensureWindowController(current, host_window) orelse return;
        applyControllerSettings(current, controller);
        controller.render();
        controller.toggle();
    }
}

fn windowController(current: *State, host_window: *Window) ?*controller_pane.Controller {
    for (current.controllers.items) |controller| {
        if (controller.isHostedBy(host_window)) return controller;
    }
    return null;
}

fn ensureWindowController(current: *State, host_window: *Window) ?*controller_pane.Controller {
    current.pruneOrphanedControllers();
    if (windowController(current, host_window)) |controller| return controller;
    const executor = current.ensureWindowExecutor(host_window) catch return null;
    const controller = controller_pane.Controller.create(
        current.allocator, current.app, host_window, &current.controller_model,
        &current.inbox_model, executor, controllerAction, controllerPaneDrop,
        current, nextControllerId(current),
    ) catch return null;
    if (current.controller_model.projection()) |projection| controller.settings_page.observeAgents(projection);
    controller.settings_open = settingsPageOpened;
    controller.workspace_layout_changed = workspaceLayoutChanged;
    controller.codex_send = sendCodexPayload; controller.codex_context = current;
    current.controllers.append(current.allocator, controller) catch {
        controller.deinit();
        return null;
    };
    notifySshStartup(current);
    return controller;
}

// All workspace windows share one backend registration. The Host decides
// if any keys need user interaction, including after a Host restart.
fn notifySshStartup(current: *State) void {
    if (current.ssh_startup_notified or current.backend_state != .ready or
        current.controller_model.projection() == null) return;
    const window = activeGhosttyWindow(current.app) orelse return;
    if (window.as(gtk.Window).isActive() == 0) return;
    const controller = windowController(current, window) orelse return;
    current.ssh_startup_notified = true;
    sendControllerRequest(current, controller.controller_id, .{ .session_editor = .{
        .request = .{ .type = "begin_ssh_startup" },
        .generation = 0,
    } });
}

fn resourceEditorProjection(context:?*anyopaque) ?*const resources.Projection {
    const current:*State=@ptrCast(@alignCast(context orelse return null));
    return current.resources_model.projection();
}

fn settingsPageOpened(context: ?*anyopaque, controller: *controller_pane.Controller, page: *@import("settings_navigation.zig").Page, route: std.json.Value) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    @import("settings_navigation.zig").mountDestination(page, route, current, controller, .{
        .backend = mountSettingsBackend,
        .diagnostics = mountSettingsDiagnostics,
        .requestResources = requestResourcesProjection,
        .refreshFont = refreshWorkspaceFont,
        .saveFont = saveWorkspaceFont,
    });
}

fn mountSettingsBackend(current: *State, controller: *controller_pane.Controller, page: *@import("settings_navigation.zig").Page) void {
    const path = ipc_client.resolveSocketPath(current.allocator) catch return;
    defer current.allocator.free(path);
    @import("host_lifetime.zig").mount(page, std.mem.eql(u8,path,current.client.socket_path), controller, advancedBackend);
}
fn advancedBackend(_: *gtk.Button, controller:*controller_pane.Controller) callconv(.c) void {
    const current = if (state) |*s| s else return;
    if(current.backend_page==null)current.backend_page=@import("backend_window.zig").Page.create(current.allocator,current,backendAction) catch return;
    current.backend_page.?.present(controller.host_window.as(gtk.Window),current.client.socket_path);
}

fn mountSettingsDiagnostics(current: *State, controller: *controller_pane.Controller, page: *@import("settings_navigation.zig").Page, route: std.json.Value) void {
    const field = @import("dictate.zig").string;
    const has_host_header = std.mem.eql(u8, field(route, "page"), "remote_host");
    const remote = has_host_header or (if (route == .object) if (route.object.get("remote")) |value| value == .bool and value.bool else false else false);
    const key=std.fmt.allocPrint(current.allocator,"settings:{d}:{s}",.{controller.controller_id,if(remote) "remote" else "local"}) catch return;
    defer current.allocator.free(key);
    var entry=current.diagnostics.get(key);
    if(entry==null) {
        const value=current.allocator.create(DiagnosticsEntry) catch return;
        const owned=current.allocator.dupe(u8,key) catch {current.allocator.destroy(value);return;};
        value.*=.{.owner=current,.pane=owned,.display=null,.host=controller.host_window};
        value.page=diagnostics_page.Page.create(current.allocator,if(remote) .remote else .local,value,diagnosticsAction,diagnosticsRefresh) catch {current.allocator.free(owned);current.allocator.destroy(value);return;};
        value.page.?.on_editor_close=diagnosticsCloseEditor;
        value.page.?.on_unmap=diagnosticsUnmapped;
        value.page.?.on_return_to_editor=diagnosticsReturnToEditor;
        current.diagnostics.put(current.allocator,owned,value) catch {value.page.?.deinit();current.allocator.free(owned);current.allocator.destroy(value);return;};
        entry=value;
    }
    entry.?.page.?.setHostHeader(has_host_header);
    entry.?.page.?.pinHost(if (remote) field(route, "target") else "");
    page.mount(entry.?.page.?.widget());
    entry.?.page.?.return_to_editor.as(gtk.Widget).setVisible(@intFromBool(controller.editor_behind_diagnostics and controller.editor_open));
    if (!remote) _ = current.settings_panel.voicePanel();
    if (page.host_actions) |actions| {
        const refresh = gtk.Button.newFromIconName("view-refresh-symbolic");
        @import("form_controls.zig").describeIconButton(refresh.as(gtk.Widget), "Refresh");
        refresh.as(gtk.Widget).setHalign(.end);
        _ = gtk.Button.signals.clicked.connect(refresh, *DiagnosticsEntry, refreshHostClicked, entry.?, .{});
        actions.append(refresh.as(gtk.Widget));
    }
    renderDiagnostics(current);
    entry.?.page.?.reveal(if (remote) field(route, "target") else "", field(route, "section"));
    diagnosticsRefresh(entry.?);
}

const workspace_local = @import("workspace_transfer_window.zig");

fn refreshWorkspaceFont(controller: *controller_pane.Controller) void {
    const page = controller.settings_page;
    if (!page.font_visible) return;
    const executor = controller.native_executor orelse return page.refreshFont(null);
    const workspace = executor.nativeWorkspaceSnapshot() orelse return page.refreshFont(null);
    const result = workspace_local.local(controller.allocator, .{
        .action = "workspace_font", .workspace_id = workspace.workspace_id, .points = workspace.font_size_points,
    }) catch return page.refreshFont(null);
    defer result.deinit();
    const preference = std.json.parseFromValue(@import("settings_navigation.zig").Page.FontPreference, controller.allocator, result.value, .{}) catch return page.refreshFont(null);
    defer preference.deinit();
    page.refreshFont(preference.value);
}

fn saveWorkspaceFont(raw: ?*anyopaque, id: []const u8, points: i64) !bool {
    const controller: *controller_pane.Controller = @ptrCast(@alignCast(raw orelse return error.NativeWorkspaceUnavailable));
    const current: *State = @ptrCast(@alignCast(controller.action_context orelse return error.NativeWorkspaceUnavailable));
    const executor = controller.native_executor orelse return error.NativeWorkspaceUnavailable;
    const workspace = executor.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
    if (!std.mem.eql(u8, id, workspace.workspace_id)) return error.WorkspaceChanged;
    if (workspace.font_size_points == points) {
        try executor.applySavedWorkspaceFont();
        return false;
    }
    const revision = try executor.setWorkspaceFont(points);
    current.workspace_font_save = .{ .revision = revision, .controller_id = controller.controller_id };
    return true;
}

fn completeWorkspaceFontSave(current: *State, bytes: []const u8) void {
    const pending = current.workspace_font_save orelse return;
    const receipt = std.json.parseFromSlice(struct { revision: u64, @"error": ?[]const u8 = null }, current.allocator, bytes, .{ .ignore_unknown_fields = true }) catch return;
    defer receipt.deinit();
    if (receipt.value.revision != pending.revision) return;
    current.workspace_font_save = null;
    for (current.controllers.items) |controller| {
        if (controller.controller_id != pending.controller_id) continue;
        if (receipt.value.@"error") |message| {
            controller.settings_page.finishFont(message);
            return;
        }
        refreshWorkspaceFont(controller);
        if (controller.native_executor) |executor| executor.applySavedWorkspaceFont() catch {
            controller.settings_page.finishFont("Workspace font saved. Some terminals could not apply it.");
            return;
        };
        controller.settings_page.finishFont("Workspace font saved");
        return;
    }
}

fn selectedBackendSocket(context:?*anyopaque) []const u8 {
    const current:*State=@ptrCast(@alignCast(context orelse return ""));return current.client.socket_path;
}
fn backendWindowsSensitive(current:*State,enabled:bool) void {
    if(current.executor.managed_window)|w|w.as(gtk.Widget).setSensitive(@intFromBool(enabled));
    for(current.window_executors.items)|executor|if(executor.managed_window)|w|w.as(gtk.Widget).setSensitive(@intFromBool(enabled));
}
fn backendAction(context:?*anyopaque,action:[]const u8,bytes:[]const u8) void {
    const current:*State=@ptrCast(@alignCast(context orelse return));
    const page=current.backend_page orelse return;
    if(std.mem.eql(u8,action,"capture")){
        if(current.executor.workspace.committing){page.problem("Wait for the Workspace save to finish.");return;}
        const catalog=if(current.executor.workspace.catalog)|v|v.value else {page.problem("Workspace catalog is unavailable.");return;};
        const saved=@import("native_workspace_store.zig").encodeCatalog(current.allocator,catalog) catch {page.problem("Cannot read Workspace catalog.");return;};defer current.allocator.free(saved);page.capture(saved);
    }else if(std.mem.eql(u8,action,"host")){
        current.client.sendJson(bytes) catch |err|page.problem(@errorName(err));
    }else if(std.mem.eql(u8,action,"backend")){
        current.client.backend(bytes) catch |err|{page.problem(@errorName(err));backendWindowsSensitive(current,true);};
    }else if(std.mem.eql(u8,action,"save_protected") or std.mem.eql(u8,action,"save_resolved")){
        if(current.lgp)|lgp|{
            if(lgp.dictate.capture_id!=null or lgp.dictate.submitted_id!=null){page.problem("Finish or cancel Dictate before switching backends.");return;}
            if(!lgp.flushDrafts()){page.problem("Cannot save drafts. Keep this backend open.");return;}
        }
        backendWindowsSensitive(current,false);
        page.save_revision=current.executor.commitBackendReferences(bytes) catch |err|{page.problem(@errorName(err));backendWindowsSensitive(current,true);return;};
    }else if(std.mem.eql(u8,action,"suspend")){
        current.executor.suspendBackend();for(current.window_executors.items)|executor|executor.suspendBackend();
    }else if(std.mem.eql(u8,action,"switched")){
        current.client.syncBackendSocket() catch {};
        current.controller_model.deinit();current.controller_model=controller_model.Model.init(current.allocator);
        current.controller_model.workspace_source = current.client.workspace_source;
        current.session_cache.deinit();current.session_cache=session_runtime.Cache.init(current.allocator);
        current.resources_model.deinit();current.resources_model=resources.Model.init(current.allocator);
    }else if(std.mem.eql(u8,action,"restore") or std.mem.eql(u8,action,"recover")){
        backendWindowsSensitive(current,true);
        current.executor.resumeBackend() catch {};
        for(current.window_executors.items)|executor|executor.resumeBackend() catch {};
    }
    current.renderControllers();
}
const WorkspaceManager = @import("workspace_manager_window.zig").Manager;

fn openLegacyLayout(_: *gtk.Button, window: *Window) callconv(.c) void {
    const current = if (state) |*value| value else return;
    for (current.controllers.items) |controller| {
        if (!controller.isHostedBy(window)) continue;
        controller.show();
        controller.openExpandedLayout(null);
        return;
    }
}

fn refreshWorkspaceManager(current: *State, controller: *controller_pane.Controller, manager: *WorkspaceManager) void {
    if (controller.isOrphaned()) return;
    if (current.controllerExecutor(controller.controller_id)) |executor| {
        const snapshot = executor.nativeWorkspaceSnapshot();
        manager.setCurrent(if (snapshot) |value| value.workspace_id else null) catch return;
    }
    if (current.executor.workspace.catalog) |catalog| {
        manager.updateConnections(if (current.controller_model.projection()) |projection| &projection.connections else null);
        manager.refresh(catalog.value, current.executor.workspace.committing);
    }
}

fn workspaceLayoutChanged(controller: *controller_pane.Controller, preview: ?[]const u8) void {
    const current = if (state) |*value| value else return;
    if (!controller.sessions_visible) {
        controller.host_window.setExpandedWorkspaceLayout(null);
        if (controller.workspace_manager) |manager| manager.select(manager.current) catch {};
        return;
    }
    const executor = current.controllerExecutor(controller.controller_id) orelse return;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
    const manager = controller.workspace_manager orelse blk: {
        const manager = WorkspaceManager.create(current.allocator, null, workspaceManagerAction) catch return;
        manager.context = manager;
        manager.transfer.context = manager;
        manager.get_projection = workspaceManagerProjection;
        manager.workspace_source = current.client.workspace_source;
        manager.runtime = &current.session_cache;
        manager.get_catalog = workspaceManagerCatalog;
        manager.transfer.send = sendLgpFrame;
        manager.transfer.send_context = current;
        controller.workspace_manager = manager;
        break :blk manager;
    };
    const widget = manager.mount(controller.host_window.as(gtk.Window), controller.controller_id, controller.expanded_cards, controller.expanded_folded_header, controller.expanded_folded_cards, snapshot.workspace_id) catch return;
    refreshWorkspaceManager(current, controller, manager);
    if (preview) |id| manager.select(id) catch return;
    controller.host_window.setExpandedWorkspaceLayout(widget);
}

fn workspaceManagerCatalog() ?@import("native_workspace_store.zig").Catalog {
    const current = if (state) |*value| value else return null;
    return (current.executor.workspace.catalog orelse return null).value;
}

fn workspaceManagerProjection(_: ?*anyopaque) ?*const controller_model.Projection {
    const current = if (state) |*value| value else return null;
    return current.controller_model.projection();
}

fn workspaceManagerAction(context: ?*anyopaque, action: []const u8, target: []const u8, name: []const u8) void {
    const current = if (state) |*value| value else return;
    const manager: *WorkspaceManager = @ptrCast(@alignCast(context orelse return));
    if (current.quitting) return;
    const opening = std.mem.eql(u8, action, "open") or std.mem.eql(u8, action, "open_new");
    if (opening and (manager.transfer.pending_id != null or manager.transfer.dialog != null or manager.open_after_save != null)) return;
    if (std.mem.eql(u8, action, "export") or opening) {
        if(workspaceManagerCatalog())|catalog|for(catalog.workspaces)|w|if(std.mem.eql(u8,w.workspace_id,target)){
            const bytes=@import("native_workspace_store.zig").encodeWorkspace(current.allocator,w) catch return;defer current.allocator.free(bytes);
            if(std.mem.eql(u8,action,"export")) {
                if(current.lgp)|lgp| {
                    var arena=std.heap.ArenaAllocator.init(current.allocator);defer arena.deinit();
                    const sources=lgp.portableIdeaSources(arena.allocator()) catch return;
                    const encoded=std.json.Stringify.valueAlloc(arena.allocator(),sources,.{}) catch return;
                    const copied=std.json.parseFromSlice(std.json.Value,current.allocator,encoded,.{.allocate=.alloc_always}) catch return;
                    if(manager.transfer.idea_sources)|v|v.deinit();manager.transfer.idea_sources=copied;
                }
                manager.transfer.exportWorkspace(bytes);
            } else {
                manager.open_in_new_window = std.mem.eql(u8, action, "open_new");
                manager.transfer.openWorkspace(bytes);
            }
            return;
        };
        return;
    }
    if(std.mem.eql(u8,action,"import")){manager.transfer.openImport();return;}
    if(std.mem.eql(u8,action,"import_hosts")) {
        for(current.controllers.items)|controller|if(controller.controller_id==manager.controller_id){controller.importWorkspaceHosts(name,manager.window,manager.review_box,@import("workspace_transfer_window.zig").Transfer.hostsReviewed,&manager.transfer);return;};
        manager.problem("Open Connections to review the included Hosts.");return;
    }
    if(std.mem.eql(u8,action,"resolve_commit")) {
        const revision=current.executor.manageResolution(target,name) catch |err|{manager.problem(@errorName(err));return;};
        if(manager.open_after_save)|id|current.allocator.free(id);manager.open_after_save=current.allocator.dupe(u8,target) catch return;manager.open_after_revision=revision;
        current.renderControllers();return;
    }
    if(std.mem.eql(u8,action,"import_commit")) {
        const id = current.allocator.dupe(u8, target) catch return;
        current.executor.manageImport(name) catch |err| {
            current.allocator.free(id);
            manager.problem(@errorName(err));
            return;
        };
        if (manager.pending_import) |old| current.allocator.free(old);
        manager.pending_import = id;
        manager.import_revision = current.executor.persistence_revision;
        manager.problem("Saving Workspace…");
        current.renderControllers();return;
    }
    const owner = current.executorForWorkspace(target) orelse &current.executor;
    if (std.mem.eql(u8,action,"archive") or std.mem.eql(u8,action,"restore")) {
        owner.manageArchived(std.mem.eql(u8,action,"archive"),target) catch |err| {manager.problem(@errorName(err));return;};
    } else if (std.mem.eql(u8,action,"rename")) {
        owner.manageRename(target,name) catch |err| {manager.problem(@errorName(err));return;};
    } else if (std.mem.eql(u8,action,"open_resolved")) {
        const open_in_new_window = manager.open_in_new_window;
        manager.open_in_new_window = false;
        if (current.executorForWorkspace(target)) |existing| {
            existing.refreshTransferredWorkspace() catch |err| {manager.problem(@errorName(err));return;};
            if (existing.managed_window) |window| window.as(gtk.Window).present();
        } else {
            if (open_in_new_window) {
                const origin = current.controllerExecutor(manager.controller_id) orelse return;
                var decision = origin.lifecycleDecision("open_new", target) catch return;
                defer decision.deinit();
                if (decision.value.@"error") |message| { manager.problem(message); return; }
                current.pending_unbound_windows += 1;
                _ = current.app.performAction(.app, .new_window, {}) catch {
                    current.pending_unbound_windows -|= 1;
                    manager.problem("Could not open a Workspace window.");
                    return;
                };
                const window = activeGhosttyWindow(current.app) orelse return;
                if (origin.managed_window == window) { manager.problem("The new Workspace window did not open."); return; }
                const destination = current.ensureWindowExecutor(window) catch return;
                _ = destination.applyNativeWorkspaceAction(.{ .select_workspace = .{ .workspace_id = target } }) catch |err| {
                    manager.problem(@errorName(err));
                    return;
                };
            } else sendControllerRequest(current,manager.controller_id,.{.select_workspace=.{.workspace_id=target}});
        }
    } else if (std.mem.eql(u8,action,"new")) {
        sendControllerRequest(current,manager.controller_id,.{.create_workspace=.{.name=name}});
    }
    current.renderControllers();
}

fn retryChatHost(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    current.client.retryNow() catch {};
}

fn terminalSelection(context: ?*anyopaque, allocator: std.mem.Allocator, window: *Window, pane: []const u8) ?[]u8 {
    const current: *State = @ptrCast(@alignCast(context orelse return null));
    const executor = current.executorForWindow(window) orelse return null;
    return executor.terminalSelection(allocator,pane);
}

fn sendStationSession(context: ?*anyopaque, bytes: []const u8) !void {
    const current: *State = @ptrCast(@alignCast(context orelse return error.NotStarted));
    try current.client.sendSessionJson(bytes);
}

fn sendLgpFrame(context: ?*anyopaque, bytes: []const u8) !void {
    const current: *State = @ptrCast(@alignCast(context orelse return error.NotStarted));
    try current.client.sendJson(bytes);
}

fn saveChatMode(context: ?*anyopaque, modified: bool) void {
    settingsAction(context, .{ .chat_send_mode = if (modified) "modified_enter" else "enter" });
}

fn ensureLgpTerminal(context:?*anyopaque, window:*Window, source:[]const u8, execution:[]const u8, session:[]const u8) ![]const u8 {
    const current:*State=@ptrCast(@alignCast(context orelse return error.NotStarted));
    const executor=current.executorForWindow(window) orelse return error.WorkspaceWindowNotBound;
    const focus=window.as(gtk.Window).getFocus();
    if(focus) |widget| _ = widget.as(gobject.Object).ref();
    defer if(focus) |widget| widget.as(gobject.Object).unref();
    const pane=try executor.ensureTerminalVisible(source,execution,session);
    if(focus) |widget| _ = widget.grabFocus();
    current.native_dirty=true;current.app.wakeup();return pane;
}
fn lgpTerminalState(context:?*anyopaque, window:*Window, pane:[]const u8, execution:[]const u8, session:[]const u8) lgp_workspace.TerminalViewState {
    const current:*State=@ptrCast(@alignCast(context orelse return .unavailable));
    const executor=current.executorForWindow(window) orelse return .unavailable;
    return switch(executor.terminalViewState(pane,execution,session)){.pending=>.pending,.ready=>.ready,.unavailable=>.unavailable};
}

fn openLgpContent(context: ?*anyopaque, window: *Window, content: StationContent, replace_pane: ?[]const u8) !void {
    const current: *State = @ptrCast(@alignCast(context orelse return error.NotStarted));
    const executor = current.executorForWindow(window) orelse return error.WorkspaceWindowNotBound;
    try executor.openContent(content, replace_pane);
    current.native_dirty = true;
    current.app.wakeup();
}

/// Explicit native action; connection/browse policy is owned by shared Rust.
pub fn showLgp(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        bindActiveManagedWindow(current, app);
        if (current.lgp) |lgp| lgp.showBrowser();
    }
}

/// Open the process-wide Idea Tree view in the existing native catalog.
fn sendColumbus(current:*State, controller_id:u64,command:anytype) void {
    writeColumbus(current, controller_id, .query, command);
}

pub fn columbusEndpointMatches(endpoint: []const u8) bool {
    const current = if (state) |*value| value else return false;
    return std.mem.eql(u8, current.client.socket_path, endpoint);
}

pub fn requestSavedResult(controller: *controller_pane.Controller, id: []const u8) void {
    const current = if (state) |*value| value else return;
    controller.columbus_page_generation = controller.columbus_generation;
    if (controller.columbus_result_socket) |old| controller.allocator.free(old);
    controller.columbus_result_socket = controller.allocator.dupe(u8, current.client.socket_path) catch null;
    writeColumbus(current, controller.controller_id, .query, .{ .kind = "open_saved_result", .id = id, .result_page = controller.columbus_result_socket != null });
}

pub fn requestColumbusResult(controller_id: u64, lane: controller_pane.Controller.ColumbusLane, command: anytype) void {
    if (state) |*current| writeColumbus(current, controller_id, lane, command);
}

fn writeColumbus(current: *State, controller_id: u64, lane: controller_pane.Controller.ColumbusLane, command: anytype) void {
    const controller=controllerById(current,controller_id) orelse return;
    const id=nextRequestId(current) orelse return;
    defer current.allocator.free(id);
    const frame=std.json.Stringify.valueAlloc(current.allocator,.{.type="application_request",.request=.{.api="columbus_v1",.protocol_version=1,.request_id=id,.command=command}},.{}) catch return;
    defer current.allocator.free(frame);
    controller.beginColumbusRequest(lane, id) catch return;
    current.client.sendJson(frame) catch controller.columbusFailed(id);
}
pub fn showIdeaTree(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        bindActiveManagedWindow(current, app);
        const active = app.as(gtk.Application).getActiveWindow() orelse return;
        const window = gobject.ext.cast(Window, active) orelse return;
        const executor = current.executorForWindow(window) orelse return;
        const view_id = @import("native_workspace_state.zig").newNativeIdentifier(current.allocator) catch return;
        defer current.allocator.free(view_id);
        executor.openContent(.{ .kind = .idea_tree, .view_id = view_id }, null) catch |err| {
            current.controller_model.setLocalError(@errorName(err));
            current.renderControllers();
            std.log.err("Idea Tree open failed: {s}", .{@errorName(err)});
            return;
        };
        current.native_dirty = true;
        current.app.wakeup();
    }
}

fn chooseIdeaSession(context:?*anyopaque,window:*Window,pane:[]const u8,view:[]const u8) void {
    const current:*State=@ptrCast(@alignCast(context orelse return));
    const controller=ensureWindowController(current,window) orelse return;
    controller.presentIdeaSessionPicker(pane,view,context,ideaSessionPicked);
}
fn ideaSessionPicked(context:?*anyopaque,pane:[]const u8,view:[]const u8,owner:[]const u8,endpoint:[]const u8,thread:[]const u8,title:[]const u8) void {
    const current:*State=@ptrCast(@alignCast(context orelse return));
    if(current.lgp) |lgp| lgp.bindIdeaSession(pane,view,owner,endpoint,thread,title);
}

/// Opens one process-wide Settings window only on explicit native action.
fn chatManageConnections(context: ?*anyopaque, window: *Window) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if(ensureWindowController(current,window)) |controller| controller.openSettings(.{.page="connections"});
}

fn openSettingsRoute(current:*State,route:anytype) void {
    const host=activeGhosttyWindow(current.app) orelse return;
    const controller=ensureWindowController(current,host) orelse return;
    controller.openSettings(route);
}

pub fn openAiServices() void {
    if (state) |*current| openSettingsRoute(current, .{ .page = "ai_services" });
}
pub fn aiProfileSaved(editor: *gtk.Widget, adapter: []const u8) void {
    if (state) |*current| {
        for (current.controllers.items) |controller| {
            const page = controller.settings_page;
            if (editor.isAncestor(page.root.as(gtk.Widget)) == 0) continue;
            page.send(.{ .type = "profile_saved", .adapter = adapter });
            return;
        }
    }
}
fn showVoiceSettings(context: ?*anyopaque) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    openSettingsRoute(current,.{.page="voice"});
    requestSettingsProjection(current);
}
pub fn showSettings(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        openSettingsRoute(current,.{.page="home"});
        requestSettingsProjection(current);
    }
}

/// Routes every Polar Station New Tab entry through the same native Workspace
/// action path as the Control Center. The executor performs the physical GTK
/// mutation only after the managed Tab identity has been allocated.
pub fn prepareNativeNewWindow(app: *Application) void {
    if (state) |*current| {
        // Ghostty also uses this action to create its initial launch window.
        if (current.app == app and current.restore_initialized and current.executor.managed_window != null and current.pending_unbound_windows == 0) current.pending_unbound_windows = 1;
    }
}

pub fn requestManagedNewTab(window: *Window) void {
    if (state) |*current| {
        const executor = current.ensureWindowExecutor(window) catch return;
        executor.setManagedWindow(window);
        const title = std.fmt.allocPrint(
            current.allocator,
            "Tab {d}",
            .{executor.nativeTabCount() + 1},
        ) catch return;
        defer current.allocator.free(title);
        var controller_id: u64 = 0;
        for (current.controllers.items) |controller| {
            if (controller.ownsHostWindow(window)) {
                controller_id = controller.controller_id;
                break;
            }
        }
        sendControllerRequest(current, controller_id, .{ .add_tab = .{
            .title = title,
        } });
    }
}

/// Resolve a native page back to its owner; never use the active-window fallback.
pub fn requestNativeTabAction(tab: *@import("../class/tab.zig").Tab, action: []const u8, title: ?[]const u8) bool {
    const current = if (state) |*value| value else return true;
    if (current.quitting) return true;
    const root = tab.as(gtk.Widget).getRoot() orelse return true;
    const window = gobject.ext.cast(Window, root.as(gobject.Object)) orelse return false;
    const executor = current.executorForWindow(window) orelse return true;
    if (executor.applying_physical_snapshot) return false;
    const view = window.getTabView();
    const page = view.getPage(tab.as(gtk.Widget));
    const borrowed = executor.nativeTabIdForPage(page) orelse return true;
    const id = current.allocator.dupe(u8, borrowed) catch return true;
    defer current.allocator.free(id);
    executor.performNativeTabAction(action, id, title) catch |err| {
        std.log.warn("Polar Station native Tab action {s} failed: {s}", .{action, @errorName(err)});
        current.controller_model.setLocalError(@errorName(err));
        showNativeError(current, window, "Workspace", @errorName(err));
    };
    current.renderControllers();
    return true;
}

const NativeTabDestination = struct {
    arena: std.heap.ArenaAllocator,
    source: *presentation_executor.Executor,
    workspace_id: []const u8,
    tab_id: []const u8,
    ids: []const []const u8,
    picker: *gtk.DropDown,
    name: *gtk.Entry,
};

fn presentNativeTabDestination(executor: *presentation_executor.Executor, tab_id: []const u8) void {
    const current = if (state) |*value| value else return;
    const window = executor.managed_window orelse return;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
    const catalog = executor.nativeWorkspaceCatalog() orelse return;
    const data = current.allocator.create(NativeTabDestination) catch return;
    data.arena = std.heap.ArenaAllocator.init(current.allocator);
    const allocator = data.arena.allocator();
    data.source = executor;
    data.workspace_id = allocator.dupe(u8, snapshot.workspace_id) catch return;
    data.tab_id = allocator.dupe(u8, tab_id) catch return;
    const ids = allocator.alloc([]const u8, catalog.workspaces.len) catch return;
    var count: usize = 0;
    const names = gtk.StringList.new(null);
    defer names.unref();
    for (catalog.workspaces) |workspace| {
        if (catalog.isArchived(workspace.workspace_id) or std.mem.eql(u8, workspace.workspace_id, snapshot.workspace_id)) continue;
        ids[count] = allocator.dupe(u8, workspace.workspace_id) catch return;
        names.append(allocator.dupeSentinel(u8, workspace.workspace_name, 0) catch return);
        count += 1;
    }
    data.ids = ids[0..count];
    names.append("Create Workspace…");
    // setModel retains the model; the constructor would consume our reference.
    data.picker = gtk.DropDown.new(null, null);
    data.picker.setModel(names.as(gio.ListModel));
    data.name = gtk.Entry.new();
    data.name.as(gtk.Editable).setText("Workspace");
    data.name.setPlaceholderText("Name for a new Workspace");
    const box = gtk.Box.new(.vertical, 8);
    box.append(data.picker.as(gtk.Widget)); box.append(data.name.as(gtk.Widget));
    const dialog = adw.MessageDialog.new(window.as(gtk.Window), "Move Tab to Workspace", "Choose a Workspace, or explicitly create one. Cancel keeps the Tab here.");
    dialog.setExtraChild(box.as(gtk.Widget));
    dialog.addResponse("cancel", "Cancel"); dialog.addResponse("move", "Move");
    dialog.setCloseResponse("cancel"); dialog.setDefaultResponse("move");
    _ = adw.MessageDialog.signals.response.connect(dialog, *NativeTabDestination, nativeTabDestinationResponse, data, .{});
    dialog.as(gtk.Window).present();
}

fn nativeTabDestinationResponse(dialog: *adw.MessageDialog, response: [*:0]const u8, data: *NativeTabDestination) callconv(.c) void {
    const current = if (state) |*value| value else return;
    defer { data.arena.deinit(); current.allocator.destroy(data); dialog.as(gtk.Window).destroy(); }
    if (!std.mem.eql(u8, std.mem.span(response), "move")) return;
    const snapshot = data.source.nativeWorkspaceSnapshot() orelse return;
    if (data.source.managed_window == null or !std.mem.eql(u8, snapshot.workspace_id, data.workspace_id)) return;
    const index = data.picker.getSelected();
    const target = if (index < data.ids.len) data.ids[index] else null;
    data.source.moveNativeTab(data.tab_id, target, std.mem.span(data.name.as(gtk.Editable).getText())) catch |err| {
        current.controller_model.setLocalError(@errorName(err)); current.renderControllers();
    };
}

pub fn requestNativeTabTearOut(window: *Window) void {
    const current = if (state) |*value| value else return;
    const executor = current.executorForWindow(window) orelse return;
    presentNativeTabDestination(executor, executor.nativeSelectedTabId() orelse return);
}

pub fn interceptNativeTabTransfer(target: *Window, page: *adw.TabPage) bool {
    const current = if (state) |*value| value else return false;
    if (current.repairing_native_transfer) return false;
    var source: ?*presentation_executor.Executor = null;
    if (current.executor.nativeTabIdForPage(page) != null) source = &current.executor;
    for (current.window_executors.items) |executor| if (executor.nativeTabIdForPage(page) != null) { source = executor; break; };
    const owner = source orelse return false;
    const window = owner.managed_window orelse return false;
    if (window == target or owner.applying_physical_snapshot) return false;
    const id = current.allocator.dupe(u8, owner.nativeTabIdForPage(page).?) catch return true;
    defer current.allocator.free(id);
    var position: c_int = 0;
    if (owner.nativeWorkspaceSnapshot()) |snapshot| {
        const tab = snapshot.tab(id) orelse return false;
        for (snapshot.tabs) |entry| {
            if (tab.folded and !entry.folded) position += 1;
        }
        for (snapshot.tabs) |entry| {
            if (std.mem.eql(u8, entry.id, id)) break;
            if (entry.folded == tab.folded) position += 1;
        }
    }
    position = @min(position, window.getTabView().getNPages());
    current.repairing_native_transfer = true;
    target.getTabView().transferPage(page, window.getTabView(), position);
    current.repairing_native_transfer = false;
    presentNativeTabDestination(owner, id);
    return true;
}

pub fn finishNativeTabTransfer(source: *presentation_executor.Executor, target_id: []const u8) !void {
    const current = if (state) |*value| value else return;
    try source.refreshTransferredWorkspace();
    if (current.executorForWorkspace(target_id)) |destination| {
        try destination.refreshTransferredWorkspace();
        if (destination.managed_window) |window| window.as(gtk.Window).present();
    } else {
        current.pending_unbound_windows += 1;
        _ = try current.app.performAction(.app, .new_window, {});
        const window = activeGhosttyWindow(current.app) orelse return error.NativeWindowUnavailable;
        const destination = try current.ensureWindowExecutor(window);
        _ = try destination.applyNativeWorkspaceAction(.{ .select_workspace = .{ .workspace_id = target_id } });
    }
    current.renderControllers();
}

pub fn requestNativeSurfaceClose(surface: *@import("../class/surface.zig").Surface) bool {
    const current = if (state) |*value| value else return true;
    const root = surface.as(gtk.Widget).getRoot() orelse return true;
    const window = gobject.ext.cast(Window, root.as(gobject.Object)) orelse return false;
    const executor = current.executorForWindow(window) orelse return true;
    if (executor.backend_suspended) return true;
    if (executor.applying_physical_snapshot) return false;
    if (executor.nativePaneIdForSurface(surface)) |borrowed| {
        const id = current.allocator.dupe(u8, borrowed) catch return true;
        defer current.allocator.free(id);
        _ = executor.applyNativeWorkspaceAction(.{ .remove_pane = .{ .pane_id = id } }) catch |err| {
            current.controller_model.setLocalError(@errorName(err)); return true;
        };
        current.renderControllers();
    }
    return true;
}

pub fn interceptNativePageClose(window: *Window, page: *adw.TabPage) bool {
    const current = if (state) |*value| value else return false;
    const executor = current.executorForWindow(window) orelse return false;
    if (executor.backend_suspended) { window.getTabView().closePageFinish(page, 0); return true; }
    if (executor.applying_physical_snapshot) return false;
    const tab = gobject.ext.cast(@import("../class/tab.zig").Tab, page.getChild()) orelse return false;
    window.getTabView().closePageFinish(page, 0);
    return requestNativeTabAction(tab, "close_tab", null);
}

pub fn consumeNativeLayoutAction(action: []const u8) bool {
    const current = if (state) |*value| value else return true;
    var decision = current.activeExecutor().nativeActionDecision(action, current.activeExecutor().nativeSelectedTabId()) catch return true;
    defer decision.deinit();
    return !std.mem.eql(u8, decision.value.effect, "unhandled");
}

// GTK owns notification lifetime. Callbacks carry no State pointers and are
// harmless after Station teardown. All native invalidations run on the UI thread.
fn nativeStateChanged() void {
    if (state) |*current| {
        if (current.native_dirty) return;
        current.native_dirty = true;
        current.app.wakeup();
    }
}

// Window active-surface is a computed getter, not a forwarded Tab signal.
// Defer observation until GTK's focus enter/leave controllers have settled.
fn nativeFocusWidgetChanged(_: *gobject.Object, _: *gobject.ParamSpec, _: ?*anyopaque) callconv(.c) void {
    nativeStateChanged();
}

fn nativePropertyChanged(_: *gobject.Object, _: *gobject.ParamSpec, _: ?*anyopaque) callconv(.c) void {
    if (state) |*current| {
        if (current.syncWindowSelections()) {
            nativeStateChanged();
        }
    }
}

fn nativeTabReordered(view: *adw.TabView, page: *adw.TabPage, position: c_int, _: ?*anyopaque) callconv(.c) void {
    std.log.info("native Tab reordered position={d}", .{position});
    if (state) |*current| {
        var changed = current.executor.adoptNativeTabOrder(view, page, position) catch false;
        for (current.window_executors.items) |executor| {
            changed = (executor.adoptNativeTabOrder(view, page, position) catch false) or changed;
        }
        if (changed) nativeStateChanged();
    }
}

pub fn cycleFoldedWorkspaceTab(window: *Window, previous: bool) bool {
    const current = if (state) |*value| value else return false;
    const executor = current.executorForWindow(window) orelse return false;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return false;
    for (snapshot.tabs) |tab| {
        if (!tab.folded) continue;
        dispatchFoldedTabAction(window, .{ .tab_group = .{ .operation = if (previous) .previous else .next } });
        return true;
    }
    return false;
}

fn foldedTabKey(_: *gtk.EventControllerKey, key: c_uint, _: c_uint, mods: gdk.ModifierType, window: *Window) callconv(.c) c_int {
    if (key == gdk.KEY_Return or key == gdk.KEY_KP_Enter or key == gdk.KEY_Escape) {
        if (window.as(gobject.Object).getData("station-recovery-key") != null) return 1;
        if (mods.control_mask or mods.alt_mask or mods.super_mask or mods.shift_mask) return 0;
        const current = if (state) |*value| value else return 0;
        const executor = current.executorForWindow(window) orelse return 0;
        const focus = window.as(gtk.Window).getFocus() orelse return 0;
        if (!executor.recoveryKey(focus, key == gdk.KEY_Escape)) return 0;
        window.as(gobject.Object).setData("station-recovery-key", window);
        return 1;
    }
    if (key != gdk.KEY_Tab and key != gdk.KEY_ISO_Left_Tab) return 0;
    if (!mods.control_mask or mods.alt_mask or mods.super_mask) return 0;
    return @intFromBool(cycleFoldedWorkspaceTab(window, mods.shift_mask));
}

fn releaseRecoveryKey(_: *gtk.EventControllerKey, key: c_uint, _: c_uint, _: gdk.ModifierType, window: *Window) callconv(.c) void {
    if (key == gdk.KEY_Return or key == gdk.KEY_KP_Enter or key == gdk.KEY_Escape)
        window.as(gobject.Object).setData("station-recovery-key", null);
}

pub fn tabListSnapshot(window: *Window) ?@import("workspace_rendering.zig").Snapshot {
    const current = if (state) |*value| value else return null;
    return (current.executorForWindow(window) orelse return null).nativeWorkspaceSnapshot();
}

pub fn dispatchFoldedTabAction(window: *Window, action: controller_pane.Action) void {
    const current = if (state) |*value| value else return;
    const executor = current.executorForWindow(window) orelse return;
    _ = executor.applyNativeWorkspaceAction(action) catch |err| {
        current.controller_model.setLocalError(@errorName(err));
    };
    current.renderControllers();
}

fn refreshFoldedButton(executor: *presentation_executor.Executor) void {
    const window = executor.managed_window orelse return;
    const object = window.as(gobject.Object);
    const snapshot = executor.nativeWorkspaceSnapshot();
    const visible = if (snapshot) |workspace| workspace.tabs.len > 1 else false;
    if (!visible and object.getData("polar-station-folded-button") == null) return;
    const button = window.stationFoldedTabButton();
    @import("tab_list.zig").sync(window, visible);
    const widget = button.as(gtk.Widget);
    if (object.getData("polar-station-folded-connected") == null) {
        object.setData("polar-station-folded-connected", button);
        widget.setSizeRequest(114, -1);
        widget.setFocusOnClick(0);
        widget.addCssClass("flat");
        _ = gtk.Button.signals.clicked.connect(button, *Window, foldedButtonClicked, window, .{});
        const drop = gtk.DropTarget.new(adw.TabPage.getGObjectType(), gdk.DragAction.flags_move);
        _ = gtk.DropTarget.signals.drop.connect(drop, *Window, foldDropReceived, window, .{});
        widget.addController(drop.as(gtk.EventController));
    }
    widget.setVisible(@intFromBool(visible));
    window.stationKeepTabBar(visible);
    if (!visible) {
        @import("folded_tab_strip.zig").update(window, button, false, 0);
        return;
    }
    const workspace = snapshot.?;
    var folded: usize = 0;
    for (workspace.tabs) |tab| {
        if (tab.folded) folded += 1;
    }
    const expanded = workspace.showsFoldedTabs();
    const caption = if (folded == 0) "›  Folded" else
        std.fmt.allocPrintSentinel(executor.allocator, "{s}  Folded  {d}", .{ if (expanded) "⌄" else "›", folded }, 0) catch return;
    defer if (folded != 0) executor.allocator.free(caption);
    if (!std.mem.eql(u8, std.mem.span(button.getLabel() orelse ""), caption)) button.setLabel(caption);
    widget.setTooltipText(if (folded == 0) "Drag a Tab here"
        else if (expanded) "Collapse folded Tabs" else "Expand folded Tabs");
    const revealed = if (expanded) folded else @as(usize, @intFromBool(
        if (workspace.tab(workspace.selected_tab_id)) |active| active.folded else false,
    ));
    @import("folded_tab_strip.zig").update(window, button, revealed != 0, revealed);
}

fn foldedButtonClicked(_: *gtk.Button, window: *Window) callconv(.c) void {
    dispatchFoldedTabAction(window, .{ .tab_group = .{ .operation = .toggle } });
}

const FoldDrop = struct {
    window: *Window,
    page: *adw.TabPage,
    workspace_id: []u8,
    tab_id: []u8,

    fn create(window: *Window, page: *adw.TabPage, workspace_id: []const u8, tab_id: []const u8) !*FoldDrop {
        const allocator = std.heap.page_allocator;
        const ctx = try allocator.create(FoldDrop);
        errdefer allocator.destroy(ctx);
        const workspace = try allocator.dupe(u8, workspace_id);
        errdefer allocator.free(workspace);
        const tab = try allocator.dupe(u8, tab_id);
        _ = window.as(gobject.Object).ref();
        _ = page.as(gobject.Object).ref();
        ctx.* = .{ .window = window, .page = page, .workspace_id = workspace, .tab_id = tab };
        return ctx;
    }

    fn destroy(self: *FoldDrop) void {
        const allocator = std.heap.page_allocator;
        self.page.as(gobject.Object).unref();
        self.window.as(gobject.Object).unref();
        allocator.free(self.workspace_id);
        allocator.free(self.tab_id);
        allocator.destroy(self);
    }
};

fn foldDropReceived(target: *gtk.DropTarget, value: *gobject.Value, _: f64, _: f64, window: *Window) callconv(.c) c_int {
    const current = if (state) |*entry| entry else return 0;
    const executor = current.executorForWindow(window) orelse return 0;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return 0;
    const object = value.getObject() orelse return 0;
    const page = gobject.ext.cast(adw.TabPage, object) orelse return 0;
    const id = executor.nativeTabIdForPage(page) orelse return 0;
    if (snapshot.tab(id) == null or isFoldDrop(window)) return 0;
    const drop = target.getCurrentDrop() orelse return 0;
    const drag = drop.getDrag() orelse return 0;
    const ctx = FoldDrop.create(window, page, snapshot.workspace_id, id) catch return 0;
    window.as(gobject.Object).setData("polar-station-fold-drop", ctx);
    // libadwaita puts the original page back when create-window returns null.
    // Finish after its own drag callback, once the page again belongs to its view.
    _ = gdk.Drag.signals.dnd_finished.connect(drag, *FoldDrop, foldDropFinished, ctx, .{ .after = true });
    _ = gdk.Drag.signals.cancel.connect(drag, *FoldDrop, foldDropCancelled, ctx, .{ .after = true });
    return 1;
}

pub fn isFoldDrop(window: *Window) bool {
    return window.as(gobject.Object).getData("polar-station-fold-drop") != null;
}

fn foldDropFinished(drag: *gdk.Drag, ctx: *FoldDrop) callconv(.c) void {
    _ = gobject.signalHandlersDisconnectMatched(drag.as(gobject.Object), .{ .data = true }, 0, 0, null, null, ctx);
    ctx.window.as(gobject.Object).setData("polar-station-fold-drop", null);
    _ = glib.idleAdd(commitFoldDrop, ctx);
}

fn foldDropCancelled(drag: *gdk.Drag, _: gdk.DragCancelReason, ctx: *FoldDrop) callconv(.c) void {
    _ = gobject.signalHandlersDisconnectMatched(drag.as(gobject.Object), .{ .data = true }, 0, 0, null, null, ctx);
    ctx.window.as(gobject.Object).setData("polar-station-fold-drop", null);
    ctx.destroy();
}

fn commitFoldDrop(pointer: ?*anyopaque) callconv(.c) c_int {
    const ctx: *FoldDrop = @ptrCast(@alignCast(pointer orelse return 0));
    defer ctx.destroy();
    const current = if (state) |*entry| entry else return 0;
    const executor = current.executorForWindow(ctx.window) orelse return 0;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return 0;
    const id = executor.nativeTabIdForPage(ctx.page) orelse return 0;
    if (!std.mem.eql(u8, ctx.workspace_id, snapshot.workspace_id) or !std.mem.eql(u8, ctx.tab_id, id)) return 0;
    dispatchFoldedTabAction(ctx.window, .{ .tab_group = .{ .operation = .fold, .tab_id = id } });
    return 0;
}

fn nativeWindowMapped(_: *gtk.Widget, _: ?*anyopaque) callconv(.c) void {
    nativeStateChanged();
}

fn nativeFocusChanged(object: *gobject.Object, _: *gobject.ParamSpec, _: ?*anyopaque) callconv(.c) void {
    if (state) |*current| {
        if (gobject.ext.cast(Window, object)) |window| {
            if (window.as(gtk.Window).isActive() != 0) {
                current.publishTabLayout();
                dispatchDiagnostics(current, .{ .type = "returned" });
                notifySshStartup(current);
                if (windowController(current, window)) |controller| controller.sessionsVisible();
            }
        }
        current.executor.syncTerminalFocus();
        for (current.window_executors.items) |executor| executor.syncTerminalFocus();
        if (current.syncWindowSelections()) nativeStateChanged();
    }
}

/// Called only after Ghostty's existing Quit confirmation has been accepted.
pub fn willQuit(app: *Application) bool {
    if (state) |*current| {
        if (current.app != app) return true;
        if (current.quit_ready) return true;
        if (current.quitting) return false;
        if(current.prompt_editor) |editor| if(editor.requires_close) {
            _=editor.confirmClose(null,promptQuitCompleted);return false;
        };
        beginSetupQuitConfirmation(current);
        return false;
    }
    return true;
}

fn beginSetupQuitConfirmation(current:*State) void {
    var running=current.executor.setupRemoved(null);
    for(current.window_executors.items) |executor| if(executor.setupRemoved(null)) {running=true;};
    if(running) {
        @import("tool_setup_surface.zig").confirmClose(if(activeGhosttyWindow(current.app)) |window| window.as(gtk.Window) else null,null,setupQuitCompleted);return;
    }
    setupQuitCompleted(null,true);
}
fn setupQuitCompleted(_: ?*anyopaque,accepted:bool) void {
    if(!accepted) return;
    const current=if(state) |*value| value else return;
    current.quitting=true;finishQuitIfDrained(current);
}
pub fn committedEditWindow(id: []const u8, generation: u64) ?*presentation_executor.Executor {
    const current = if (state) |*v| v else return null;
    const executor = current.executorForWorkspace(id) orelse return null;
    return if (executor.workspace.mutation_revision == generation) executor else null;
}

fn finishQuitIfDrained(current: *State) void {
    if (!current.quitting or current.executor.pending_lifecycle != null or current.executor.pending_edit != null) return;
    if (current.executor.acknowledged_revision != current.executor.persistence_revision) return;
    current.quit_ready = true;
    current.app.quitNow();
}

/// Native titlebar and menu close share view-only teardown for managed windows.
pub fn closeManagedWindow(window: *Window) bool {
    const current = if (state) |*value| value else return false;
    const executor = current.executorForWindow(window) orelse return false;
    var decision = executor.lifecycleDecision("close", null) catch return true;
    defer decision.deinit();
    if (decision.value.@"error") |message| { current.controller_model.setLocalError(message); current.renderControllers(); return true; }
    if(settingsPromptInWindow(window)) {
        if(current.prompt_editor) |editor| {
            _=window.as(gobject.Object).ref();
            if(!editor.confirmClose(window,promptWindowCloseCompleted)) window.as(gobject.Object).unref();
        }
        return true;
    }
    if(executor.setupRemoved(null)) {
        _=window.as(gobject.Object).ref();
        @import("tool_setup_surface.zig").confirmClose(window.as(gtk.Window),window,setupWindowCloseCompleted);return true;
    }
    window.as(gtk.Window).destroy();
    return true;
}
fn setupWindowCloseCompleted(context:?*anyopaque,accepted:bool) void {
    const window:*Window=@ptrCast(@alignCast(context orelse return));
    defer window.as(gobject.Object).unref();
    if(accepted) window.as(gtk.Window).destroy();
}

fn nativeWindowRemoved(_: *gtk.Application, window: *gtk.Window, _: ?*anyopaque) callconv(.c) void {
    const native = gobject.ext.cast(Window, window.as(gobject.Object)) orelse return;
    @import("auxiliary_window.zig").parentRemoved(window);
    if (state) |*current| {
        if (current.closing) return;
        if (current.executorForWindow(native)) |executor| executor.windowRemoved(native);
        if (current.lgp) |lgp| lgp.windowRemoved(native);
        current.rememberOpenWindows();
        nativeStateChanged();
    }
}

fn nativeWindowAdded(_: *gtk.Application, window: *gtk.Window, _: ?*anyopaque) callconv(.c) void {
    observeNativeWindow(window);
    nativeStateChanged();
}

fn observeNativeWindow(gtk_window: *gtk.Window) void {
    const window = gobject.ext.cast(Window, gtk_window.as(gobject.Object)) orelse return;
    const object = window.as(gobject.Object);
    if (object.getData("polar-station-state-connected") != null) return;
    object.setData("polar-station-state-connected", window);
    const keys = gtk.EventControllerKey.new();
    keys.as(gtk.EventController).setPropagationPhase(.capture);
    _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Window, foldedTabKey, window, .{});
    _ = gtk.EventControllerKey.signals.key_released.connect(keys, *Window, releaseRecoveryKey, window, .{});
    window.as(gtk.Widget).addController(keys.as(gtk.EventController));
    _ = gobject.Object.signals.notify.connect(object, ?*anyopaque, nativeFocusChanged, null, .{ .detail = "is-active" });
    _ = gtk.Widget.signals.map.connect(window.as(gtk.Widget), ?*anyopaque, nativeWindowMapped, null, .{});
    _ = gobject.Object.signals.notify.connect(object, ?*anyopaque, nativePropertyChanged, null, .{ .detail = "active-surface" });
    _ = gobject.Object.signals.notify.connect(object, ?*anyopaque, nativeFocusWidgetChanged, null, .{ .detail = "focus-widget" });
    const tabs = window.getTabView();
    _ = adw.TabView.signals.page_reordered.connect(tabs, ?*anyopaque, nativeTabReordered, null, .{});
    _ = gobject.Object.signals.notify.connect(tabs.as(gobject.Object), ?*anyopaque, nativePropertyChanged, null, .{ .detail = "selected-page" });
    _ = gobject.Object.signals.notify.connect(tabs.as(gobject.Object), ?*anyopaque, nativePropertyChanged, null, .{ .detail = "n-pages" });
    // Reconcile on the next application wake, after Adw reattaches the page.
    _ = gobject.Object.signals.notify.connect(tabs.as(gobject.Object), ?*anyopaque, nativeFocusWidgetChanged, null, .{ .detail = "is-transferring-page" });
}

fn bindActiveManagedWindow(current: *State, app: *Application) void {
    const host_window = activeGhosttyWindow(app) orelse return;
    if (!managedWindowIsReady(host_window)) return;
    const executor = current.ensureWindowExecutor(host_window) catch return;
    if (current.lgp) |lgp| if (executor.nativeWorkspaceSnapshot()) |snapshot| { _ = lgp.bindWindow(host_window, snapshot.workspace_id) catch return; };
    if (!executor.setManagedWindowIfReady(host_window)) return;
    if (executor.nativeWorkspaceSnapshot() == null) {
        if (ensureWindowController(current, host_window)) |controller| controller.render();
        return;
    }
    const tab_view = host_window.getTabView();
    if (tab_view.as(gobject.Object).getData("polar-station-focus-connected") == null) {
        ipc_client.trace(2, current.frontend_instance_id, current.frontend_generation);
        tab_view.as(gobject.Object).setData("polar-station-focus-connected", tab_view);
        _ = adw.TabView.signals.indicator_activated.connect(tab_view, ?*anyopaque, tabFocusActivated, null, .{});
    }
    const projection = current.controller_model.projection() orelse return;
    current.activeExecutor().applyControlProjection(projection) catch |apply_error| {
        std.log.err(
            "Polar Station startup Workspace apply failed: {s}",
            .{@errorName(apply_error)},
        );
    };
}

fn tabFocusActivated(_: *adw.TabView, page: *adw.TabPage, _: ?*anyopaque) callconv(.c) void {
    const current = if (state) |*value| value else return;
    _ = toggleNativeTabMode(current, page);
}

fn toggleNativeTabMode(current: *State, page: *adw.TabPage) bool {
    const borrowed_id = current.activeExecutor().nativeTabIdForPage(page) orelse return false;
    // The mode mutation replaces the native catalog; do not retain its slices.
    const tab_id = current.allocator.dupe(u8, borrowed_id) catch return false;
    defer current.allocator.free(tab_id);
    sendControllerRequest(current, 0, .{ .toggle_display_mode = .{ .tab_id = tab_id } });
    return true;
}

fn managedWindowIsReady(window: *Window) bool {
    if (window.getTabView().getNPages() == 0) return false;
    return window.getActiveSurface() != null;
}

fn activeGhosttyWindow(app: *Application) ?*Window {
    const gtk_app = app.as(gtk.Application);
    if (gtk_app.getActiveWindow()) |active| {
        if (liveGhosttyWindow(active)) |window| return window;
    }

    var current = @as(?*glib.List, gtk_app.getWindows());
    while (current) |node| : (current = node.f_next) {
        const data = node.f_data orelse continue;
        const gtk_window: *gtk.Window = @ptrCast(@alignCast(data));
        if (liveGhosttyWindow(gtk_window)) |window| return window;
    }
    return null;
}

fn liveGhosttyWindow(gtk_window: *gtk.Window) ?*Window {
    const window = gobject.ext.cast(
        Window,
        gtk_window.as(gobject.Object),
    ) orelse return null;
    if (gtk_window.as(gtk.Widget).getVisible() == 0) return null;
    if (gtk_window.as(gtk.Widget).getMapped() == 0) return null;
    if (gtk_window.as(gtk.Native).getSurface() == null) return null;
    return window;
}

/// A processless Pane can retire the final initialized core Surface while
/// its Workspace still owns empty Tabs or a replacement awaiting realization.
pub fn hasOpenWorkspaceWindow(app: *Application) bool {
    const current = if (state) |*value| value else return false;
    if (current.app != app or current.closing) return false;
    return activeGhosttyWindow(app) != null;
}

pub fn focusPrevious(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        const pane_id = current.activeExecutor().nativeFocusCycleTarget(
            .previous,
        ) catch return orelse return;
        sendControllerRequest(current, 0, .{ .activate_pane = .{
            .pane_id = pane_id,
        } });
    }
}

pub fn focusNext(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        const pane_id = current.activeExecutor().nativeFocusCycleTarget(
            .next,
        ) catch return orelse return;
        sendControllerRequest(current, 0, .{ .activate_pane = .{
            .pane_id = pane_id,
        } });
    }
}

pub fn focusSidebarSlot(app: *Application, slot: u8) void {
    if (state) |*current| {
        if (current.app != app) return;
        const pane_id = current.activeExecutor().nativeFocusSidebarTarget(slot) catch
            return orelse return;
        sendControllerRequest(current, 0, .{ .activate_pane = .{
            .pane_id = pane_id,
        } });
    }
}

pub fn focusPaneNumber(app: *Application, number: u8) void {
    const window = activeGhosttyWindow(app) orelse return;
    _ = dispatchWindowShortcut(window, .{ .focus_pane_number = number });
}

pub fn setPaneBadgeMode(window: *Window, mode: shortcuts.PaneBadgeMode) void {
    const current = if (state) |*value| value else return;
    if (mode != .hidden and activeGhosttyWindow(current.app) != window) return;
    const executor = current.executorForWindow(window) orelse return;
    if (executor.pane_badge_mode == mode) return;
    executor.setPaneBadgeMode(window, mode, current.client.workspace_source);
}

pub fn shortcutHintContext(window:*Window) shortcuts.HintContext {
    var context: shortcuts.HintContext = .{ .panes = 0, .tabs = 0, .idea = false, .panel_visible = false, .compact_layout = false };
    const current = if (state) |*value| value else return context;
    if (windowController(current, window)) |controller| {
        context.panel_visible = controller.isVisible();
        context.compact_layout = controller.isCompactLayout();
    }
    const executor = current.executorForWindow(window) orelse return context;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return context;
    const tab = snapshot.tab(executor.nativeSelectedTabId() orelse snapshot.selected_tab_id) orelse return context;
    for(tab.panes)|pane| if(std.mem.eql(u8,pane.id,executor.nativeSelectedPaneId(tab.id) orelse "")) {
        if(pane.content)|content|context.idea=content.kind==.idea_tree;
    };
    context.panes = @intCast(tab.panes.len);
    context.tabs = @intCast(snapshot.tabs.len);
    return context;
}

/// Native menu copy and suffix come from the shared action catalog.
pub fn shortcutMenuLabel(action: u32, buffer: []u8) [:0]const u8 {
    for (0..shortcuts.catalogCount()) |index| {
        const entry = shortcuts.catalogEntry(index);
        if (entry.action == action) return std.mem.printSentinel(buffer, "{s}…  Ctrl+Shift+{s}", .{
            std.mem.span(entry.label), std.mem.span(entry.key),
        }, 0) catch "Station action";
    }
    return "Station action";
}

pub fn installNativeResizeObserver(window:*Window) void {
    const events=gtk.EventControllerLegacy.new();events.as(gtk.EventController).setPropagationPhase(.capture);
    _=gtk.EventControllerLegacy.signals.event.connect(events,*Window,resizePointerEvent,window,.{});
    window.as(gtk.Widget).addController(events.as(gtk.EventController));
}
fn resizePointerEvent(_: *gtk.EventControllerLegacy,event:*gdk.Event,window:*Window) callconv(.c) c_int {
    if(event.getEventType()==.button_release or event.getEventType()==.touch_end){
        _=window.as(gobject.Object).ref();
        _ = glib.idleAddOnce(resizePointerEnded,window);
    }
    return 0;
}
fn resizePointerEnded(raw:?*anyopaque) callconv(.c) void {
    const window:*Window=@ptrCast(@alignCast(raw orelse return));defer window.as(gobject.Object).unref();
    const current=if(state) |*value| value else return;
    if(current.executorForWindow(window)) |executor| executor.saveNativeSplitRatios() catch |err| current.resources_panel.showError(@errorName(err));
}

pub fn installShortcuts(app: *Application) void {
    shortcuts.install(app);
}

/// Return false for disabled or unavailable commands so Ghostty receives the
/// original key event. The window-level HUD never invents backend actions.
pub fn dispatchWindowShortcut(window: *Window, action: shortcuts.Action) bool {
    const current = if (state) |*value| value else return false;
    const active = activeGhosttyWindow(current.app) orelse return false;
    if (active != window) return false;

    switch (action) {
        .new_chat => { showLgp(current.app); return true; },
        .open_file_browser => {
            toggleFileBrowser(current, window) catch |err| current.resources_panel.showError(@errorName(err));
            return true;
        },
        .open_local_diagnostics => {
            const controller = ensureWindowController(current, window) orelse return false;
            controller.toggleLocalDiagnostics();
            return true;
        },
        .insert_idea_node, .edit_idea_instruction => {return if(current.lgp) |lgp| lgp.ideaInstruction(window,action==.edit_idea_instruction) else false;},
        .open_file_reference => {openSelectedFileInWindow(window);return true;},
        .quote_selection => { return if(current.lgp) |lgp| lgp.quoteSelection(window) else false; },
        .open_inquiry => {return if(current.lgp) |lgp| lgp.openInquiry(window) else false;},
        .open_idea_tree => {
            showIdeaTree(current.app);
            return true;
        },
        .close_focused_pane => {
            const target = current.activeExecutor().closeFocusedPaneTarget(window) orelse
                return true;
            switch (target) {
                .managed => |pane_id| sendControllerRequest(current, 0, .{
                    .remove_pane = .{ .pane_id = pane_id },
                }),
                .native_split => |surface| surface.close(),
            }
            return true;
        },
        .open_columbus => {
            const controller = ensureWindowController(current, window) orelse return false;
            if (!controller.isVisible()) applyControllerSettings(current, controller);
            controller.toggleColumbusSearch();
            return true;
        },
        .control_center_toggle => {
            const controller = ensureWindowController(current, window) orelse return false;
            switch (shortcuts.controlCenterCommand(controller.isVisible(), controller.isCompactLayout())) {
                .open_layout => {
                    applyControllerSettings(current, controller);
                    controller.openCompactLayout();
                },
                .show_sessions => controller.showSessionsFromShortcut(),
                .close => controller.hide(),
            }
            return true;
        },
        .previous_tab, .next_tab => {
            if (current.activeExecutor().nativeWorkspaceSnapshot() == null) return false;
            sendControllerRequest(current, 0, .{ .tab_group = .{
                .operation = if (action == .previous_tab) .previous else .next,
            } });
            return true;
        },
        .focus_previous, .focus_next => {
            if (!current.activeExecutor().canCycleNativeFocus()) return false;
            if (action == .focus_previous) {
                focusPrevious(current.app);
            } else {
                focusNext(current.app);
            }
            return true;
        },
        .focus_pane_number => |number| {
            const borrowed_id = current.activeExecutor().nativeNumberedPaneTarget(number) orelse return false;
            const pane_id = current.allocator.dupe(u8, borrowed_id) catch return false;
            defer current.allocator.free(pane_id);
            sendControllerRequest(current, 0, .{ .activate_pane = .{ .pane_id = pane_id } });
            return true;
        },
        .workspace_mode_toggle => {
            const page = window.getTabView().getSelectedPage() orelse return false;
            return toggleNativeTabMode(current, page);
        },
        .new_shell, .new_codex, .resume_codex, .new_workspace, .rename_workspace, .refresh_sessions => {
            const controller = ensureWindowController(current, window) orelse return false;
            return controller.performApplicationShortcut(action);
        },
    }
}

pub fn dispatchShortcut(app: *Application, action: shortcuts.Action) void {
    switch (action) {
        .open_local_diagnostics, .open_columbus, .control_center_toggle, .previous_tab, .next_tab, .new_shell, .new_codex, .resume_codex, .open_idea_tree, .open_inquiry, .insert_idea_node, .edit_idea_instruction, .quote_selection, .open_file_reference, .open_file_browser, .new_chat, .close_focused_pane => {
            const window = activeGhosttyWindow(app) orelse return;
            _ = dispatchWindowShortcut(window, action);
        },
        .focus_previous => focusPrevious(app),
        .focus_next => focusNext(app),
        .focus_pane_number => |number| focusPaneNumber(app, number),
        .workspace_mode_toggle => {
            const window = activeGhosttyWindow(app) orelse return;
            _ = dispatchWindowShortcut(window, action);
        },
        .new_workspace,
        .rename_workspace,
        .refresh_sessions,
        => if (state) |*current| {
            if (current.app != app) return;
            const window = activeGhosttyWindow(app) orelse return;
            for (current.controllers.items) |controller| {
                if (controller.ownsHostWindow(window)) {
                    _ = controller.performApplicationShortcut(action);
                    return;
                }
            }
        },
    }
}

fn syncFocusCycleActions(current: *State) void {
    const projection = current.controller_model.projection();
    const focus_enabled = current.activeExecutor().canCycleNativeFocus();
    const action_map: *gio.ActionMap = gobject.ext.cast(
        gio.ActionMap,
        current.app,
    ) orelse return;
    for ([_][:0]const u8{
        "polar-focus-previous",
        "polar-focus-next",
    }) |name| {
        setShortcutActionEnabled(action_map, name, focus_enabled);
    }
    for (1..9) |slot| {
        var name_buffer: [32]u8 = undefined;
        const name = std.mem.printSentinel(
            &name_buffer,
            "polar-focus-slot-{d}",
            .{slot}, 0) catch continue;
        const available = current.activeExecutor().nativeNumberedPaneTarget(@intCast(slot));
        setShortcutActionEnabled(action_map, name, available != null);
    }
    setShortcutActionEnabled(
        action_map,
        "polar-workspace-mode",
        current.activeExecutor().nativeSelectedTabId() != null,
    );
    setShortcutActionEnabled(
        action_map,
        "polar-workspace-new",
        projectedActionEnabled(projection, "workspace.create"),
    );
    setShortcutActionEnabled(
        action_map,
        "polar-workspace-rename",
        projectedActionEnabled(projection, "workspace.rename"),
    );
    setShortcutActionEnabled(
        action_map,
        "polar-sessions-refresh",
        if (projection) |value| value.sessions.refresh_action.enabled else false,
    );
}

fn projectedActionEnabled(
    projection: ?*const controller_model.Projection,
    id: []const u8,
) bool {
    const value = projection orelse return false;
    const action = value.action(id) orelse return false;
    return action.enabled;
}

fn setShortcutActionEnabled(
    action_map: *gio.ActionMap,
    name: [:0]const u8,
    enabled: bool,
) void {
    const action: *gio.SimpleAction = gobject.ext.cast(
        gio.SimpleAction,
        action_map.lookupAction(name) orelse return,
    ) orelse return;
    action.setEnabled(@intFromBool(enabled));
}

pub fn deinit(app: *Application) void {
    if (state) |*current| {
        if (current.app != app) return;
        current.deinit();
        state = null;
    }
}

fn wakeApplication(context: ?*anyopaque) void {
    const app: *Application = @ptrCast(@alignCast(context orelse return));
    app.wakeup();
}

fn handleHostFrame(
    current: *State,
    generation: u64,
    payload: []const u8,
    batch: *host_frame_batch.Batch,
) void {
    const kind = protocol.classifyHostFrame(
        current.allocator,
        payload,
        current.identity(),
    ) catch return;
    switch (kind) {
        .registered => {
            var registration = protocol.decodeRegisteredFrame(current.allocator, payload) catch return;
            defer registration.deinit();
            const host_id = registration.value.host_id;
            current.workspace_tabs_enabled = registration.value.supportsWorkspaceTabs();
            current.workspace_tabs_sent = null;
            const versions: protocol.HostControlVersions = registration.value.host_control_versions orelse .{};
            current.controller_model.setConnected(host_id) catch return;
            current.backend_state = .ready;
            current.ssh_startup_notified = false;
            current.resources_panel.setBackendAvailable(true);
            current.settings_panel.setBackendAvailable(true);
            current.codex_window.connected(host_id, versions.codex == 2);
            current.connector_window.connected(host_id, versions.notification == 1, versions.codex == 2);
            if (current.lgp) |lgp| lgp.connected(generation, registration.value.supportsPolarAccess(), host_id, versions.codex == 2);
            current.renderControllers();
            resetControlRefresh(current);
            resetResourcesRefresh(current);
            requestControlProjection(current);
            requestResourcesProjection(current);
            requestSettingsProjection(current);
            sendSessionSubscription(current);
        },
        .application_response => {
            const response_api = protocol.decodeApplicationResponseApi(
                current.allocator,
                payload,
            ) catch return;
            if (response_api == .resources_v1) {
                handleResourcesResponse(current, payload);
                return;
            }
            if (response_api == .settings_v1) {
                handleSettingsResponse(current, payload);
                return;
            }
            if (response_api == .codex_v1) {
                for(current.controllers.items)|controller|{if(controller.connections)|connections|connections.receiveCodex(payload);}
                current.codex_window.receive(payload);
                current.connector_window.receive(payload);
                return;
            }
            if (response_api == .notification_v1) {
                current.connector_window.receive(payload);
                return;
            }
            if (response_api == .columbus_v1) {
                for (current.controllers.items) |controller| if (controller.receiveColumbus(payload)) return;
                return;
            }
            if (response_api == .inbox_v1) {
                handleInboxResponse(current, payload);
                return;
            }
            if(current.backend_page)|page|if(page.receiveHost(payload))return;
            for (current.controllers.items) |controller| if (controller.workspace_manager) |manager| if (manager.transfer.receive(payload)) return;
            for(current.controllers.items)|controller| {
                if(controller.connections)|connections|if(connections.receiveHostTransfer(payload))return;
            }
            var outcome =
                protocol.decodeControlCenterResponseOutcome(
                    current.allocator,
                    payload,
                ) catch return;
            defer outcome.deinit(current.allocator);
            const completes_refresh = if (current.control_refresh_request_id != null)
                std.mem.eql(
                    u8,
                    outcome.request_id,
                    current.control_refresh_request_id.?,
                )
            else
                false;
            if (completes_refresh) {
                current.allocator.free(
                    current.control_refresh_request_id.?,
                );
                current.control_refresh_request_id = null;
            }
            const session_create_response = if (current.pending_control_effects.get(outcome.request_id)) |effect| effect.kind == .session_create else false;
            if (session_create_response) ipc_client.trace(47, outcome.request_id, 0);
            var accepted_session_create_controller: ?u64 = null;
            const response_applied = if (outcome.kind == .structure_accepted)
                true
            else if (current.controller_model.applyApplicationResponse(payload)) applied: {
                if (current.controller_model.projection()) |projection| {
                    notifySshStartup(current);
                    if(current.backend_page)|page|if(page.waiting_registration){
                        if(current.executor.workspace.catalog)|catalog|{
                            const bytes=@import("native_workspace_store.zig").encodeCatalog(current.allocator,catalog.value) catch null;
                            if(bytes)|value|{defer current.allocator.free(value);page.registered(value,projection.connections.polar_instances);}
                        }
                    };
                    for (current.controllers.items) |controller| controller.settings_page.observeAgents(projection);
                    current.executor.applyControlProjection(projection) catch {};
                    for (current.window_executors.items) |executor| executor.applyControlProjection(projection) catch {};
                    if (current.lgp) |lgp| lgp.refreshPaneLabels();
                }
                break :applied true;
            } else |decode_error| failed: {
                const message = std.fmt.allocPrint(
                    current.allocator,
                    "Control Center response could not be decoded: {s}. The installed frontend and Host may be incompatible.",
                    .{@errorName(decode_error)},
                ) catch break :failed false;
                defer current.allocator.free(message);
                current.controller_model.setLocalError(message);
                current.renderControllers();
                break :failed false;
            };
            if (current.pending_control_effects.fetchRemove(
                outcome.request_id,
            )) |pending| {
                releaseCreationReservation(current, pending.value);
                defer current.allocator.free(pending.key);
                defer if (pending.value.selection_json) |json| current.allocator.free(json);
                if (pending.value.kind == .session_registration) {
                    completeRegistration(current, pending.value, outcome) catch |err|
                        placementFailure(current, pending.value.controller_id, pending.value.end_token, outcome.error_message orelse @errorName(err));
                } else if (pending.value.kind == .resume_lookup) {
                    if (controllerById(current, pending.value.controller_id)) |controller| {
                        if (controller.editor_submission == pending.value.end_token and controller.session_create_window != null) {
                            if (outcome.kind == .projection and response_applied) {
                                if (std.json.parseFromSlice(controller_pane.Action, current.allocator, pending.value.selection_json.?, .{})) |parsed_resume| {
                                    defer parsed_resume.deinit();
                                    sendControllerRequestChecked(current, pending.value.controller_id, parsed_resume.value, true);
                                } else |_| controller.sessionCreateRejected("The requested Resume could not be read.");
                            } else controller.sessionCreateRejected(outcome.error_message orelse "The Host could not check the existing Session.");
                        }
                    }
                } else if (pending.value.kind == .quick_create) {
                    _ = completeQuickCreate(current, pending.value, outcome);
                } else if (outcome.kind.accepted() and pending.value.kind == .session_create) {
                    if (completeQuickCreate(current, pending.value, outcome)) {
                        accepted_session_create_controller = pending.value.controller_id;
                    } else if (controllerById(current, pending.value.controller_id)) |controller| {
                        // Retain the exact request ID; Retry consumes the committed receipt.
                        controller.sessionCreateRejected(null);
                    }
                } else if (outcome.kind.accepted() and response_applied) {
                    presentAcceptedControlEffect(
                        current,
                        pending.value,
                        payload,
                        outcome.session,
                    );
                } else {
                    presentRejectedControlEffect(
                        current,
                        pending.value,
                        outcome.error_message,
                        outcome.error_code,
                    );
                    if (pending.value.kind == .session_create) if (controllerById(current, pending.value.controller_id)) |controller| controller.sessionCreationRecovery(payload);
                }
            }
            if (response_applied) {
                current.controller_model.applySessionRuntime(
                    &current.session_cache,
                );
                current.renderControllers();
            }
            if (accepted_session_create_controller) |controller_id| {
                if (controllerById(current, controller_id)) |controller| {
                    const revision = if (current.controller_model.projection()) |projection| projection.control_revision else 0;
                    ipc_client.trace(48, outcome.request_id, revision);
                    if (@import("../../../polar_station_trace.zig").enabled()) @import("frame_trace.zig").observeControl(controller.host_window.as(gtk.Widget), revision);
                    controller.sessionCreateAccepted();
                }
            }
            if (outcome.kind == .structure_accepted or
                outcome.kind == .structure_conflict)
            {
                requestControlProjection(current);
            }
            if (completes_refresh and
                current.control_refresh.complete() == .request_projection)
            {
                emitControlProjectionRequest(current);
            }
        },
        .application_state_changed => {
            const change = protocol.decodeApplicationStateChange(
                current.allocator,
                payload,
            ) catch return;
            if (change.api == .control_center_v1) {
                if (current.control_refresh.observe(
                    change.state_revision,
                ) == .request_projection) {
                    emitControlProjectionRequest(current);
                }
            } else if (change.api == .resources_v1) {
                var browsers=current.file_browsers.valueIterator();
                while(browsers.next())|entry|entry.pane.transfersChanged();
                if(current.resources_refresh.observe(change.state_revision)==.request_projection)emitResourcesProjectionRequest(current);
            } else if (change.api == .columbus_v1) {
                for(current.controllers.items)|controller| controller.columbusChanged();
            } else if (change.api == .codex_v1) {
                current.codex_window.changed();
                for (current.controllers.items) |controller| controller.codexRestartStatusChanged();
                if (current.control_refresh.request() == .request_projection) emitControlProjectionRequest(current);
            } else if (change.api == .notification_v1) {
                current.connector_window.changed();
            } else if (change.api == .settings_v1) {
                requestSettingsProjection(current);
            }
        },
        .session_feed_snapshot => {
            current.session_cache.applySnapshot(payload) catch {
                sendSessionSubscription(current);
                return;
            };
            observeNativeInboxAttention(current);
            batch.requestSessionProjection();
        },
        .session_feed_event => {
            const observe = current.session_cache.applyFeedChange(payload) catch {
                sendSessionSubscription(current);
                return;
            };
            if (observe) observeNativeInboxAttention(current);
            batch.requestSessionProjection();
        },
        .workspace_relay => handleWorkspaceRelay(current, payload),
        .response => {},
        .frontend_execute => beginSessionShow(current, generation, payload),
        .ping => {
            const nonce = protocol.decodePingNonce(current.allocator, payload) catch return;
            const response = protocol.encodePong(current.allocator, nonce) catch return;
            defer current.allocator.free(response);
            current.client.sendJson(response) catch {};
        },
    }
}

fn sessionShowError(current:*State, dispatch:[]const u8, message:[]const u8) void {
    const payload=std.json.Stringify.valueAlloc(current.allocator,.{.type="frontend_ack",.dispatch_id=dispatch,.result=.{.type="error",.@"error"=.{.code="session_view_failed",.message=message,.retryable=false}}},.{}) catch return;
    defer current.allocator.free(payload);current.client.sendJson(payload) catch {};
}

pub fn activateSessionLocation(workspace_id: []const u8, pane_id: []const u8, catalog_source: ?*controller_pane.Controller) !void {
    const current = if (state) |*running| running else return error.PaneUnavailable;
    const executor = if (executorShowsWorkspace(&current.executor, workspace_id)) &current.executor else blk: {
        for (current.window_executors.items) |candidate| {
            if (executorShowsWorkspace(candidate, workspace_id)) break :blk candidate;
        }
        return error.PaneUnavailable;
    };
    const workspace = executor.nativeWorkspaceSnapshot() orelse return error.PaneUnavailable;
    if (workspace.pane(pane_id) == null) return error.PaneUnavailable;
    const target = try current.allocator.dupe(u8, pane_id);
    defer current.allocator.free(target);
    _ = try executor.applyNativeWorkspaceAction(.{ .activate_pane = .{ .pane_id = target } });
    if (catalog_source) |source| source.collapseSessionLayout();
    if (executor.managed_window) |window| {
        if (catalog_source) |source| {
            if (windowController(current, window)) |destination| {
                if (destination != source) destination.collapseSessionLayout();
            }
        }
        window.as(gtk.Window).present();
    }
    current.renderControllers();
    if (catalog_source != null) executor.refocusSessionPane(target);
}

fn executorShowsWorkspace(executor: *presentation_executor.Executor, workspace_id: []const u8) bool {
    const workspace = executor.nativeWorkspaceSnapshot() orelse return false;
    return std.mem.eql(u8, workspace.workspace_id, workspace_id);
}

fn sessionViewExecutor(current: *State, preferred: *presentation_executor.Executor, target: []const u8, session: []const u8) ?*presentation_executor.Executor {
    if (preferred.hasSessionView(target, session)) return preferred;
    if (current.executor.hasSessionView(target, session)) return &current.executor;
    for (current.window_executors.items) |candidate| {
        if (candidate.hasSessionView(target, session)) return candidate;
    }
    return null;
}

fn beginSessionShow(current:*State,generation:u64,payload:[]const u8) void {
    const Frame=struct{dispatch_id:[]const u8,execution_target:[]const u8,action:struct{type:[]const u8,session:?[]const u8=null}};
    const parsed=std.json.parseFromSlice(Frame,current.allocator,payload,.{.ignore_unknown_fields=true}) catch return;
    defer parsed.deinit();const frame=parsed.value;
    if(!std.mem.eql(u8,frame.action.type,"show_session")) {sessionShowError(current,frame.dispatch_id,"Unsupported client action");return;}
    const session=frame.action.session orelse {sessionShowError(current,frame.dispatch_id,"Missing Session");return;};
    if(current.pending_session_show) |pending| {
        if(pending.deadline>@as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toMilliseconds()))) {sessionShowError(current,frame.dispatch_id,"Another Session view is opening");return;}
        pending.deinit(current.allocator);current.pending_session_show=null;
    }
    const active = current.activeExecutor();
    const executor = sessionViewExecutor(current, active, frame.execution_target, session) orelse active;
    const view=executor.showSession(frame.execution_target,session) catch |err| {sessionShowError(current,frame.dispatch_id,@errorName(err));return;};
    const a=current.allocator;
    // The bounded native transaction lives until an existing content-completion event.
    var owned:std.ArrayList([]const u8)=.empty; defer owned.deinit(a);
    inline for(.{frame.dispatch_id,view.workspace,view.tab,view.pane,frame.execution_target,session}) |value| {
        const copy=a.dupe(u8,value) catch {for(owned.items)|item|a.free(item);return;};
        owned.append(a,copy) catch {a.free(copy);for(owned.items)|item|a.free(item);return;};
    }
    const window=std.fmt.allocPrint(a,"gtk-{d}",.{executor.managed_window.?.as(gtk.ApplicationWindow).getId()}) catch {for(owned.items)|item|a.free(item);return;};
    current.pending_session_show=.{.dispatch=owned.items[0],.workspace=owned.items[1],.tab=owned.items[2],.pane=owned.items[3],.execution=owned.items[4],.session=owned.items[5],.window=window,.generation=generation,.deadline=@as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toMilliseconds()))+7000,.reused=view.reused};
    current.native_dirty=true;current.app.wakeup();completeSessionShow(current);
}
fn completeSessionShow(current:*State) void {
    const pending=current.pending_session_show orelse return;
    if(pending.generation!=current.client.currentGeneration() or pending.deadline<@as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toMilliseconds()))) {
        pending.deinit(current.allocator);current.pending_session_show=null;return;
    }
    const executor=current.executorForWorkspace(pending.workspace) orelse {sessionShowError(current,pending.dispatch,"Window closed");pending.deinit(current.allocator);current.pending_session_show=null;return;};
    switch(executor.terminalViewState(pending.pane,pending.execution,pending.session)) {
        .pending=>return,
        .unavailable=>sessionShowError(current,pending.dispatch,"Terminal view unavailable"),
        .ready=>{
            const payload=std.json.Stringify.valueAlloc(current.allocator,.{.type="frontend_ack",.dispatch_id=pending.dispatch,.result=.{.type="session_shown",.view=.{.window_id=pending.window,.tab_id=pending.tab,.pane_id=pending.pane,.reused=pending.reused}}},.{}) catch return;
            defer current.allocator.free(payload);current.client.sendJson(payload) catch {};
        },
    }
    pending.deinit(current.allocator);current.pending_session_show=null;
}

fn notificationActivated(_: *gio.SimpleAction, parameter: ?*glib.Variant, app: *Application) callconv(.c) void {
    const current = if (state) |*value| value else return;
    if (current.app != app) return;
    const target = std.mem.span((parameter orelse return).getString(null));
    const parsed = std.json.parseFromSlice(attention_interaction.Notice, current.allocator, target, .{ .allocate = .alloc_always }) catch return;
    var retained = false;
    defer if (!retained) parsed.deinit();
    const notice = parsed.value;
    const executor = current.executorForWorkspace(notice.workspace_id) orelse return;
    const window = executor.managed_window orelse return;
    const controller = ensureWindowController(current, window) orelse return;
    retained = controller.presentAttention(parsed);
}

fn notifyInboxAttention(current: *State) void {
    const page = current.inbox_model.page() orelse return;
    var visible: std.ArrayList([]const u8) = .empty;
    defer visible.deinit(current.allocator);
    for (current.controllers.items) |controller| {
        if (controller.isVisible() and controller.active_tab == .layout and !controller.sessions_visible and controller.host_window.as(gtk.Widget).getVisible() != 0) {
            if (current.controllerExecutor(controller.controller_id)) |executor| {
                if (executor.nativeWorkspaceSnapshot()) |workspace| visible.append(current.allocator, workspace.workspace_id) catch return;
            }
        }
    }
    const settings_projection = current.settings_model.projection();
    const output = current.attention_engine.dispatch(current.allocator, .{ .type = "messages", .messages = page.messages,
        .visible_workspaces = visible.items, .enabled = if (settings_projection) |v| v.attention.system_notifications_enabled else false }) catch return;
    defer output.deinit();
    for (output.value.notify) |notice| {
        const notification = gio.Notification.new("Polar Station");
        defer notification.unref();
        notification.setBody("A session needs your attention.");
        const icon = gio.ThemedIcon.new("com.polarealm.PolarStation");
        defer icon.unref();
        notification.setIcon(icon.as(gio.Icon));
        const target = std.json.Stringify.valueAlloc(current.allocator, notice, .{}) catch continue;
        defer current.allocator.free(target);
        const action = current.allocator.dupeSentinel(u8, target, 0) catch continue;
        defer current.allocator.free(action);
        notification.setDefaultActionAndTargetValue("app.polar-station-inbox", glib.Variant.newString(action));
        const id = std.fmt.allocPrintSentinel(current.allocator, "polar-station-attention-{s}", .{notice.workspace_id}, 0) catch continue;
        defer current.allocator.free(id);
        current.app.as(gio.Application).sendNotification(id, notification);
    }
}

fn observeNativeInboxAttention(current: *State) void {
    const catalog = current.activeExecutor().nativeWorkspaceCatalog() orelse return;
    var arena = std.heap.ArenaAllocator.init(current.allocator);
    defer arena.deinit();
    const alloc = arena.allocator();
    var observations: std.ArrayList(attention_interaction.Observation) = .empty;
    for (catalog.workspaces) |workspace| {
        for (workspace.tabs) |tab| for (tab.panes) |pane| {
            const attention = current.session_cache.attention(pane.execution_target_id, pane.tmux_session_id) orelse continue;
            if (attention.primary_source == .program_status) continue;
            const token = std.fmt.allocPrint(alloc, "{s}:{d}", .{ workspace.workspace_id, workspace.workspace_revision }) catch return;
            observations.append(alloc, .{ .origin = .{
                .workspace_id = workspace.workspace_id, .tab_id = tab.id, .pane_id = pane.id,
                .execution_target_id = pane.execution_target_id, .tmux_session_id = pane.tmux_session_id,
                .consumer_generation = workspace.workspace_revision, .native_recovery_token = token,
            }, .state = attention.state, .freshness = attention.freshness, .attention_since_ms = attention.attention_since_ms }) catch return;
        };
    }
    const output = current.attention_engine.dispatch(alloc, .{ .type = "observe", .observations = observations.items }) catch return;
    defer output.deinit();
    for (output.value.observe) |origin| {
        const request_id = nextRequestId(current) orelse continue;
        defer current.allocator.free(request_id);
        const payload = inbox.encodeObserveAttention(alloc, request_id, origin) catch continue;
        current.client.sendJson(payload) catch continue;
    }
}

fn handleWorkspaceRelay(current: *State, payload: []const u8) void {
    var request = workspace_relay.decode(
        current.allocator,
        payload,
    ) catch |decode_error| {
        std.log.err(
            "Polar Station rejected invalid Workspace relay: {s}",
            .{@errorName(decode_error)},
        );
        return;
    };
    var queued = false;
    defer if (!queued) request.deinit();

    const requested_workspace = workspace_relay.scopeWorkspaceId(&request) catch null;
    const executor = if (requested_workspace) |id| current.executorForWorkspace(id) orelse current.activeExecutor() else current.activeExecutor();
    const initial_catalog = executor.nativeWorkspaceCatalog() orelse {
        sendWorkspaceRelayError(
            current,
            &request,
            0,
            "desktop_workspace_unavailable",
            "Polar Station has not loaded its native Workspace",
            true,
        );
        return;
    };
    const initial = initial_catalog.selected() orelse {
        sendWorkspaceRelayError(
            current,
            &request,
            initial_catalog.catalog_revision,
            "desktop_workspace_unavailable",
            "Polar Station has not selected a native Workspace",
            true,
        );
        return;
    };
    const initial_revision = initial.workspace_revision;
    const scope_workspace_id = workspace_relay.scopeWorkspaceId(
        &request,
    ) catch {
        sendWorkspaceRelayError(
            current,
            &request,
            initial_revision,
            "workspace_relay_invalid",
            "The relayed Workspace scope is invalid",
            false,
        );
        return;
    };
    const scoped_workspace = if (scope_workspace_id) |workspace_id| blk: {
        for (initial_catalog.workspaces) |workspace| {
            if (std.mem.eql(u8, workspace_id, workspace.workspace_id)) {
                break :blk workspace;
            }
        }
        sendWorkspaceRelayError(
            current,
            &request,
            initial_catalog.catalog_revision,
            "workspace_not_found",
            "The native Workspace does not exist",
            false,
        );
        return;
    } else initial;
    if (scope_workspace_id) |workspace_id| {
        if (!std.mem.eql(u8, workspace_id, initial.workspace_id) and
            !request.command.isRead())
        {
            sendWorkspaceRelayError(
                current,
                &request,
                initial_revision,
                "workspace_not_found",
                "The native Workspace does not exist",
                false,
            );
            return;
        }
    }
    if (!request.acceptsRevisions(
        initial_catalog.catalog_revision,
        scoped_workspace.workspace_revision,
    )) {
        sendWorkspaceRelayError(
            current,
            &request,
            if (scope_workspace_id == null)
                initial_catalog.catalog_revision
            else
                scoped_workspace.workspace_revision,
            "workspace_revision_conflict",
            "The native Workspace changed; refresh and retry",
            true,
        );
        return;
    }

    if (!request.command.isRead() and current.pending_relay != null) {
        sendWorkspaceRelayError(current, &request, initial_revision, "workspace_busy", "An earlier Workspace edit is pending", true);
        return;
    }
    const admitted = current.executor.persistence_revision;
    applyWorkspaceRelayCommand(current, executor, &request, initial) catch |apply_error| {
        const revision = if (executor.nativeWorkspaceSnapshot()) |snapshot|
            snapshot.workspace_revision
        else
            initial_revision;
        const failure = workspaceRelayFailure(apply_error);
        sendWorkspaceRelayError(
            current,
            &request,
            revision,
            failure.code,
            failure.message,
            failure.retryable,
        );
        return;
    };

    if (current.executor.persistence_revision != admitted) {
        current.pending_relay = .{ .request = request, .revision = current.executor.persistence_revision, .initial = initial_revision };
        queued = true;
        return;
    }
    sendCommittedRelay(current, &request, initial_revision, executor.nativeWorkspaceCatalog());
}

fn completePendingRelay(current: *State, failed: bool) void {
    var pending = current.pending_relay orelse return;
    if (current.executor.acknowledged_revision != pending.revision) return;
    current.pending_relay = null;
    defer pending.request.deinit();
    if (failed) {
        sendWorkspaceRelayError(current, &pending.request, pending.initial, "workspace_update_failed", "Workspace update failed. Refresh before retrying.", true);
        return;
    }
    var result = current.executor.nativeWorkspaceCatalog();
    if (workspace_relay.scopeWorkspaceId(&pending.request) catch null) |id| {
        if (result) |*catalog| catalog.selected_workspace_id = id;
    }
    sendCommittedRelay(current, &pending.request, pending.initial, result);
}

fn sendCommittedRelay(current: *State, request: *const workspace_relay.Request, initial_revision: u64,
    catalog: ?@import("native_workspace_store.zig").Catalog) void {
    const accepted_catalog = catalog orelse {
        sendWorkspaceRelayError(
            current,
            request,
            initial_revision,
            "desktop_workspace_unavailable",
            "Polar Station lost its native Workspace",
            true,
        );
        return;
    };
    const response = workspace_relay.encodeSuccess(
        current.allocator,
        request,
        accepted_catalog,
        &current.session_cache,
    ) catch return;
    defer current.allocator.free(response);
    current.client.sendJson(response) catch {};
    if (request.command != .get_session_tabs) current.renderControllers();
}

fn applyWorkspaceRelayCommand(
    current: *State,
    executor: *presentation_executor.Executor,
    request: *const workspace_relay.Request,
    snapshot: @import("workspace_rendering.zig").Snapshot,
) !void {
    switch (request.command) {
        .get_catalog, .get_workspace, .get_session_tabs, .open => {},
        else => for (current.controllers.items) |controller| controller.prepareTerminalFocus(false),
    }
    switch (request.command) {
        .get_catalog, .get_workspace, .get_session_tabs, .open => {},
        .repair => try executor.repairNativeWorkspace(),
        .select_workspace => |workspace_id| {
            _ = try executor.applyNativeWorkspaceAction(
                .{ .select_workspace = .{ .workspace_id = workspace_id } },
            );
        },
        .select_tab => |tab_id| {
            _ = snapshot.tab(tab_id) orelse return error.TabNotFound;
            if (!std.mem.eql(u8, tab_id, snapshot.selected_tab_id)) {
                _ = try executor.applyNativeWorkspaceAction(
                    .{ .select_tab = .{ .tab_id = tab_id } },
                );
            }
        },
        .set_display_mode => |value| {
            const tab = snapshot.tab(value.tab_id) orelse
                return error.TabNotFound;
            if (tab.display_mode != value.display_mode) {
                _ = try executor.applyNativeWorkspaceAction(
                    .{ .toggle_display_mode = .{ .tab_id = value.tab_id } },
                );
            }
        },
        .select_focus_pane => |value| {
            const tab = snapshot.tab(value.tab_id) orelse
                return error.TabNotFound;
            _ = tab.pane(value.pane_id) orelse return error.PaneNotFound;
            _ = try executor.applyNativeWorkspaceAction(
                .{ .activate_pane = .{ .pane_id = value.pane_id } },
            );
        },
        .focus_previous => {
            const pane_id = try executor.nativeFocusCycleTarget(
                .previous,
            ) orelse return error.PaneNotFound;
            _ = try executor.applyNativeWorkspaceAction(
                .{ .activate_pane = .{ .pane_id = pane_id } },
            );
        },
        .focus_next => {
            const pane_id = try executor.nativeFocusCycleTarget(
                .next,
            ) orelse return error.PaneNotFound;
            _ = try executor.applyNativeWorkspaceAction(
                .{ .activate_pane = .{ .pane_id = pane_id } },
            );
        },
        .focus_sidebar_slot => |slot| {
            const tab = snapshot.tab(snapshot.selected_tab_id) orelse
                return error.TabNotFound;
            if (tab.display_mode != .focus or
                slot >= tab.visual_pane_ids.len)
            {
                return error.PaneNotFound;
            }
            _ = try executor.applyNativeWorkspaceAction(
                .{ .activate_pane = .{
                    .pane_id = tab.visual_pane_ids[slot],
                } },
            );
        },
    }
}

const WorkspaceRelayFailure = struct {
    code: []const u8,
    message: []const u8,
    retryable: bool,
};

fn workspaceRelayFailure(apply_error: anyerror) WorkspaceRelayFailure {
    return switch (apply_error) {
        error.WorkspaceNotFound => .{
            .code = "workspace_not_found",
            .message = "The native Workspace does not exist",
            .retryable = false,
        },
        error.TabNotFound => .{
            .code = "tab_not_found",
            .message = "The native Tab does not exist",
            .retryable = false,
        },
        error.PaneNotFound => .{
            .code = "pane_not_found",
            .message = "The native Pane does not exist",
            .retryable = false,
        },
        else => .{
            .code = "desktop_workspace_apply_failed",
            .message = "The native Workspace change could not be applied",
            .retryable = true,
        },
    };
}

fn sendWorkspaceRelayError(
    current: *State,
    request: *const workspace_relay.Request,
    revision: u64,
    code: []const u8,
    message: []const u8,
    retryable: bool,
) void {
    const response = workspace_relay.encodeError(
        current.allocator,
        request,
        revision,
        code,
        message,
        retryable,
    ) catch return;
    defer current.allocator.free(response);
    current.client.sendJson(response) catch {};
}

fn sendSessionSubscription(current: *State) void {
    const payload = current.session_cache.encodeSubscription(
        current.allocator,
    ) catch return;
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch {};
}

fn controllerPaneDrop(
    context: ?*anyopaque,
    controller_id: u64,
    drop: @import("pane_interaction.zig").PaneDrop,
) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    const controller = controllerById(current, controller_id) orelse return;
    for (current.controllers.items) |item| item.prepareTerminalFocus(false);
    const executor = current.controllerExecutor(controller_id) orelse return;
    const changed = executor.applyPaneDrop(drop) catch |err| {
        std.log.warn("Polar Station Pane drop rejected: {s}", .{@errorName(err)});
        current.renderControllers();
        controller.reportPaneDropError(err);
        return;
    };
    if (changed) {
        std.log.info("Polar Station native Pane drop committed", .{});
        current.renderControllers();
    }
}

fn controllerAction(
    context: ?*anyopaque,
    controller_id: u64,
    action: controller_pane.Action,
) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    presentAuxiliaryImmediately(current, controller_id, action);
    sendControllerRequest(current, controller_id, action);
}

fn presentAuxiliaryImmediately(
    current: *State,
    controller_id: u64,
    action: controller_pane.Action,
) void {
    const controller = controllerById(current, controller_id) orelse return;
    if (action == .cancel_session_editor) {
        var pending = current.pending_control_effects.iterator();
        while (pending.next()) |entry| {
            if (entry.value_ptr.controller_id != controller_id or entry.value_ptr.kind != .session_editor) continue;
            const meta = std.json.parseFromSlice(struct { kind: []const u8, generation: u64 }, current.allocator, entry.value_ptr.selection_json orelse continue, .{}) catch continue;
            defer meta.deinit();
            if (std.mem.eql(u8, meta.value.kind, if (action.cancel_session_editor.ending) "shared_end" else "shared_editor") and meta.value.generation == action.cancel_session_editor.token) current.client.cancelRequest(entry.key_ptr.*);
        }
        return;
    }
    switch (action) {
        .invoke_action => |value| {
            if (std.mem.eql(u8, value.action_id, "resources.open")) {
                controller.openSettings(.{.page="resources"});
                requestResourcesProjection(current);
            } else if (std.mem.eql(
                u8,
                value.action_id,
                "iphone.open",
            )) {
                controller.presentAcceptedAuxiliary(.iphone);
            }
        },
        else => {},
    }
}

fn pendingControlEffect(
    controller_id: u64,
    action: controller_pane.Action,
) ?PendingControlEffect {
    const kind: ?PendingControlEffectKind = switch (action) {
        .invoke_action => null,
        .update_connection, .check_connection => .connection_update,
        .set_workspace_ssh_target => .ssh_target,
        .create_session, .create_codex_session, .create_agent_session => .session_create,
        .restart_codex => .session_restart,
        .rename_session, .rename_agent_session => .session_rename,
        .kill_session, .end_agent_session => .session_kill,
        .session_editor => .session_editor,
        .use_existing_session => .session_replacement,
        .retire_lost_session => .session_retirement,
        else => null,
    };
    return .{
        .kind = kind orelse return null,
        .controller_id = controller_id,
    };
}

fn controllerById(
    current: *State,
    controller_id: u64,
) ?*controller_pane.Controller {
    for (current.controllers.items) |controller| {
        if (controller.controller_id == controller_id and
            !controller.isOrphaned())
        {
            return controller;
        }
    }
    return null;
}

fn presentAcceptedControlEffect(
    current: *State,
    effect: PendingControlEffect,
    payload: []const u8,
    registered: ?controller_model.SessionIdentity,
) void {
    if (effect.kind == .diagnostics) { diagnosticsComplete(current, effect.controller_id, effect.end_token, payload, null); return; }
    const controller = controllerById(
        current,
        effect.controller_id,
    ) orelse return;
    switch (effect.kind) {
        .connection_update => controller.connectionResult(null),
        .ssh_target => controller.sshTargetAccepted(),
        .quick_create => {},
        .session_create, .session_restart => controller.sessionCreateAccepted(),
        .session_registration, .resume_lookup => unreachable,
        .session_rename => controller.renameAccepted(),
        .session_kill => controller.sessionEndResult(effect.end_token, null),
        .diagnostics => unreachable,
        .session_editor => controller.sessionEditorResult(effect.selection_json orelse return, payload),
        .session_retirement => {},
        .session_replacement => {
            const json = effect.selection_json orelse return;
            const parsed = std.json.parseFromSlice(control_center_intent.SessionReplacementSelection, current.allocator, json, .{}) catch return;
            defer parsed.deinit();
            const executor = current.controllerExecutor(effect.controller_id) orelse return;
            const stable = registered orelse {
                current.controller_model.setLocalError("The Host did not register the replacement. Refresh Sessions.");
                return;
            };
            if (!std.mem.eql(u8, stable.execution_target_id, parsed.value.execution_target_id) or
                !std.mem.startsWith(u8, stable.tmux_session_id, "station-session-")) {
                current.controller_model.setLocalError("Invalid replacement Session.");
                return;
            }
            var selection = parsed.value;
            selection.replacement.tmux_session_id = stable.tmux_session_id;
            if (executor.nativeWorkspaceSnapshot()) |workspace| {
                if (std.mem.eql(u8, workspace.workspace_id, selection.workspace_id) and
                    workspace.sessionPane(selection.execution_target_id, selection.tmux_session_id) != null)
                {
                    if (workspace.preferredSessionPane(selection.replacement.execution_target_id, selection.replacement.tmux_session_id)) |pane| {
                        activateSessionLocation(selection.workspace_id, pane.id, controller) catch |err| {
                            current.controller_model.setLocalError(@errorName(err));
                            current.renderControllers();
                        };
                        return;
                    }
                }
            }
            _ = executor.applyNativeWorkspaceAction(.{ .use_existing_session = selection }) catch |err| {
                current.controller_model.setLocalError(if (err == error.WorkspaceChanged) "The selected Workspace changed. Choose the Session again." else "The Workspace could not be saved; the lost record was kept.");
                current.renderControllers();
                return;
            };
            sendControllerRequest(current, effect.controller_id, .{ .retire_lost_session = parsed.value });
        },
    }
}

fn presentRejectedControlEffect(
    current: *State,
    effect: PendingControlEffect,
    message: ?[]const u8,
    code: ?[]const u8,
) void {
    if (effect.kind == .quick_create) {
        reportQuickCreateError(current, message orelse "Creation result is unknown. Refresh Sessions before retrying.");
        return;
    }
    if (effect.kind == .diagnostics) { diagnosticsComplete(current, effect.controller_id, effect.end_token, null, message); return; }
    const controller = controllerById(current, effect.controller_id) orelse return;
    switch (effect.kind) {
        .quick_create => unreachable,
        .connection_update => controller.connectionResult(message orelse "Connection save failed."),
        .ssh_target => controller.sshTargetRejected(),
        .session_create => controller.sessionCreateRejected(message),
        .session_restart => controller.sessionCreateRejected(message orelse "Restart result is unknown. Refresh before retrying."),
        .session_registration => placementFailure(current, effect.controller_id, effect.end_token, message orelse "Session registration interrupted. Refresh Sessions."),
        .resume_lookup => {
            if (controller.editor_submission == effect.end_token and controller.session_create_window != null)
                controller.sessionCreateRejected(message orelse "The Host could not check the existing Session.");
        },
        .session_rename => controller.renameRejected(message),
        .session_kill => controller.sessionEndResult(effect.end_token, message orelse "Session end result is unknown. Refresh before retrying."),
        .diagnostics => unreachable,
        .session_editor => controller.sessionEditorFailure(effect.selection_json orelse return, message orelse "The Station Host connection was interrupted. Retry the request.", code),
        .session_replacement => current.controller_model.setLocalError(message orelse "Session replacement did not complete. Refresh Sessions before retrying."),
        .session_retirement => {
            const text = std.fmt.allocPrint(current.allocator, "Workspace saved; the lost record could not be removed. {s}", .{message orelse "Refresh Sessions before retrying."}) catch return;
            defer current.allocator.free(text);
            current.controller_model.setLocalError(text);
        },
    }
}

fn rejectPendingControlEffect(
    current: *State,
    effect: PendingControlEffect,
) void {
    releaseCreationReservation(current, effect);
    presentRejectedControlEffect(current, effect, null, null);
}

fn rejectAllPendingControlEffects(current: *State) void {
    var iterator = current.pending_control_effects.valueIterator();
    while (iterator.next()) |effect| {
        rejectPendingControlEffect(current, effect.*);
    }
    clearPendingControlEffects(current);
}

fn clearPendingControlEffects(current: *State) void {
    var iterator = current.pending_control_effects.iterator();
    while (iterator.next()) |entry| {
        releaseCreationReservation(current, entry.value_ptr.*);
        current.allocator.free(entry.key_ptr.*);
        if (entry.value_ptr.selection_json) |json| current.allocator.free(json);
    }
    current.pending_control_effects.clearRetainingCapacity();
}

fn sendControllerRequest(
    current: *State,
    controller_id: u64,
    action: controller_pane.Action,
) void {
    sendControllerRequestChecked(current, controller_id, action, false);
}

fn sendControllerRequestChecked(current: *State, controller_id: u64, action: controller_pane.Action, resume_checked: bool) void {
    if (current.quitting) return;
    const executor = current.controllerExecutor(controller_id) orelse return;
    if (action == .invoke_action and (std.mem.eql(u8, action.invoke_action.action_id, "workspace.window.new") or std.mem.eql(u8, action.invoke_action.action_id, "native.open_local_terminal"))) {
        var decision = executor.lifecycleDecision("new_window", null) catch return;
        defer decision.deinit();
        if (decision.value.@"error") |message| { current.controller_model.setLocalError(message); current.renderControllers(); return; }
        current.pending_unbound_windows += 1;
        _ = current.app.performAction(.app, .new_window, {}) catch |err| {
            current.pending_unbound_windows -|= 1;
            current.controller_model.setLocalError(@errorName(err));
            current.renderControllers();
            return;
        };
        return;
    }
    if (action == .invoke_action) {
        const id = action.invoke_action.action_id;
        if (std.mem.eql(u8, id, "window.close") or std.mem.eql(u8, id, "workspace.detach")) {
            if (executor.managed_window) |window| window.as(gtk.Window).close();
            return;
        }
        if (std.mem.eql(u8, id, "workspace.archive") or std.mem.eql(u8, id, "workspace.unarchive")) {
            const target = action.invoke_action.confirmation_id orelse return;
            executor.archiveOrRestore(std.mem.eql(u8, id, "workspace.archive"), target) catch |err| {
                current.controller_model.setLocalError(@errorName(err)); current.renderControllers();
            };
            return;
        }
        if (std.mem.eql(u8, id, "workspace.delete")) {
            current.controller_model.setLocalError("Workspaces cannot be deleted. Use Archive Workspace."); current.renderControllers(); return;
        }
    }
    if (action == .create_workspace or action == .select_workspace) {
        var decision = executor.lifecycleDecision(if (action == .create_workspace) "create" else "open",
            if (action == .select_workspace) action.select_workspace.workspace_id else null) catch return;
        defer decision.deinit();
        if (decision.value.@"error") |message| { current.controller_model.setLocalError(message); current.renderControllers(); return; }
    }
    if (action == .select_workspace) {
        if (current.executorForWorkspace(action.select_workspace.workspace_id)) |owner| {
            if (owner != executor) {
                if (owner.managed_window) |window| { window.as(gtk.Window).present(); return; }
            }
        }
    }
    switch (action) {
        .open_codex_thread => |value| { current.codex_window.presentOriginal(value.owner, value.binding); return; },
        .open_inbox_session => |value| {
            if (executor.nativePaneIdForSession(value.execution_target_id, value.tmux_session_id)) |pane| {
                sendControllerRequest(current, controller_id, .{ .activate_pane = .{ .pane_id = pane } });
            } else {
                sendControllerRequest(current, controller_id, .{ .toggle_session_assignment = .{
                    .execution_target_id = value.execution_target_id, .tmux_session_id = value.tmux_session_id, .focus_new = true,
                } });
            }
            return;
        },
        .open_codex_settings => {
            const controller=controllerById(current,controller_id) orelse return;
            const machine=if(controller.connections) |connections| connections.selectedMachineId() else "local";
            controller.openSettings(.{.page="connections",.target=machine,.section="codex"});
            return;
        },
        .open_codex_sessions => |value| {
            current.codex_window.presentAllForTarget(value.target_id);
            return;
        },
        .open_codex => |value| {
            current.codex_window.present(.{ .execution_target = value.execution_target_id, .tmux_session_id = value.tmux_session_id });
            return;
        },
        .columbus_search => |search| {
            if(std.mem.eql(u8,search.kind,"search")){
                sendColumbus(current,controller_id,.{.kind="search",.query=search.query,.offset=search.offset,.limit=30});
            }else if(std.mem.eql(u8,search.kind,"explorer")){
                const controller=controllerById(current,controller_id) orelse return;
                if(controller.columbus_page)|page|if(std.mem.eql(u8,page.value.response.result.kind,"answer")){
                    if (page.value.response.result.view_id.len > 0) {
                        controller.columbus_page_generation = controller.columbus_generation;
                        const supported = if (page.value.response.result.display) |display| display.result_page_version == 1 else false;
                        if(controller.columbus_result_socket)|old|controller.allocator.free(old);
                        controller.columbus_result_socket=if(supported) controller.allocator.dupe(u8,current.client.socket_path) catch null else null;
                        const kind:[]const u8=if(controller.columbus_result_socket!=null) "review_result_page" else "review_explorer";
                        sendColumbus(current,controller_id,.{.kind=kind,.view_id=page.value.response.result.view_id});return;
                    }
                    var sources:std.ArrayList(controller_pane.Controller.ColumbusSource)=.empty;
                    defer sources.deinit(current.allocator);
                    for(page.value.response.result.hits)|hit|sources.append(current.allocator,hit.source) catch return;
                    sendColumbus(current,controller_id,.{.kind="explorer",.query=search.query,.sources=sources.items});return;
                };
                sendColumbus(current,controller_id,.{.kind="explorer",.query=search.query,.sources=&.{}});
            }else if(std.mem.eql(u8,search.kind,"prepare_search")){
                const controller=controllerById(current,controller_id) orelse return;
                sendColumbus(current,controller_id,.{.kind=search.kind,.query=search.query,.target=controller.columbus_filing_target});
            }else sendColumbus(current,controller_id,.{.kind=search.kind,.query=search.query});
            return;
        },
        .columbus_chunk => |chunk| {sendColumbus(current,controller_id,.{.kind="explorer_chunk",.digest=chunk.digest,.offset=chunk.offset});return;},
        .inbox_reply => |value| {
            const request_id = nextRequestId(current) orelse return;
            defer current.allocator.free(request_id);
            const payload = inbox.encodeReply(current.allocator, request_id, value.message_id, value.revision, value.reply) catch return;
            defer current.allocator.free(payload);
            current.client.sendJson(payload) catch {};
            return;
        },
        .inbox_edit_draft => |value| {
            const request_id = nextRequestId(current) orelse return;
            defer current.allocator.free(request_id);
            const payload = inbox.encodeEditDraft(current.allocator, request_id, value.message_id, value.revision, value.draft) catch return;
            defer current.allocator.free(payload);
            current.client.sendJson(payload) catch {};
            return;
        },
        .inbox_approve => |value| {
            const request_id = nextRequestId(current) orelse return;
            defer current.allocator.free(request_id);
            const nonce = std.fmt.allocPrint(current.allocator, "linux-approval-{d}-{d}", .{ std.os.linux.getpid(), @as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toNanoseconds())) }) catch return;
            defer current.allocator.free(nonce);
            const mode = if (current.settings_model.projection()) |projection|
                projection.appearance.terminal_delivery_mode
            else
                "insert";
            const payload = inbox.encodeApprove(current.allocator, request_id, value.message_id, value.revision, mode, nonce) catch return;
            defer current.allocator.free(payload);
            current.client.sendJson(payload) catch {};
            return;
        },
        else => {},
    }
    switch (action) {
        .invoke_action => |value| if (std.mem.eql(
            u8,
            value.action_id,
            "workspace.restore",
        )) {
            executor.repairNativeWorkspace() catch |restore_error| {
                std.log.err(
                    "Polar Station saved Layout restore failed: {s}",
                    .{@errorName(restore_error)},
                );
                current.controller_model.setLocalError(
                    "Polar Station could not restore the complete saved Layout.",
                );
            };
            current.renderControllers();
            return;
        },
        else => {},
    }
    _ = executor.adoptNativeTabSelection() catch false;
    var effective_action = action;
    var native_id: ?[]u8 = null;
    defer if (native_id) |value| current.allocator.free(value);
    switch (effective_action) {
        .retry_host => {
            current.client.retryNow() catch |err| {
                current.controller_model.setLocalError(@errorName(err));
                current.renderControllers();
            };
            return;
        },
        .add_tab => |*value| if (value.tab_id == null) {
            native_id = newNativeWorkspaceId(current.allocator) catch return;
            value.tab_id = native_id.?;
        },
        .place_sessions => |value| {
            requestPlacement(current, controller_id, value.workspace_id, value.tab_id, value.sessions, value.editor_token) catch |err|
                placementFailure(current, controller_id, value.editor_token, @errorName(err));
            current.renderControllers();
            return;
        },
        .toggle_session_assignment => |*value| {
            if (value.tab_id == null) {
                value.tab_id = executor.nativeSelectedTabId() orelse
                    return;
            }
            if (sessionViewExecutor(current, executor, value.execution_target_id, value.tmux_session_id)) |owner| {
                if (owner != executor) {
                    const pane = owner.nativePaneIdForSession(value.execution_target_id, value.tmux_session_id) orelse return;
                    _ = owner.applyNativeWorkspaceAction(.{ .activate_pane = .{ .pane_id = pane } }) catch |err| {
                        current.controller_model.setLocalError(@errorName(err));
                        current.renderControllers();
                        return;
                    };
                    if (owner.managed_window) |window| window.as(gtk.Window).present();
                    current.renderControllers();
                    return;
                }
            }
            const id: controller_model.SessionIdentity = .{ .execution_target_id = value.execution_target_id, .tmux_session_id = value.tmux_session_id };
            if (executor.nativePaneIdForSessionInTab(value.tab_id.?, value.execution_target_id, value.tmux_session_id) == null and
                (registrationFor(current, id) != null or std.mem.startsWith(u8, value.tmux_session_id, "$")))
            {
                const workspace = executor.nativeWorkspaceSnapshot() orelse return;
                requestPlacement(current, controller_id, workspace.workspace_id, value.tab_id.?, &.{id}, 0) catch |err|
                    current.controller_model.setLocalError(@errorName(err));
                current.renderControllers();
                return;
            }
            ipc_client.trace(54, value.tab_id.?, 0);
            if (value.pane_id == null) {
                value.pane_id = executor.nativePaneIdForSessionInTab(
                    value.tab_id.?,
                    value.execution_target_id,
                    value.tmux_session_id,
                ) orelse blk: {
                    native_id = newNativeWorkspaceId(current.allocator) catch return;
                    break :blk native_id.?;
                };
            }
        },
        .delete_tab => |*value| if (value.replacement_tab_id == null and
            executor.nativeTabCount() == 1)
        {
            native_id = newNativeWorkspaceId(current.allocator) catch return;
            value.replacement_tab_id = native_id.?;
        },
        else => {},
    }
    switch (effective_action) {
        .get_projection => {
            requestControlProjection(current);
            return;
        },
        else => {},
    }
    if (presentation_executor.Executor.actionMovesTerminalFocus(effective_action)) {
        for (current.controllers.items) |controller| controller.prepareTerminalFocus(effective_action == .select_pane);
    }
    const native_applied = if (effective_action == .use_existing_session) false else executor.applyNativeWorkspaceAction(
        effective_action,
    ) catch |native_error| {
        std.log.warn("Polar Station native action rejected: {s}", .{@errorName(native_error)});
        current.controller_model.setLocalError(if (native_error == error.PhysicalRepairPending)
            "Layout saved; terminal view is waiting for repair"
        else if (native_error == error.SessionAlreadyOpen)
            "This Session is already open in this Tab."
        else
            @errorName(native_error));
        current.renderControllers();
        if (effective_action == .rename_tab or effective_action == .rename_workspace) {
            if (controllerById(current, controller_id)) |controller| controller.renameRejected(null);
        }
        return;
    };
    if (native_applied) {
        observeNativeInboxAttention(current);
        current.renderControllers();
        if (effective_action == .rename_tab or effective_action == .rename_workspace) {
            if (controllerById(current, controller_id)) |controller| controller.renameAccepted();
        }
        return;
    }
    switch (effective_action) {
        .acknowledge_pane_summary => |v| {
            const pane = executor.nativePaneView(v.pane_id) orelse return;
            effective_action = .{ .acknowledge_session_summary = .{ .execution_target_id = pane.execution_target_id, .tmux_session_id = pane.tmux_session_id, .summary_revision = v.summary_revision } };
        },
        .mark_attention_notification_handled => |v| {
            const pane = executor.nativePaneView(v.pane_id) orelse return;
            effective_action = .{ .mark_session_notification_handled = .{ .execution_target_id = pane.execution_target_id, .tmux_session_id = pane.tmux_session_id, .summary_revision = v.summary_revision } };
        },
        .invoke_action => |v| {
            if (std.mem.eql(u8, v.action_id, "sessions.refresh")) {
                effective_action = .refresh_sessions;
            } else if (std.mem.startsWith(u8, v.action_id, "session.restart.")) {
                const projection = current.controller_model.projection() orelse return;
                var found = false;
                for (projection.sessions.rows) |row| {
                    const restart = row.restart_action orelse continue;
                    if (!std.mem.eql(u8, restart.id, v.action_id)) continue;
                    effective_action = .{ .restart_session = .{ .execution_target_id = row.identity.execution_target_id, .tmux_session_id = row.identity.tmux_session_id } };
                    found = true;
                    break;
                }
                if (!found) return;
            } else return; // Auxiliary presentation is entirely native.
        },
        .toggle_sessions, .select_session => return,
        else => {},
    }
    const projection = current.controller_model.projection() orelse return;
    var resume_remaining: std.ArrayList([]const u8) = .empty;
    defer resume_remaining.deinit(current.allocator);
    if (effective_action == .create_agent_session) {
        const job = &effective_action.create_agent_session;
        if (std.mem.eql(u8, job.mode, "resume") and !job.open_local_cli and job.codex_options == null) {
            if (controllerById(current, controller_id)) |controller| {
                const workspace_id = controller.session_create_workspace_id orelse
                    return controller.sessionCreateRejected("The Workspace that opened Resume is unavailable.");
                const tab_id = controller.session_create_tab_id orelse
                    return controller.sessionCreateRejected("The Tab that opened Resume is unavailable.");
                const snapshot = executor.nativeWorkspaceSnapshot() orelse
                    return controller.sessionCreateRejected("The Workspace that opened Resume is unavailable.");
                if (!std.mem.eql(u8, snapshot.workspace_id, workspace_id)) {
                    controller.sessionCreateRejected("The Tab that opened Resume is unavailable.");
                    return;
                }
                const destination = snapshot.tab(tab_id) orelse
                    return controller.sessionCreateRejected("The Tab that opened Resume is unavailable.");
                const single = [_][]const u8{job.session_id orelse ""};
                const selected = if (job.session_ids.len != 0) job.session_ids else
                    if (job.session_id != null) single[0..] else &.{};
                var existing: std.ArrayList(controller_model.SessionIdentity) = .empty;
                defer existing.deinit(current.allocator);
                for (selected) |id| {
                    if (existingResumeSession(projection, job.execution_target_id, job.provider, job.endpoint_id, id)) |session| {
                        existing.append(current.allocator, session) catch return;
                    } else {
                        for (resume_remaining.items) |pending| {
                            if (std.mem.eql(u8, pending, id)) break;
                        } else resume_remaining.append(current.allocator, id) catch return;
                    }
                }
                if (resume_remaining.items.len != 0 and !resume_checked) {
                    requestResumeProjection(current, controller, effective_action) catch
                        controller.sessionCreateRejected("The Host could not check the existing Sessions.");
                    return;
                }
                var placement = @import("workspace_lifecycle.zig").planPanePlacement(
                    current.allocator, destination.*, existing.items,
                    executor.sessionPaneReservations(tab_id, ""), resume_remaining.items.len,
                ) catch return;
                defer placement.deinit();
                if (placement.value.full) {
                    controller.sessionCreateRejected("The original Tab has insufficient room for the selected Sessions.");
                    return;
                }
                if (existing.items.len != 0) {
                    executor.completeResumePlacement(workspace_id, tab_id, existing.items, selected.len == 1) catch |err| {
                        controller.sessionCreateRejected(resumePlacementMessage(err));
                        return;
                    };
                    if (resume_remaining.items.len == 0) {
                        current.pending_resume = .{ .controller = controller.controller_id, .token = controller.editor_submission, .revision = current.executor.persistence_revision };
                        current.renderControllers();
                        return;
                    }
                }
                if (resume_remaining.items.len != 0) {
                    job.session_ids = resume_remaining.items;
                    job.session_id = resume_remaining.items[0];
                }
            }
        }
    }
    var request_id = nextRequestId(current) orelse return;
    defer current.allocator.free(request_id);
    if (effective_action == .create_session or effective_action == .create_agent_session or effective_action == .create_codex_session) {
        if (controllerById(current, controller_id)) |controller| {
            const fingerprint = std.json.Stringify.valueAlloc(current.allocator, effective_action, .{}) catch return;
            defer current.allocator.free(fingerprint);
            if (controller.creation_request_intent != null and controller.creation_request_id != null and std.mem.eql(u8, controller.creation_request_intent.?, fingerprint)) {
                const retained = current.allocator.dupe(u8, controller.creation_request_id.?) catch return;
                current.allocator.free(request_id); request_id = retained;
            } else {
                const id_copy = current.allocator.dupe(u8, request_id) catch return;
                const intent_copy = current.allocator.dupe(u8, fingerprint) catch { current.allocator.free(id_copy); return; };
                if (controller.creation_request_id) |old| current.allocator.free(old);
                if (controller.creation_request_intent) |old| current.allocator.free(old);
                controller.creation_request_id = id_copy; controller.creation_request_intent = intent_copy;
            }
        }
    }
    const payload = control_center_intent.encodeAction(
        current.allocator,
        request_id,
        current.frontend_instance_id,
        projection.control_revision,
        effective_action,
    ) catch return;
    defer current.allocator.free(payload);
    var pending_effect = pendingControlEffect(
        controller_id,
        effective_action,
    );
    if (pending_effect) |*effect| {
        if (effect.kind == .session_kill) {
            if (controllerById(current, controller_id)) |controller| effect.end_token = controller.end_submission;
        }
        if (effective_action == .session_editor) {
            effect.selection_json = std.json.Stringify.valueAlloc(current.allocator, .{
                .kind = if (effective_action.session_editor.connections) "connections" else if (effective_action.session_editor.ending) "shared_end" else if (effective_action.session_editor.shared) "shared_editor" else effective_action.session_editor.request.type,
                .generation = effective_action.session_editor.generation,
            }, .{}) catch return;
        }
        if (effect.kind == .session_create) {
            if (controllerById(current, controller_id)) |controller| {
                const workspace_id = controller.session_create_workspace_id orelse return;
                const tab_id = controller.session_create_tab_id orelse return;
                const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
                const tab = snapshot.tab(tab_id) orelse {
                    current.controller_model.setLocalError("The Tab that opened Add Session no longer exists.");
                    controller.sessionCreateRejected(null); return;
                };
                const count = if (effective_action == .create_agent_session) @max(1, effective_action.create_agent_session.session_ids.len) else 1;
                if (!std.mem.eql(u8, snapshot.workspace_id, workspace_id) or tab.panes.len + count > 9) {
                    current.controller_model.setLocalError("The original Tab is unavailable or full. Keep the draft and free a Pane before retrying.");
                    controller.sessionCreateRejected(null); return;
                }
                const pane_id = newNativeWorkspaceId(current.allocator) catch return;
                defer current.allocator.free(pane_id);
                effect.selection_json = std.json.Stringify.valueAlloc(current.allocator, QuickCreateCapture{
                    .workspace_id = workspace_id,
                    .tab_id = tab_id,
                    .pane_id = pane_id,
                    .resuming = effective_action == .create_agent_session and
                        std.mem.eql(u8, effective_action.create_agent_session.mode, "resume"),
                }, .{}) catch return;
                executor.reserveSessionPanes(pane_id, tab_id, count) catch {
                    current.allocator.free(effect.selection_json.?);
                    current.controller_model.setLocalError("This Tab has insufficient room for the selected Sessions (maximum nine Panes).");
                    controller.sessionCreateRejected(null); return;
                };
            }
        }
        if (effective_action == .use_existing_session) {
            effect.selection_json = std.json.Stringify.valueAlloc(current.allocator, effective_action.use_existing_session, .{}) catch return;
        }
    }
    if (effective_action == .create_session) ipc_client.trace(46, request_id, projection.control_revision);
    current.client.sendJson(payload) catch {
        current.controller_model.setLocalError("The Host did not accept this refresh request.");
        current.renderControllers();
        if (pending_effect) |effect| {
            releaseCreationReservation(current, effect);
            rejectPendingControlEffect(current, effect);
            if (effect.selection_json) |json| current.allocator.free(json);
        }
        return;
    };
    if (pending_effect) |effect| {
        const key = current.allocator.dupe(u8, request_id) catch {
            releaseCreationReservation(current, effect);
            if (effect.selection_json) |json| current.allocator.free(json);
            current.controller_model.setLocalError("The validation result could not be tracked; the lost record was kept.");
            return;
        };
        current.pending_control_effects.put(
            current.allocator,
            key,
            effect,
        ) catch {
            releaseCreationReservation(current, effect);
            current.allocator.free(key);
            if (effect.selection_json) |json| current.allocator.free(json);
            current.controller_model.setLocalError("The validation result could not be tracked; the lost record was kept.");
        };
    }
}

fn reportQuickCreateError(current: *State, message: []const u8) void {
    current.controller_model.setLocalError(message);
    current.renderControllers();
    const window = activeGhosttyWindow(current.app) orelse return;
    showNativeError(current, window, "Could not create Pane", message);
}

fn showNativeError(current: *State, window: *Window, title: [:0]const u8, message: []const u8) void {
    const text = current.allocator.dupeSentinel(u8, message, 0) catch return;
    defer current.allocator.free(text);
    const dialog = adw.MessageDialog.new(window.as(gtk.Window), title, text);
    dialog.addResponse("close", "Close");
    dialog.setDefaultResponse("close");
    dialog.setCloseResponse("close");
    _ = adw.MessageDialog.signals.response.connect(dialog, ?*anyopaque, quickCreateErrorClosed, null, .{});
    dialog.as(gtk.Window).present();
}

fn quickCreateErrorClosed(dialog: *adw.MessageDialog, _: [*:0]const u8, _: ?*anyopaque) callconv(.c) void {
    dialog.as(gtk.Window).destroy();
}

const QuickCreateCapture = struct { workspace_id: []const u8, tab_id: []const u8, pane_id: []const u8, resuming: bool = false };

fn releaseCreationReservation(current: *State, effect: PendingControlEffect) void {
    if (effect.kind != .session_create and effect.kind != .quick_create) return;
    const capture = std.json.parseFromSlice(QuickCreateCapture, current.allocator, effect.selection_json orelse return, .{}) catch return;
    defer capture.deinit();
    if (current.executorForWorkspace(capture.value.workspace_id)) |executor| executor.releaseSessionPanes(capture.value.pane_id);
}

fn beginQuickCreate(current: *State, window: *Window, codex: bool) bool {
    const executor = current.executorForWindow(window) orelse return false;
    const projection = current.controller_model.projection() orelse return false;
    const enabled = projection.action(if (codex) "session.quick.create.codex" else "session.quick.create.shell") orelse return false;
    if (!enabled.enabled) return false;
    const target = executor.quickCreateTarget(window) catch {
        reportQuickCreateError(current, "The current managed terminal is unavailable. Select a Pane and try again.");
        current.renderControllers();
        return true;
    };
    var pending = current.pending_control_effects.valueIterator();
    while (pending.next()) |entry| {
        if (entry.kind != .quick_create) continue;
        const saved = std.json.parseFromSlice(QuickCreateCapture, current.allocator, entry.selection_json orelse continue, .{}) catch continue;
        defer saved.deinit();
        if (std.mem.eql(u8, saved.value.workspace_id, target.workspace_id) and std.mem.eql(u8, saved.value.tab_id, target.tab_id)) return true;
    }
    const pane_id = newNativeWorkspaceId(current.allocator) catch return true;
    defer current.allocator.free(pane_id);
    const capture = std.json.Stringify.valueAlloc(current.allocator, QuickCreateCapture{ .workspace_id = target.workspace_id, .tab_id = target.tab_id, .pane_id = pane_id }, .{}) catch return true;
    const request_id = nextRequestId(current) orelse {
        current.allocator.free(capture);
        return true;
    };
    // The existing pending-effect map owns both request identity and capture.
    const payload = control_center_intent.encodeAction(current.allocator, request_id, current.frontend_instance_id, projection.control_revision, .{ .quick_create_session = .{
        .kind = if (codex) .codex else .shell,
        .execution_target_id = if (target.source) |source| source.execution_target_id else projection.sessions.local_execution_target_id,
        .source_session_id = if (target.source) |source| source.tmux_session_id else null,
    } }) catch {
        current.allocator.free(request_id);
        current.allocator.free(capture);
        return true;
    };
    defer current.allocator.free(payload);
    executor.reserveSessionPanes(pane_id, target.tab_id, 1) catch {
        current.allocator.free(request_id); current.allocator.free(capture);
        reportQuickCreateError(current, "This Tab has insufficient room while Sessions are opening.");
        return true;
    };
    current.pending_control_effects.put(current.allocator, request_id, .{ .kind = .quick_create, .controller_id = 0, .selection_json = capture }) catch {
        executor.releaseSessionPanes(pane_id);
        current.allocator.free(request_id);
        current.allocator.free(capture);
        return true;
    };
    current.client.sendJson(payload) catch |err| {
        // All sendJson errors are local admission failures: nothing was queued.
        std.log.warn("quick_create_send_rejected request_id={s} reason={s}", .{ request_id, @errorName(err) });
        if (current.pending_control_effects.fetchRemove(request_id)) |entry| {
            executor.releaseSessionPanes(pane_id);
            current.allocator.free(entry.value.selection_json.?);
            current.allocator.free(entry.key);
        }
        reportQuickCreateError(current, switch (err) {
            error.InvalidRequest => "The frontend rejected the creation request (InvalidRequest). No Session was created. Reopen the updated Polar Station and try again.",
            error.OutboundQueueFull => "The Host request queue is full. No Session was created. Wait for pending operations before retrying.",
            error.NotConnected, error.NotStarted => "The Station Host is reconnecting or unavailable. No Session was created. Wait for connection before retrying.",
            else => "The creation request could not be sent. No Session was created.",
        });
        current.renderControllers();
    };
    return true;
}

const PlacementCapture = struct {
    workspace_id: []const u8,
    tab_id: []const u8,
    sessions: []const controller_model.SessionIdentity,
    indices: []const usize,
};

fn registrationFor(current: *State, id: controller_model.SessionIdentity) ?controller_model.SessionReplacement {
    const projection = current.controller_model.projection() orelse return null;
    for (projection.sessions.rows) |row| {
        if (std.mem.eql(u8, row.identity.execution_target_id, id.execution_target_id) and
            std.mem.eql(u8, row.identity.tmux_session_id, id.tmux_session_id)) return row.registration;
    }
    return null;
}

fn requestPlacement(current: *State, controller_id: u64, workspace: []const u8, tab: []const u8,
    sessions: []const controller_model.SessionIdentity, editor_token: u64) !void {
    const executor = current.executorForWorkspace(workspace) orelse return error.WorkspaceChanged;
    var indices: std.ArrayList(usize) = .empty;
    defer indices.deinit(current.allocator);
    var registrations: std.ArrayList(controller_model.SessionReplacement) = .empty;
    defer registrations.deinit(current.allocator);
    for (sessions, 0..) |id, i| {
        if (registrationFor(current, id)) |selection| {
            try registrations.append(current.allocator, selection);
            try indices.append(current.allocator, i);
        } else if (std.mem.startsWith(u8, id.tmux_session_id, "$")) return error.RefreshSessions;
    }
    if (indices.items.len == 0) return commitPlacement(current, controller_id, editor_token, executor, workspace, tab, sessions);
    const request_id = nextRequestId(current) orelse return error.OutOfMemory;
    errdefer current.allocator.free(request_id);
    const captured = try std.json.Stringify.valueAlloc(current.allocator, PlacementCapture{
        .workspace_id = workspace, .tab_id = tab, .sessions = sessions, .indices = indices.items,
    }, .{});
    errdefer current.allocator.free(captured);
    const payload = try control_center_intent.encodeSessionRegistration(current.allocator, request_id, current.frontend_instance_id, registrations.items);
    defer current.allocator.free(payload);
    try current.pending_control_effects.put(current.allocator, request_id, .{
        .kind = .session_registration, .controller_id = controller_id, .selection_json = captured, .end_token = editor_token,
    });
    errdefer _ = current.pending_control_effects.remove(request_id);
    try current.client.sendJson(payload);
}

fn completeRegistration(current: *State, effect: PendingControlEffect, outcome: protocol.ControlCenterResponseOutcome) !void {
    const parsed = try std.json.parseFromSlice(PlacementCapture, current.allocator, effect.selection_json.?, .{});
    defer parsed.deinit();
    const saved = parsed.value;
    const batch = outcome.batch orelse return error.SessionRegistrationFailed;
    if (batch.value.len != saved.indices.len) return error.SessionRegistrationFailed;
    const sessions = try current.allocator.dupe(controller_model.SessionIdentity, saved.sessions);
    defer current.allocator.free(sessions);
    for (batch.value, saved.indices) |item, index| {
        if (item.@"error") |failure| {
            placementFailure(current, effect.controller_id, effect.end_token, failure.message);
            return;
        }
        const session = item.session orelse return error.SessionRegistrationFailed;
        if (!std.mem.eql(u8, sessions[index].execution_target_id, session.execution_target_id) or
            !std.mem.startsWith(u8, session.tmux_session_id, "station-session-")) return error.SessionRegistrationFailed;
        sessions[index] = session;
    }
    const executor = current.executorForWorkspace(saved.workspace_id) orelse return error.WorkspaceChanged;
    try commitPlacement(current, effect.controller_id, effect.end_token, executor, saved.workspace_id, saved.tab_id, sessions);
}

fn placementFailure(current: *State, controller_id: u64, token: u64, message: []const u8) void {
    if (token != 0) {
        const controller = controllerById(current, controller_id) orelse return;
        if (controller.editor_submission == token) controller.sessionCreateRejected(message);
    } else current.controller_model.setLocalError(message);
}

fn commitPlacement(current: *State, controller_id: u64, token: u64, executor: *presentation_executor.Executor,
    workspace: []const u8, tab: []const u8, sessions: []const controller_model.SessionIdentity) !void {
    if (token == 0) return executor.appendSessions(workspace, tab, sessions);
    const controller = controllerById(current, controller_id) orelse return;
    if (controller.editor_submission != token or controller.session_create_window == null) return;
    try executor.completeResumePlacement(workspace, tab, sessions, true);
    current.pending_resume = .{ .controller = controller_id, .token = token, .revision = current.executor.persistence_revision };
}

fn requestResumeProjection(current: *State, controller: *controller_pane.Controller, action: controller_pane.Action) !void {
    var pending = current.pending_control_effects.valueIterator();
    while (pending.next()) |entry| {
        if (entry.kind == .resume_lookup and entry.controller_id == controller.controller_id and entry.end_token == controller.editor_submission)
            return;
    }
    const request_id = nextRequestId(current) orelse return error.OutOfMemory;
    errdefer current.allocator.free(request_id);
    const captured = try std.json.Stringify.valueAlloc(current.allocator, action, .{});
    errdefer current.allocator.free(captured);
    const payload = try control_center_intent.encodeGetProjection(current.allocator, request_id, current.frontend_instance_id);
    defer current.allocator.free(payload);
    try current.pending_control_effects.put(current.allocator, request_id, .{
        .kind = .resume_lookup,
        .controller_id = controller.controller_id,
        .end_token = controller.editor_submission,
        .selection_json = captured,
    });
    errdefer _ = current.pending_control_effects.remove(request_id);
    try current.client.sendJson(payload);
}

fn existingResumeSession(
    projection: *const controller_model.Projection,
    target: []const u8,
    provider: []const u8,
    endpoint: ?[]const u8,
    id: []const u8,
) ?controller_model.SessionIdentity {
    if (std.mem.eql(u8, provider, "codex")) {
        for (projection.agent_sessions) |agent| {
            if (std.mem.eql(u8, target, agent.execution_target_id) and
                std.mem.eql(u8, endpoint orelse "", agent.endpoint_id) and
                std.mem.eql(u8, id, agent.thread_id) and agent.terminals.len == 1) {
                const session = agent.terminals[0];
                for (projection.sessions.rows) |row| {
                    if (row.transport_status == .online and row.registration == null and
                        std.mem.startsWith(u8, session.tmux_session_id, "station-session-") and
                        std.mem.eql(u8, row.original_agent_id orelse "", id) and
                        std.mem.eql(u8, row.identity.execution_target_id, session.execution_target_id) and
                        std.mem.eql(u8, row.identity.tmux_session_id, session.tmux_session_id)) return session;
                }
            }
        }
    } else if (std.mem.eql(u8, provider, "claude")) {
        for (projection.sessions.rows) |row| {
            if (std.mem.eql(u8, row.identity.execution_target_id, target) and
                row.registration == null and std.mem.startsWith(u8, row.identity.tmux_session_id, "station-session-") and
                std.mem.eql(u8, row.session_kind, "claude_plane") and
                std.mem.eql(u8, row.original_agent_id orelse "", id) and row.transport_status == .online)
                return row.identity;
        }
    }
    return null;
}

fn resumePlacementMessage(err: anyerror) []const u8 {
    return switch (err) {
        error.TabFull => "The original Tab has insufficient room for the selected Sessions.",
        error.UnknownTab, error.WorkspaceChanged, error.NativeWorkspaceUnavailable => "The Tab that opened Resume is unavailable.",
        error.SessionAlreadyOpen => "This Session is open in another Workspace.",
        else => "The Session could not be attached to the original Tab.",
    };
}

fn completeQuickCreate(current: *State, effect: PendingControlEffect, outcome: protocol.ControlCenterResponseOutcome) bool {
    if (outcome.batch) |batch| {
        const capture = std.json.parseFromSlice(QuickCreateCapture, current.allocator, effect.selection_json orelse return false, .{}) catch return false;
        defer capture.deinit();
        const saved = capture.value;
        const executor = current.executorForWorkspace(saved.workspace_id) orelse return false;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return false;
        _ = snapshot.tab(saved.tab_id) orelse {
            reportQuickCreateError(current, "The Tab that opened Resume is unavailable.");
            return false;
        };
        var references = std.heap.ArenaAllocator.init(current.allocator);
        defer references.deinit();
        const alloc = references.allocator();
        var sessions: std.ArrayListUnmanaged(controller_model.SessionIdentity) = .empty;
        var failed = false;
        for (batch.value) |item| {
            if (item.session) |session| {
                sessions.append(alloc, session) catch return false;
            }
            if (item.@"error") |failure| { failed = true; current.controller_model.setLocalError(failure.message); }
        }
        executor.completeResumePlacement(saved.workspace_id, saved.tab_id, sessions.items, saved.resuming and batch.value.len == 1) catch |err| {
            reportQuickCreateError(current, resumePlacementMessage(err));
            return false;
        };
        if (controllerById(current, effect.controller_id)) |controller| controller.sessionBatchCompleted(batch.value);
        current.renderControllers();
        return !failed;
    }
    const session = outcome.session orelse {
        reportQuickCreateError(current, outcome.error_message orelse "Creation result is unknown. Refresh Sessions before retrying.");
        return false;
    };
    const parsed = std.json.parseFromSlice(QuickCreateCapture, current.allocator, effect.selection_json orelse return false, .{}) catch return false;
    defer parsed.deinit();
    const saved = parsed.value;
    const executor = current.executorForWorkspace(saved.workspace_id) orelse return false;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return false;
    const tab = snapshot.tab(saved.tab_id);
    if (!std.mem.eql(u8, snapshot.workspace_id, saved.workspace_id) or tab == null) {
        reportQuickCreateError(current, "Session created, but the original Tab is unavailable or full. Add it from Sessions.");
        return false;
    }
    if (saved.resuming) {
        executor.completeResumePlacement(saved.workspace_id, saved.tab_id, &.{session}, true) catch |err| {
            reportQuickCreateError(current, resumePlacementMessage(err));
            return false;
        };
        current.renderControllers();
        return true;
    }
    if (executor.nativePaneIdForSessionInTab(saved.tab_id, session.execution_target_id, session.tmux_session_id)) |existing| {
        if (std.mem.eql(u8, snapshot.selected_tab_id, saved.tab_id) and
            !std.mem.eql(u8, executor.nativeSelectedPaneId(saved.tab_id) orelse "", existing)) {
            _ = executor.applyNativeWorkspaceAction(.{ .activate_pane = .{ .pane_id = existing } }) catch return false;
        }
        return true;
    }
    var placement = @import("workspace_lifecycle.zig").planPanePlacement(current.allocator, tab.?.*, &.{session}, 0, 0) catch return false;
    defer placement.deinit();
    if (placement.value.full) {
        reportQuickCreateError(current, "Session is available in Sessions, but the original Tab is full.");
        return false;
    }
    const focus = if (activeGhosttyWindow(current.app)) |window| blk: {
        const selected = executor.quickCreateTarget(window) catch break :blk false;
        break :blk std.mem.eql(u8, selected.tab_id, saved.tab_id);
    } else false;
    if (focus) for (current.controllers.items) |controller| {
        controller.prepareTerminalFocus(false);
    };
    _ = executor.applyNativeWorkspaceAction(.{ .toggle_session_assignment = .{
        .tab_id = saved.tab_id,
        .pane_id = saved.pane_id,
        .execution_target_id = session.execution_target_id,
        .tmux_session_id = session.tmux_session_id,
        .focus_new = focus,
        .promote_new = true,
    } }) catch {
        reportQuickCreateError(current, "Session created, but its Pane could not be attached. Add it from Sessions.");
        return false;
    };
    current.renderControllers();
    return true;
}

fn newNativeWorkspaceId(allocator: std.mem.Allocator) ![]u8 {
    var bytes: [16]u8 = undefined;
    global.io().random(&bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    return std.fmt.allocPrint(
        allocator,
        "{x:0>2}{x:0>2}{x:0>2}{x:0>2}-" ++
            "{x:0>2}{x:0>2}-{x:0>2}{x:0>2}-" ++
            "{x:0>2}{x:0>2}-{x:0>2}{x:0>2}" ++
            "{x:0>2}{x:0>2}{x:0>2}{x:0>2}",
        .{
            bytes[0],  bytes[1],  bytes[2],  bytes[3],
            bytes[4],  bytes[5],  bytes[6],  bytes[7],
            bytes[8],  bytes[9],  bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15],
        },
    );
}

fn requestControlProjection(current: *State) void {
    if (current.control_refresh.request() ==
        .request_projection)
    {
        emitControlProjectionRequest(current);
    }
}

fn emitControlProjectionRequest(current: *State) void {
    const request_id = nextRequestId(current) orelse {
        current.control_refresh.failed();
        return;
    };
    defer current.allocator.free(request_id);
    const payload = control_center_intent.encodeGetProjection(
        current.allocator,
        request_id,
        current.frontend_instance_id,
    ) catch {
        current.control_refresh.failed();
        return;
    };
    defer current.allocator.free(payload);
    const tracked_request_id = current.allocator.dupe(
        u8,
        request_id,
    ) catch {
        current.control_refresh.failed();
        return;
    };
    std.debug.assert(
        current.control_refresh_request_id == null,
    );
    current.control_refresh_request_id =
        tracked_request_id;
    current.client.sendJson(payload) catch {
        current.allocator.free(tracked_request_id);
        current.control_refresh_request_id = null;
        current.control_refresh.failed();
        current.controller_model.setUnavailable();
        current.renderControllers();
    };
}

fn resetControlRefresh(current: *State) void {
    current.control_refresh.disconnected();
    if (current.control_refresh_request_id) |value| {
        current.allocator.free(value);
        current.control_refresh_request_id = null;
    }
}

fn clearResourceFile(current:*State) void {
    native_file_launcher.cancel(.terminal);
    var result=current.resource_file_flow.dispatch(current.allocator,.{.type="cancel"}) orelse return;
    result.deinit();
}
fn resourceFileInput(current:*State,input:anytype) void {
    var result=current.resource_file_flow.dispatch(current.allocator,input) orelse return;
    defer result.deinit();
    const dict=@import("dictate.zig");const effects=dict.field(result.value,"effects");
    if(effects!=.array)return;
    for(effects.array.items)|effect|{
        if(current.resource_file_presentation.present(effect))continue;
        const kind=dict.string(effect,"type");
        if(std.mem.eql(u8,kind,"resolve_open") or std.mem.eql(u8,kind,"plan_access")){
            const bytes=(if(std.mem.eql(u8,kind,"resolve_open")) resources.encodeResolveFileOpen(current.allocator,dict.string(effect,"request_id"),dict.field(effect,"origin"),dict.field(effect,"input")) else resources.encodePlanFileAccess(current.allocator,dict.string(effect,"request_id"),dict.field(effect,"file"))) catch continue;
            defer current.allocator.free(bytes);
            current.client.sendJson(bytes) catch {resourceFileInput(current,.{.type="failed",.request_id=dict.string(effect,"request_id"),.message="Could not contact the source Host."});};
        }else if(std.mem.eql(u8,kind,"start_resource")){
            resourceAction(current,.{.restart=dict.string(effect,"resource_id")});
        }else if(std.mem.eql(u8,kind,"create_mapping")){
            const window=current.resource_file_presentation.sourceWindow() orelse continue;
            const access=dict.field(effect,"access");
            const selected=current.resources_panel.prefillFile(dict.string(access,"execution_target_id"),dict.string(access,"remote_directory"),dict.string(access,"source_path"),dict.string(effect,"request_id"));
            defer if(selected) |id| current.allocator.free(id);
            if(ensureWindowController(current,window)) |controller| controller.openSettings(.{.page="resources",.resource=selected});
        }else if(std.mem.eql(u8,kind,"browse_remote_directory")){
            const window=current.resource_file_presentation.sourceWindow() orelse continue;
            const location=dict.field(effect,"location");
            openLgpContent(current, window, .{
                .kind = .file_browser,
                .location = .{ .target_id = dict.string(location,"target_id"), .path = dict.string(location,"path") },
            }, null) catch |err| current.resources_panel.showError(@errorName(err));
        }else if(std.mem.eql(u8,kind,"open_local_file")){
            const id=dict.string(effect,"request_id");
            const window=current.resource_file_presentation.sourceWindow() orelse {resourceFileInput(current,.{.type="cancel_request",.request_id=id});continue;};
            const path=dict.string(effect,"path");
            resources_panel.openLocalPath(current.allocator, window.as(gtk.Window), path, std.mem.eql(u8,dict.string(effect,"strategy"),"reveal"), .terminal, id, null, resourceFileLaunchFinished) catch {
                resourceFileInput(current,.{.type="viewer_finished",.request_id=id,.accepted=false,.message="Could not start the system file launcher."});
            };
        }
    }
}
fn resourceFileLaunchFinished(_: ?*anyopaque, id: []const u8, message: ?[]const u8, cancelled: bool) void {
    const current = if (state) |*v| v else return;
    if (cancelled) resourceFileInput(current, .{ .type = "cancel_request", .request_id = id })
    else resourceFileInput(current, .{ .type = "viewer_finished", .request_id = id, .accepted = message == null, .message = message });
}
fn filePresentationAction(action:@import("file_open_presentation.zig").Action) void {
    const current=if(state)|*v|v else return;
    switch(action){
        .cancel=>|id|{native_file_launcher.cancel(.terminal);resourceFileInput(current,.{.type="cancel_request",.request_id=id});},
        .retry=>|id|resourceFileInput(current,.{.type="retry",.request_id=id}),
        .edit=>|value|resourceFileInput(current,.{.type="edit_reference",.request_id=value.id,.text=value.text}),
        .choose=>|choice|resourceFileInput(current,.{.type="choose",.request_id=choice.id,.index=choice.index}),
        .mapping=>|choice|resourceFileInput(current,.{.type="mapping_decision",.request_id=choice.id,.confirmed=choice.confirmed}),
    }
}

pub fn openSelectedFile(app:*Application) void {
    resourceFileTrace("selected-action");
    openSelectedFileInWindow(activeGhosttyWindow(app) orelse return);
}
fn openSelectedFileInWindow(window:*Window) void {
    const current=if(state) |*v| v else return;
    const executor=current.executorForWindow(window) orelse return;
    const page=window.getTabView().getSelectedPage() orelse return;
    const Tab=@import("../class/tab.zig").Tab;const tab=gobject.ext.cast(Tab,page.getChild()) orelse return;
    const surface=tab.getActiveSurface() orelse return;const pane=executor.nativePaneIdForSurface(surface) orelse return;
    const selected=executor.terminalSelection(current.allocator,pane) orelse return;defer current.allocator.free(selected);
    resourceFileTrace("selection-read");
    _=openResourceFile(selected,surface);
}
pub fn openResourceFile(value:[]const u8,source:?*@import("../class/surface.zig").Surface) bool {
    resourceFileTrace("native-reference");
    const current=if(state) |*v| v else return false;
    const c=@import("polar_station_c");
    if(!c.polar_station_file_input_valid(value.ptr,value.len))return false;
    native_file_launcher.cancel(.terminal);
    resourceFileTrace("reference-parsed");
    const surface=source orelse return false;
    const root=surface.as(gtk.Widget).getRoot() orelse return false;
    const window=gobject.ext.cast(Window,root.as(gobject.Object)) orelse return false;
    const executor=current.executorForWindow(window) orelse return false;
    const snapshot=executor.nativeWorkspaceSnapshot() orelse return false;
    const pane_id=executor.nativePaneIdForSurface(surface) orelse return false;
    const location=snapshot.pane(pane_id) orelse return false;const pane=location.pane;
    if(!pane.isTerminal())return false;
    resourceFileTrace("source-bound");
    const cwd: ?[]const u8=surface.getPwd();
    const id=nextRequestId(current) orelse return true;defer current.allocator.free(id);
    current.resource_file_presentation.bind(current.allocator,window,surface.as(gtk.Widget),filePresentationAction);
    resourceFileInput(current,.{.type="open",.request_id=id,.text=value,.origin=.{.execution_target_id=pane.execution_target_id,.cwd=cwd,.terminal_session_id=pane.tmux_session_id}});
    requestResourcesProjection(current);return true;
}
fn resourceFileTrace(stage: []const u8) void {
    if (global.environ().getPosix("POLAR_STATION_TRACE_DIR") != null)
        std.log.info("Polar Station file open: {s}", .{stage});
}
fn requestResourceFile(current:*State) void {
    const id=nextRequestId(current) orelse return;defer current.allocator.free(id);
    resourceFileInput(current,.{.type="refresh",.request_id=id});
}

pub fn sendAttachmentRequest(bytes: []const u8) ?[]u8 {
    const current = if (state) |*value| value else return null;
    return sendFileBrowser(current, bytes);
}
pub fn hasFileBrowser(window: *Window, id: []const u8) bool {
    const current = if (state) |*value| value else return false;
    const entry = current.file_browsers.get(id) orelse return false;
    return entry.pane.window == window.as(gtk.Window);
}

fn sendFileBrowser(context: ?*anyopaque, bytes: []const u8) ?[]u8 {
    const current: *State = @ptrCast(@alignCast(context orelse return null));
    if (current.closing or current.backend_state != .ready) return null;
    const request = std.json.parseFromSlice(std.json.Value, current.allocator, bytes, .{}) catch return null;
    defer request.deinit();
    const id = nextRequestId(current) orelse return null;
    const payload = resources.encodeFileBrowser(current.allocator, id, request.value) catch {
        current.allocator.free(id);
        return null;
    };
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch {
        current.allocator.free(id);
        return null;
    };
    return id;
}

fn routeFileBrowserResponse(current: *State, payload: []const u8) bool {
    if (current.file_browsers.count() == 0 and current.lgp == null) return false;
    const parsed = std.json.parseFromSlice(std.json.Value, current.allocator, payload, .{}) catch return false;
    defer parsed.deinit();
    const response = file_browser.field(parsed.value, "response");
    const id = file_browser.str(response, "request_id");
    if (current.lgp) |lgp| {
        var bars = lgp.composers.valueIterator();
        while (bars.next()) |bar| {
            var drafts = bar.*.attachmentDrafts.valueIterator();
            while (drafts.next()) |draft| if (draft.*.accept(id, response)) return true;
        }
    }
    var panes = current.file_browsers.valueIterator();
    while (panes.next()) |entry| {
        if (entry.pane.accept(id, response)) return true;
    }
    return false;
}

fn handleResourcesResponse(current: *State, payload: []const u8) void {
    if (routeFileBrowserResponse(current, payload)) return;
    var outcome = current.resources_model.applyResponse(payload) catch return;
    defer outcome.deinit(current.allocator);
    if(outcome.kind==.file_open){
        if(current.resources_model.fileOpenResolution())|resolution|resourceFileInput(current,.{.type="resolved",.request_id=outcome.request_id,.resolution=resolution});
    }else if(outcome.kind==.@"error"){
        resourceFileInput(current,.{.type="failed",.request_id=outcome.request_id,.message=outcome.error_message orelse "The file Resource is unavailable."});
    }
    if(outcome.kind==.projection or outcome.kind==.command_accepted)requestResourceFile(current);
    const completes_refresh = if (current.resources_refresh_request_id) |request_id|
        std.mem.eql(u8, outcome.request_id, request_id)
    else
        false;
    if (completes_refresh) {
        current.allocator.free(current.resources_refresh_request_id.?);
        current.resources_refresh_request_id = null;
    }
    if (current.resources_model.projection()) |projection| {
        current.resources_panel.render(
            projection,
            outcome.kind == .command_accepted,
        );
    }
    if (outcome.error_message) |message| current.resources_panel.showError(message);
    if (outcome.kind == .log_tail) {
        if (current.resources_model.logTail()) |tail| {
            current.resources_panel.showLog(tail);
        }
    }
    if (completes_refresh and
        current.resources_refresh.complete() == .request_projection)
    {
        emitResourcesProjectionRequest(current);
    }
}

fn requestResourcesProjection(current: *State) void {
    if (current.resources_refresh.request() == .request_projection) {
        emitResourcesProjectionRequest(current);
    }
}

fn emitResourcesProjectionRequest(current: *State) void {
    const request_id = nextRequestId(current) orelse {
        current.resources_refresh.failed();
        return;
    };
    defer current.allocator.free(request_id);
    const payload = resources.encodeGetProjection(
        current.allocator,
        request_id,
    ) catch {
        current.resources_refresh.failed();
        return;
    };
    defer current.allocator.free(payload);
    const tracked = current.allocator.dupe(u8, request_id) catch {
        current.resources_refresh.failed();
        return;
    };
    current.resources_refresh_request_id = tracked;
    current.client.sendJson(payload) catch {
        current.allocator.free(tracked);
        current.resources_refresh_request_id = null;
        current.resources_refresh.failed();
    };
}

fn resetResourcesRefresh(current: *State) void {
    current.resources_refresh.disconnected();
    if (current.resources_refresh_request_id) |value| {
        current.allocator.free(value);
        current.resources_refresh_request_id = null;
    }
}

fn failColumbusPrompt(current: *State, message: []const u8) void {
    if (current.columbus_prompt_request) |id| current.allocator.free(id);
    current.columbus_prompt_request = null;
    if (current.prompt_editor) |editor| editor.input(.{ .type = if (current.columbus_prompt_saving) @as([]const u8,"columbus_complete") else "columbus_load_failed", .@"error" = message });
}

pub fn sendColumbusPrompt(value: std.json.Value) void {
    const current = if (state) |*v| v else return;
    current.columbus_prompt_saving = value != .null;
    if (current.columbus_prompt_request) |previous| current.allocator.free(previous);
    current.columbus_prompt_request = nextRequestId(current);
    const id = current.columbus_prompt_request orelse { failColumbusPrompt(current,"Could not allocate request"); return; };
    const field = @import("dictate.zig").field;
    const payload = (if (value == .null)
        settings.encodeRead(current.allocator,id,.{ .kind="get_columbus_prompt" })
    else settings.encodeMutation(current.allocator,id,@intCast(field(value,"revision").integer),.{ .kind="update_columbus_prompt", .instruction=field(value,"instruction") })) catch |err| {
        failColumbusPrompt(current,@errorName(err)); return;
    };
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch |err| failColumbusPrompt(current,@errorName(err));
}

fn handleSettingsResponse(current: *State, payload: []const u8) void {
    if (current.columbus_prompt_request) |expected| {
        const parsed = std.json.parseFromSlice(std.json.Value, current.allocator, payload, .{}) catch return;
        defer parsed.deinit();
        const wire = @import("dictate.zig");
        const response = wire.field(parsed.value,"response");
        if (std.mem.eql(u8,expected,wire.string(response,"request_id"))) {
            const result = wire.field(response,"result");
            if (!std.mem.eql(u8,wire.string(result,"kind"),"columbus_prompt")) {
                failColumbusPrompt(current,wire.string(wire.field(result,"error"),"message"));
                return;
            }
            current.allocator.free(expected);
            current.columbus_prompt_request = null;
            if (current.prompt_editor) |editor| editor.input(.{
                .type=if (current.columbus_prompt_saving) @as([]const u8,"columbus_complete") else "columbus_snapshot",
                .settings=wire.field(result,"settings"), .default_instruction=wire.field(result,"default_instruction"), .output_schema=wire.field(result,"output_schema"),
            });
            return;
        }
    }
    if (std.json.parseFromSlice(settings.TmuxPreviewReply, current.allocator, payload, .{ .ignore_unknown_fields = true, .allocate = .alloc_always })) |reply| {
        const request_id = reply.value.response.request_id;
        if (std.mem.startsWith(u8, request_id, settings.tmux_preview_prefix)) {
            current.settings_panel.finishTmuxPreview(request_id, reply);
            return;
        }
        reply.deinit();
    } else |_| {}
    current.settings_panel.edit_lease.complete(payload);
    current.settings_model.applyResponse(payload) catch return;
    if (current.settings_model.projection()) |projection| {
        current.settings_panel.render(projection);
        current.theme.update(projection) catch |err| {
            current.settings_panel.themeError(@errorName(err));
        };
        if (current.lgp) |lgp| {
            lgp.setSendMode(std.mem.eql(u8, projection.appearance.chat_send_mode, "modified_enter"));
            lgp.setCachePolicy(projection.appearance.lgp_cache);
        }
        for (current.controllers.items) |controller| {
            applyControllerSettings(current, controller);
        }
    }
    if (current.settings_model.provider_result) |summary| current.settings_panel.showProviderResult(summary);
    if (current.settings_model.codexNotifyStatus()) |status| current.settings_panel.renderCodexNotifyStatus(status);
    refreshTmuxStatusPreview(current);
}

fn applyControllerSettings(current: *State, controller: *controller_pane.Controller) void {
    const projection = current.settings_model.projection() orelse return;
    controller.applyPresentationSettings(
        projection.appearance.layout_map_visible,
        projection.appearance.inbox_visible,
        projection.appearance.layout_map_width,
        projection.appearance.inbox_width,
        projection.appearance.terminal_delivery_mode,
        projection.appearance.interface_text_scale_percent,
    );
}

fn requestSettingsProjection(current: *State) void {
    if (current.backend_state != .ready) {
        current.settings_panel.setBackendAvailable(false);
        return;
    }
    const request_id = nextRequestId(current) orelse return;
    defer current.allocator.free(request_id);
    const payload = settings.encodeGetProjection(current.allocator, request_id) catch return;
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch |err| current.settings_panel.showError(@errorName(err));
}

fn handleInboxResponse(current: *State, payload: []const u8) void {
    const delivery = current.inbox_model.applyResponse(payload) catch return;
    if (current.inbox_model.page() != null) {
        notifyInboxAttention(current);
        return;
    }
    if (delivery) |value| {
        const delivery_state: []const u8 = blk: {
            const executor = current.executorForWorkspace(value.origin.workspace_id) orelse break :blk "failed_before_write";
            executor.deliverInboxText(
                value.origin.workspace_id,
                value.origin.tab_id,
                value.origin.pane_id,
                value.origin.execution_target_id,
                value.origin.tmux_session_id,
                value.text,
                std.mem.eql(u8, value.mode, "send"),
            ) catch break :blk "failed_before_write";
            break :blk "delivered";
        };
        const request_id = nextRequestId(current) orelse return;
        defer current.allocator.free(request_id);
        const revision = value.approved_revision;
        const receipt = inbox.encodeReceipt(
            current.allocator,
            request_id,
            value.message_id,
            revision,
            delivery_state,
        ) catch return;
        defer current.allocator.free(receipt);
        current.client.sendJson(receipt) catch {};
    }
    current.renderControllers();
}

fn settingsAction(context: ?*anyopaque, action: settings_panel.Action) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    switch (action) {
        .dictate_deleted => |id| {
            if (current.lgp) |lgp| lgp.dictate.input(.{ .type = "recording_deleted", .operation_id = id });
            return;
        },
        .dictate_recover => |id| {
            if (current.lgp) |lgp| lgp.dictate.input(.{ .type = "recover_recording", .operation_id = id });
            return;
        },
        .voice_observed => { renderDiagnostics(current); return; },
        .voice_changed => { if(current.lgp)|lgp|lgp.dictate.reloadVoiceSettings(); return; },
        .voice_shortcuts => { if(!current.app.configureStationDictateShortcut()) current.settings_panel.showError("System shortcut settings are unavailable. Use your desktop settings to configure Polar Station; the Dictate button remains available."); return; },
        .open_codex => {
            current.codex_window.presentAll();
            return;
        },
        .open_connectors => {
            openSettingsRoute(current,.{.page="connectors"});
            return;
        },
        .open_voice_input, .open_voice_account, .open_voice_test => {
            const section: []const u8 = switch (action) {
                .open_voice_input => "voice_input_device",
                .open_voice_account => "voice_account",
                .open_voice_test => "voice_trial",
                else => unreachable,
            };
            openSettingsRoute(current, .{ .page = "setup", .remote = false, .section = section });
            return;
        },
        .open_resources => { openSettingsRoute(current,.{.page="resources"});requestResourcesProjection(current);return; },
        .open_connections => { openSettingsRoute(current,.{.page="connections"});return; },
        .open_workspace_font => { openSettingsRoute(current,.{.page="workspace"});return; },
        .preview_tmux_status_bar => { refreshTmuxStatusPreview(current); return; },
        else => {},
    }
    if (current.backend_state != .ready) {
        current.settings_panel.setBackendAvailable(false);
        return;
    }
    const request_id = nextRequestId(current) orelse return;
    defer current.allocator.free(request_id);
    const current_revision = (current.settings_model.projection() orelse return).revision;
    current.settings_panel.edit_lease.observe(current_revision);
    const section:?@import("settings_edit.zig").Section=switch(action){.appearance, .theme_selection, .chat_send_mode=>.appearance,.tmux_status_bar=>.tmux_status_bar,.attention=>.attention,.monitoring=>.monitoring,.session_summary=>.session_summary,else=>null};
    const revision=if(section)|value| current.settings_panel.edit_lease.begin(value,request_id) orelse return else current_revision;
    const payload = switch (action) {
        .reload => settings.encodeGetProjection(current.allocator, request_id),
        .appearance => |value| settings.encodeAppearancePatch(current.allocator, request_id, revision, "controls", .{
            .layout_map_width = value.layout_map_width,
            .layout_map_visible = value.layout_map_visible,
            .inbox_visible = value.inbox_visible,
            .interface_text_scale_percent = value.interface_text_scale_percent,
            .terminal_delivery_mode = value.terminal_delivery_mode,
            .lgp_cache = value.lgp_cache,
            .chat_send_mode = value.chat_send_mode,
        }),
        .theme_selection => |value| settings.encodeAppearancePatch(current.allocator, request_id, revision, "theme", value),
        .chat_send_mode => |value| settings.encodeAppearancePatch(current.allocator, request_id, revision, "chat_send_mode", value),
        .tmux_status_bar => |value| encodeWorkspaceTmuxStatusBar(current, request_id, revision, value),
        .attention => |value| settings.encodeUpdateAttention(current.allocator, request_id, revision, value),
        .monitoring => |value| settings.encodeUpdateMonitoring(current.allocator, request_id, revision, value),
        .session_summary => |value| settings.encodeUpdateSessionSummary(current.allocator, request_id, revision, value),
        .test_summary => |value| settings.encodeTestSessionSummary(current.allocator, request_id, value),
        .inspect_codex_notify => settings.encodeGetCodexNotifyStatus(current.allocator, request_id),
        .open_workspace_font, .open_connections, .open_resources, .open_voice_input, .open_voice_account, .open_voice_test, .open_codex, .open_connectors, .voice_changed, .voice_observed, .voice_shortcuts, .dictate_recover, .dictate_deleted, .preview_tmux_status_bar => unreachable,
    } catch |err| {
        if (section != null) current.settings_panel.edit_lease.failed(request_id);
        current.settings_panel.showError(if (err == error.WorkspaceUnavailable) "The selected workspace or pane changed. Review the preview and save again." else @errorName(err));
        return;
    };
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch |err| {
        current.settings_panel.edit_lease.disconnected();
        current.settings_panel.showError(@errorName(err));
    };
}

fn selectedTmuxPreviewBinding(current: *State, window: *Window) ?settings.TmuxPreviewTarget {
    const executor = current.executorForWindow(window) orelse return null;
    const workspace = executor.nativeWorkspaceSnapshot() orelse return null;
    const selected = executor.nativeSelectedPaneId(workspace.selected_tab_id) orelse return null;
    const tab = workspace.tab(workspace.selected_tab_id) orelse return null;
    const pane = tab.pane(selected) orelse return null;
    if (!pane.isTerminal() or pane.execution_target_id.len == 0 or pane.tmux_session_id.len == 0) return null;
    return .{
        .binding = .{ .execution_target = pane.execution_target_id, .tmux_session_id = pane.tmux_session_id, .source = pane.source },
        .workspace_name = workspace.workspace_name,
    };
}

fn refreshTmuxStatusPreview(current: *State) void {
    if (current.backend_state != .ready) return;
    const root = current.settings_panel.tmuxPreviewRoot() orelse return;
    const window = gobject.ext.cast(Window, root.as(gobject.Object)) orelse return;
    const binding = selectedTmuxPreviewBinding(current, window) orelse {
        current.settings_panel.clearTmuxPreview();
        return;
    };
    const key = std.json.Stringify.valueAlloc(current.allocator, binding, .{}) catch return;
    defer current.allocator.free(key);
    const revision = if (current.settings_model.projection()) |projection| projection.revision else 0;
    if (current.settings_panel.tmux_preview_binding) |previous| {
        if (std.mem.eql(u8, previous, key) and current.settings_panel.tmux_preview_revision == revision) return;
    }
    const sequence = nextRequestId(current) orelse return;
    defer current.allocator.free(sequence);
    const id = std.fmt.allocPrint(current.allocator, "{s}{s}", .{ settings.tmux_preview_prefix, sequence }) catch return;
    defer current.allocator.free(id);
    const payload = settings.encodeTmuxPreview(current.allocator, id, binding) catch return;
    defer current.allocator.free(payload);
    current.settings_panel.beginTmuxPreview(key, id, revision) catch return;
    current.client.sendJson(payload) catch current.settings_panel.finishTmuxPreview(id, null);
}

fn encodeWorkspaceTmuxStatusBar(current: *State, request_id: []const u8, revision: u64, fields: []const []const u8) ![]u8 {
    var sessions: std.ArrayList(settings.WorkspaceSessionBinding) = .empty;
    defer sessions.deinit(current.allocator);
    const root = current.settings_panel.tmuxPreviewRoot() orelse return error.WorkspaceUnavailable;
    const window = gobject.ext.cast(Window, root.as(gobject.Object)) orelse return error.WorkspaceUnavailable;
    const executor = current.executorForWindow(window) orelse return error.WorkspaceUnavailable;
    const workspace = executor.nativeWorkspaceSnapshot() orelse return error.WorkspaceUnavailable;
    for (workspace.tabs) |tab| for (tab.panes) |pane| {
        if (!pane.isTerminal() or pane.execution_target_id.len == 0 or pane.tmux_session_id.len == 0) continue;
        try sessions.append(current.allocator, .{
            .execution_target = pane.execution_target_id,
            .tmux_session_id = pane.tmux_session_id,
            .source = pane.source,
        });
    };
    var purpose: ?settings.TmuxPurposeEdit = null;
    if (current.settings_panel.tmuxPurposeDraft()) |text| {
        const target = selectedTmuxPreviewBinding(current, window) orelse return error.WorkspaceUnavailable;
        const key = try std.json.Stringify.valueAlloc(current.allocator, target, .{});
        defer current.allocator.free(key);
        const current_binding = current.settings_panel.tmux_preview_binding orelse return error.WorkspaceUnavailable;
        if (!std.mem.eql(u8, key, current_binding)) return error.WorkspaceUnavailable;
        purpose = .{ .pane = target.binding, .text = text };
    }
    return settings.encodeUpdateTmuxStatusBar(current.allocator, request_id, revision, fields, sessions.items, workspace.workspace_name, purpose);
}

pub const FooterPane = @import("control_center/model.zig").PaneChoice;
pub const FooterTarget = struct { id: []const u8, label: [:0]const u8 };
pub const FooterTab = struct { id: []const u8, rows: []const FooterPane, targets: []const FooterTarget };

pub fn footerAction(window: *Window, tab_id: []const u8, pane_id: []const u8, number: usize, action: @import("control_center/intent.zig").Action) !void {
    const current = if (state) |*value| value else return error.NotStarted;
    const executor = current.executorForWindow(window) orelse return error.NoWorkspace;
    if (!std.mem.eql(u8, executor.nativeSelectedTabId() orelse return, tab_id)) return;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
    const tab = snapshot.tab(tab_id) orelse return;
    if (number == 0 or number > tab.panes.len or !std.mem.eql(u8, tab.panes[number - 1].id, pane_id)) return;
    var command = action;
    if (command == .move_pane) {
        const destination = snapshot.tab(command.move_pane.to_tab_id) orelse return;
        command.move_pane.to_index = destination.panes.len;
    }
    _ = try executor.applyNativeWorkspaceAction(command);
}

pub fn footerPanes(window: *Window, arena: std.mem.Allocator) !FooterTab {
    const current = if (state) |*value| value else return error.NotStarted;
    const executor = current.executorForWindow(window) orelse return error.NoWorkspace;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return error.NoWorkspace;
    const tab = snapshot.tab(executor.nativeSelectedTabId() orelse snapshot.selected_tab_id) orelse return error.NoWorkspace;
    var targets: std.ArrayList(FooterTarget) = .empty;
    for (snapshot.tabs, 0..) |target, index| {
        if (std.mem.eql(u8, tab.id, target.id)) continue;
        try targets.append(arena, .{
            .id = try arena.dupe(u8, target.id),
            .label = try std.fmt.allocPrintSentinel(arena, "{d}  {s}", .{ index + 1, target.title }, 0),
        });
    }
    return .{
        .targets = targets.items,
        .id = try arena.dupe(u8, tab.id),
        .rows = try @import("native_workspace_view.zig").paneChoices(arena, tab.*, current.client.workspace_source),
    };
}

pub fn filePane(window: *Window, id: []const u8) ?*file_browser.Pane {
    const current = if (state) |*value| value else return null;
    const entry = current.file_browsers.get(id) orelse return null;
    return if (entry.pane.window == window.as(gtk.Window)) entry.pane else null;
}

pub fn historyBrowser(window:*Window,id:[]const u8) ?*file_browser.Pane {
    const current=if(state)|*value| value else return null;
    const entry=current.file_browsers.get(id) orelse return null;
    if(entry.pane.window!=window.as(gtk.Window) or !entry.pane.historyActive())return null;
    return entry.pane;
}

pub fn fileDraft(browser: *file_browser.Pane) ?*@import("agent_attachments.zig").Draft {
    const current = if (state) |*value| value else return null;
    const window = gobject.ext.cast(Window,browser.window.as(gobject.Object)) orelse return null;
    const composer = (current.lgp orelse return null).ensureWindow(window) catch return null;
    if (filePane(window, composer.pane_id orelse return null) != browser) return null;
    return composer.attachments;
}

pub fn historyBarChanged(browser:*file_browser.Pane,clear:?[]const u8) void {
    const current=if(state)|*value| value else return;
    const window=gobject.ext.cast(Window,browser.window.as(gobject.Object)) orelse return;
    const lgp=current.lgp orelse return;
    const composer=lgp.ensureWindow(window) catch return;
    const id=composer.pane_id orelse return;
    const entry=current.file_browsers.get(id) orelse return;
    if(entry.pane!=browser)return;
    if(clear) |prompt|{
        composer.clearHistoryPrompt(prompt);
    }else lgp.hooks().nonInput(window,id);
}

fn fileBrowserPressed(_: *gtk.GestureClick, _: c_int, _: f64, _: f64, browser: *file_browser.Pane) callconv(.c) void {
    const current = if (state) |*value| value else return;
    const window = gobject.ext.cast(Window, browser.window.as(gobject.Object)) orelse return;
    const executor = current.executorForWindow(window) orelse return;
    const tab = executor.nativeSelectedTabId() orelse return;
    var entries = current.file_browsers.iterator();
    while (entries.next()) |entry| {
        if (entry.value_ptr.pane != browser) continue;
        const id = entry.key_ptr.*;
        if (!std.mem.eql(u8, executor.nativeSelectedPaneId(tab) orelse "", id)) chooseFooterPane(window, tab, id);
        return;
    }
}

pub fn chooseFooterPane(window: *Window, tab: []const u8, id: []const u8) void {
    const current = if (state) |*value| value else return;
    const executor = current.executorForWindow(window) orelse return;
    if (!std.mem.eql(u8, executor.nativeSelectedTabId() orelse return,tab)) return;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
    _ = (snapshot.tab(tab) orelse return).pane(id) orelse return;
    const owned = current.allocator.dupe(u8,id) catch return;
    defer current.allocator.free(owned);
    if (current.file_browsers.get(owned)) |file| {
        if (file.pane.window != window.as(gtk.Window)) return;
        _ = executor.applyNativeWorkspaceAction(.{.select_pane=.{.pane_id=owned}}) catch return;
        if (current.lgp) |lgp| lgp.hooks().nonInput(window,owned);
        if (current.file_browsers.get(owned)) |entry| _ = entry.pane.table.as(gtk.Widget).grabFocus();
    } else {
        _ = executor.applyNativeWorkspaceAction(.{.activate_pane=.{.pane_id=owned}}) catch return;
    }
}

fn toggleFileBrowser(current: *State, window: *Window) !void {
    const executor = current.executorForWindow(window) orelse return;
    const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
    const origin = executor.quickCreateTarget(window) catch return;
    if (!std.mem.eql(u8, origin.tab_id, snapshot.selected_tab_id)) return;
    const tab = snapshot.tab(origin.tab_id) orelse return;
    const focus = window.as(gtk.Window).getFocus();
    var first: ?[]const u8 = null;
    var focused: ?[]const u8 = null;
    for (tab.visual_pane_ids) |id| {
        const pane = tab.pane(id) orelse continue;
        const content = pane.content orelse continue;
        if (content.kind != .file_browser) continue;
        if (first == null) first = id;
        const browser = current.file_browsers.get(id) orelse continue;
        if (browser.pane.chooser != null or browser.pane.review != null) return;
        if (focus) |widget| {
            const surface = browser.display.surface.as(gtk.Widget);
            if (widget == surface or widget.isAncestor(surface) != 0) focused = id;
        }
    }
    switch (shortcuts.fileBrowserToggle(first != null, focused != null)) {
        .open => {
            var content = StationContent{ .kind = .file_browser };
            if (current.lgp) |lgp| {
                const composer = try lgp.ensureWindow(window);
                if (composer.metadata) |m| {
                    const policy = file_browser.field(m.value, "bar");
                    const host = file_browser.str(policy, "host");
                    const path = file_browser.str(policy, "directory");
                    if (host.len != 0 and path.len != 0)
                        content.location = .{ .target_id = host, .path = path };
                }
            }
            return openLgpContent(current, window, content, null);
        },
        .focus => _ = try executor.applyNativeWorkspaceAction(.{ .activate_pane = .{ .pane_id = first.? } }),
        .close => _ = try executor.applyNativeWorkspaceAction(.{ .remove_pane = .{ .pane_id = focused orelse first.? } }),
    }
    current.native_dirty = true;
    current.app.wakeup();
}

fn resourceAction(
    context: ?*anyopaque,
    action: resources_panel.Action,
) void {
    const current: *State = @ptrCast(@alignCast(context orelse return));
    if(action==.cancel_file_open){clearResourceFile(current);return;}
    if (action == .toggle_file_browser) {
        const window = gobject.ext.cast(Window, action.toggle_file_browser.as(gobject.Object)) orelse return;
        toggleFileBrowser(current, window) catch |err| current.resources_panel.showError(@errorName(err));
        return;
    }
    if (current.backend_state != .ready) {
        current.resources_panel.setBackendAvailable(false);
        return;
    }
    const request_id = nextRequestId(current) orelse return;
    defer current.allocator.free(request_id);
    const projection = current.resources_model.projection();
    const payload = switch (action) {
        .cancel_file_open, .toggle_file_browser => unreachable,
        .reload => resources.encodeGetProjection(
            current.allocator,
            request_id,
        ),
        .apply => |catalog| resources.encodeApply(
            current.allocator,
            request_id,
            catalog.revision,
            catalog,
        ),
        .restart => |resource_id| resources.encodeRestart(
            current.allocator,
            request_id,
            (projection orelse return).revision,
            resource_id,
        ),
        .open_mirror => |resource_id| resources.encodeOpenMirror(
            current.allocator,
            request_id,
            (projection orelse return).revision,
            resource_id,
        ),
        .get_log => |resource_id| resources.encodeGetLogTail(
            current.allocator,
            request_id,
            resource_id,
        ),
    } catch return;
    defer current.allocator.free(payload);
    current.client.sendJson(payload) catch |err| current.resources_panel.showError(@errorName(err));
}

fn backendBecameUnavailable(
    current: *State,
    next_state: BackendState,
) void {
    if(current.pending_session_show) |pending| { pending.deinit(current.allocator); current.pending_session_show=null; }
    const was_ready = current.backend_state == .ready;
    const changed = current.backend_state != next_state;
    current.backend_state = next_state;
    if (!was_ready and !changed) return;
    resetControlRefresh(current);
    resetResourcesRefresh(current);
    current.controller_model.connection = if (next_state == .connecting) .connecting else .unavailable;
    current.resources_panel.setBackendAvailable(false);
    current.settings_panel.setBackendAvailable(false);
    for(current.controllers.items)|controller|{if(controller.connections)|connections|connections.codexDisconnected();}
    current.codex_window.disconnected();
    if (current.columbus_prompt_request != null) failColumbusPrompt(current, "Host disconnected");
    current.connector_window.disconnected();
    current.renderControllers();
    if (was_ready) rejectAllPendingControlEffects(current);
}

fn nextRequestId(current: *State) ?[]u8 {
    const request_id = std.fmt.allocPrint(
        current.allocator,
        "{s}-control-{d}",
        .{ current.frontend_instance_id, current.next_request_sequence },
    ) catch return null;
    current.next_request_sequence +%= 1;
    if (current.next_request_sequence == 0) current.next_request_sequence = 1;
    return request_id;
}

fn nextControllerId(current: *State) u64 {
    const controller_id = current.next_controller_sequence;
    current.next_controller_sequence +%= 1;
    if (current.next_controller_sequence == 0) {
        current.next_controller_sequence = 1;
    }
    return controller_id;
}

fn sendCodexPayload(context: ?*anyopaque, payload: []const u8) !void {
    const current: *State = @ptrCast(@alignCast(context orelse return error.NotStarted));
    try current.client.sendJson(payload);
}

/// GTK render callback: map a process-local diagnostic key to the existing
/// content channel without persisting terminal data or memory addresses.
pub fn traceSurface(surface: *@import("../class/surface.zig").Surface, key: u64) void {
    const current = if (state) |*value| value else return;
    current.activeExecutor().traceSurface(surface, key);
}

/// Initialization callbacks run on GTK's main thread, before the first bytes.
pub fn traceSurfaceStage(surface: *@import("../class/surface.zig").Surface, stage: u32) void {
    if (!@import("../../../polar_station_trace.zig").enabled()) return;
    if (state) |*current| current.activeExecutor().traceSurfaceStage(surface, stage);
}
