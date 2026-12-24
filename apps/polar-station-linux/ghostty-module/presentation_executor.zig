//! GTK transaction adapter and physical Ghostty executor. Logical Workspace
//! rules and ownership live in native_workspace_state; read-only joins live in
//! native_workspace_view. This file owns native object identity and minimal diffs.

const global = @import("../../../global.zig");

const std = @import("std");
const adw = @import("adw");
const gio = @import("gio");
const glib = @import("glib");
const gobject = @import("gobject");
const gtk = @import("gtk");

const PaneBadgeMode = @import("shortcuts.zig").PaneBadgeMode;
const Application = @import("../class/application.zig").Application;
const Surface = @import("../class/surface.zig").Surface;
const Tab = @import("../class/tab.zig").Tab;
const Window = @import("../class/window.zig").Window;
const controller_model = @import("control_center/model.zig");
const control_intent = @import("control_center/intent.zig");
const protocol = @import("protocol.zig");
const native_layout = @import("native_workspace_layout.zig");
const native_surface_transition = @import("native_surface_transition.zig");
const content_lifecycle = @import("content_lifecycle.zig");
const terminal_recovery = @import("terminal_recovery.zig");
const terminal_focus = @import("terminal_focus.zig");
const pane_content = @import("pane_content.zig");
const workspace_reconciliation = @import("workspace_reconciliation.zig");
const renderpkg = @import("workspace_rendering.zig");
const native_workspace_store = @import("native_workspace_store.zig");
const pane_interaction = @import("pane_interaction.zig");
const session_runtime = @import("session_runtime.zig");
const workspace_state = @import("native_workspace_state.zig");
const workspace_view = @import("native_workspace_view.zig");
const DisplaySurface = @import("display_surface.zig").DisplaySurface;
const setup_surface=@import("tool_setup_surface.zig");
const ContentHooks = @import("native_content_hooks.zig").Hooks;
var next_display_generation: u64 = 1;
fn newDisplay(allocator: std.mem.Allocator, content: @import("station_content.zig").Content) !*DisplaySurface {
    if (next_display_generation == std.math.maxInt(u64)) return error.DisplayGenerationExhausted;
    const generation = next_display_generation;
    next_display_generation += 1;
    return if (content.kind == .idea_tree) DisplaySurface.createGraphics(allocator, generation, content.view_id) else DisplaySurface.create(allocator, generation);
}

const SelectionPolicy = workspace_state.SelectionPolicy;

pub const NativeSessionAssignment = union(enum) {
    no_managed_tab,
    available: struct { tab_id: []const u8 },
    assigned_here: struct { tab_id: []const u8, pane_id: []const u8 },
    assigned_elsewhere: struct { tab_id: []const u8 },
    tab_full: struct { tab_id: []const u8 },
};

/// Stable generation token for one borrowed GtkWindow. GTK may allocate a new
/// Window at the exact address of a finalized predecessor, so raw pointer
/// equality is not a lifetime identity.
const WindowLifetime = struct {
    alive: bool = true,
};

fn appliedWindowWeakNotify(
    context: ?*anyopaque,
    _: *gobject.Object,
) callconv(.c) void {
    const window_lifetime: *WindowLifetime = @ptrCast(@alignCast(
        context orelse return,
    ));
    window_lifetime.alive = false;
}

pub const NativePaneView = struct {
    pane_id: []const u8,
    tab_id: []const u8,
    execution_target_id: []const u8,
    tmux_session_id: []const u8,
};


pub const CloseFocusedPaneTarget = union(enum) {
    managed: []const u8,
    native_split: *Surface,
};

pub const Executor = struct {
    const PendingLifecycle = struct {
        arena: std.heap.ArenaAllocator,
        command: []const u8 = "",
        owner: ?*Executor,
        revision: u64 = 0,
        archive: bool = false,
        transfer: bool = false,
        destination: ?[]const u8 = null,
        apply_layout: bool = false,
        focus: ?[]const u8 = null,
        background: bool = false,
        setup: bool = false,
        prompt: bool = false,
        awaiting_editor: bool = false,
    };

    const PaneReservation = struct { id: []u8, tab_id: []u8, count: usize };
    allocator: std.mem.Allocator,
    app: *Application,
    pane_badge_mode: PaneBadgeMode = .hidden,
    identity: protocol.FrontendIdentity,
    content_lifecycle: content_lifecycle.Lifecycle,
    content_hooks: ContentHooks = .{},
    managed_window: ?*Window = null,
    current: ?AppliedRenderState = null,
    applying_physical_snapshot: bool = false,
    columbus_preview: ?struct { tab: []u8, pane: []u8 } = null,
    backend_suspended: bool = false,
    workspace: workspace_state.State,
    workspace_store: ?native_workspace_store.Store = null,
    persistence_revision: u64 = 0,
    acknowledged_revision: u64 = 0,
    pending_edit: ?struct {
        revision: u64,
        workspace: []u8,
        generation: u64,
        focus: ?[]u8,
        columbus: bool,
        activate: bool,
        render: bool,
        selection: bool,
        showing: ?[]u8 = null,
        non_input: bool = false,
        file_origin: ?native_surface_transition.FileOrigin = null,
        setup: ?std.json.Parsed(setup_surface.Material) = null,
    } = null,
    catalog_loaded: bool = false,
    catalog_owner: ?*Executor = null,
    pending_lifecycle: ?PendingLifecycle = null,
    reservations: [9]?PaneReservation = @splat(null),

    pub fn sessionPaneReservations(self: *const Executor, tab_id: []const u8, excluding: []const u8) usize {
        var count: usize = 0;
        for (self.reservations) |item| if (item) |entry| {
            if (std.mem.eql(u8, entry.tab_id, tab_id) and !std.mem.eql(u8, entry.id, excluding))
                count += entry.count;
        };
        return count;
    }

    pub fn reserveSessionPanes(self: *Executor, id: []const u8, tab_id: []const u8, count: usize) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const tab = snapshot.tab(tab_id) orelse return error.TabNotFound;
        var placement = try @import("workspace_lifecycle.zig").planPanePlacement(self.allocator, tab.*, &.{}, self.sessionPaneReservations(tab_id, id), count);
        defer placement.deinit();
        if (placement.value.full) return error.TabFull;
        self.releaseSessionPanes(id);
        for (&self.reservations) |*slot| if (slot.* == null) {
            const owned_id = try self.allocator.dupe(u8, id);
            errdefer self.allocator.free(owned_id);
            slot.* = .{ .id = owned_id, .tab_id = try self.allocator.dupe(u8, tab_id), .count = count };
            return;
        };
        return error.TabFull;
    }

    pub fn releaseSessionPanes(self: *Executor, id: []const u8) void {
        for (&self.reservations) |*slot| if (slot.*) |entry| {
            if (!std.mem.eql(u8, entry.id, id)) continue;
            self.allocator.free(entry.id); self.allocator.free(entry.tab_id); slot.* = null;
        };
    }

    fn validateSessionReservations(self: *Executor, candidate: renderpkg.Snapshot) !void {
        for (candidate.tabs) |tab| {
            for (tab.panes) |pane| {
                if (!pane.isTerminal() or pane.source != null or !std.mem.startsWith(u8, pane.tmux_session_id, "$")) continue;
                const before = self.nativeWorkspaceSnapshot() orelse return error.UnregisteredSession;
                const original = (before.pane(pane.id) orelse return error.UnregisteredSession).pane;
                if (!std.mem.eql(u8, original.execution_target_id, pane.execution_target_id) or
                    !std.mem.eql(u8, original.tmux_session_id, pane.tmux_session_id)) return error.UnregisteredSession;
            }
            var count = tab.panes.len;
            for (self.reservations) |item| if (item) |entry| {
                if (std.mem.eql(u8, entry.tab_id, tab.id)) count += entry.count;
            };
            if (count > 9) return error.TabFull;
        }
    }

    pub fn init(
        allocator: std.mem.Allocator,
        app: *Application,
        identity: protocol.FrontendIdentity,
    ) Executor {
        return .{ .allocator = allocator, .app = app, .identity = identity, .content_lifecycle = content_lifecycle.Lifecycle.init(allocator, @intCast(std.os.linux.getpid()), identity.frontend_instance_id), .workspace = workspace_state.State.init(allocator), .workspace_store = native_workspace_store.Store.init(allocator) catch null };
    }

    /// Physical trees and selection are window-local. Storage and content
    /// channel generations remain owned by the original process executor.
    pub fn initWindow(owner: *Executor, workspace_id: ?[]const u8) !Executor {
        const root = owner.catalog_owner orelse owner;
        return .{
            .allocator = root.allocator, .app = root.app, .identity = root.identity,
            .content_lifecycle = content_lifecycle.Lifecycle.init(root.allocator, @intCast(std.os.linux.getpid()), root.identity.frontend_instance_id),
            .content_hooks = root.content_hooks,
            .workspace = try workspace_state.State.initShared(&root.workspace, workspace_id),
            .catalog_owner = root,
        };
    }
    fn lifecycle(self: *Executor) *content_lifecycle.Lifecycle {
        return &(self.catalog_owner orelse self).content_lifecycle;
    }
    fn submitLifecycle(self: *Executor, target: []const u8, edit: anytype, options: PendingLifecycle) !void {
        const root = self.catalog_owner orelse self;
        var pending = options;
        errdefer pending.arena.deinit();
        if (!root.catalog_loaded or root.pending_edit != null or root.pending_lifecycle != null) return error.NativeTransactionInProgress;
        const catalog = (root.workspace.catalog orelse return error.NativeWorkspaceUnavailable).value;
        const a = pending.arena.allocator();
        if (pending.destination) |id| pending.destination = try a.dupe(u8, id);
        if (pending.focus) |id| pending.focus = try a.dupe(u8, id);
        pending.command = try std.json.Stringify.valueAlloc(a, .{
            .base_revision = catalog.catalog_revision, .workspace_id = target,
            .initial_tab_id = catalog.workspaces[0].tabs[0].id, .edit = edit,
        }, .{});
        pending.awaiting_editor = pending.setup or pending.prompt;
        if (!pending.awaiting_editor) try root.enqueueLayoutCommand(pending.command);
        pending.revision = root.persistence_revision;
        root.pending_lifecycle = pending;
        if (pending.awaiting_editor) @import("main.zig").confirmSettingsPromptRetirement(root);
    }

    pub fn rememberOpenWindows(self: *Executor, ids: []const []const u8) !void {
        if ((self.catalog_owner orelse self).pending_lifecycle != null or (self.catalog_owner orelse self).pending_edit != null) return;
        const catalog = self.nativeWorkspaceCatalog() orelse return;
        var equal = catalog.open_workspace_ids.len == ids.len;
        if (equal) for (ids, catalog.open_workspace_ids) |a, b| {
            if (!std.mem.eql(u8, a, b)) { equal = false; break; }
        };
        if (equal) return;
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "open_windows", .ids = ids });
    }

    pub fn lifecycleDecision(self: *const Executor, action: []const u8, target: ?[]const u8) !std.json.Parsed(@import("workspace_lifecycle.zig").Decision) {
        return self.lifecycleDecisionFromCatalog(self.nativeWorkspaceCatalog() orelse return error.NativeWorkspaceUnavailable, action, target);
    }

    fn lifecycleDecisionFromCatalog(self: *const Executor, catalog: native_workspace_store.Catalog, action: []const u8, target: ?[]const u8) !std.json.Parsed(@import("workspace_lifecycle.zig").Decision) {
        const ids = try self.allocator.alloc([]const u8, catalog.workspaces.len);
        defer self.allocator.free(ids);
        for (catalog.workspaces, 0..) |workspace, i| ids[i] = workspace.workspace_id;
        const bound = if (self.nativeWorkspaceSnapshot()) |snapshot| snapshot.workspace_id else null;
        return @import("workspace_lifecycle.zig").decide(self.allocator, .{ .action = action, .ids = ids,
            .archived = catalog.archived_workspace_ids, .open = catalog.open_workspace_ids,
            .selected = catalog.selected_workspace_id, .bound = bound, .target = target });
    }

    pub fn archiveOrRestore(self: *Executor, archive: bool, target: []const u8) !void {
        return self.changeArchived(archive, target, false);
    }

    pub fn manageArchived(self: *Executor, archive: bool, target: []const u8) !void {
        return self.changeArchived(archive, target, true);
    }

    fn changeArchived(self: *Executor, archive: bool, target: []const u8, management: bool) !void {
        const root = self.catalog_owner orelse self;
        if (root.pending_lifecycle != null) return error.NativeTransactionInProgress;
        // Settings edits process-wide definitions; a window-local catalog view
        // overlays selection and must not become the management write candidate.
        const catalog = if (management)
            (root.workspace.catalog orelse return error.NativeWorkspaceUnavailable).value
        else
            self.nativeWorkspaceCatalog() orelse return error.NativeWorkspaceUnavailable;
        var decision = try self.lifecycleDecisionFromCatalog(catalog, if (archive) (if (management) "manage_archive" else "archive") else "restore", target);
        defer decision.deinit();
        if (decision.value.@"error" != null) return error.WorkspaceActionRejected;
        // Freeze the root window binding before changing the process selection.
        if (!root.workspace.unbound and root.workspace.workspace_id == null) {
            root.workspace.workspace_id = try root.allocator.dupe(u8, root.workspace.snapshot().?.workspace_id);
        }
        try self.workspace.begin();
        errdefer self.workspace.end();
        const retiring = archive and if (self.nativeWorkspaceSnapshot()) |snapshot| std.mem.eql(u8, snapshot.workspace_id, target) else false;
        try self.submitLifecycle(target, .{ .intent = @as([]const u8, if (archive) "archive" else "restore") }, .{
            .arena = std.heap.ArenaAllocator.init(root.allocator), .owner = if (retiring) self else null, .archive = archive,
            .prompt = retiring and @import("main.zig").settingsPromptInWindow(self.managed_window),
            .setup = retiring and self.setupRemoved(null),
        });
    }

    /// Rename only saved metadata through the same serialized catalog writer.
    pub fn suspendBackend(self:*Executor) void {
        self.backend_suspended = true;
        if(self.current)|*current|{
            current.retireAllPaneContent(self.lifecycle());
            for(current.panes.items)|*pane|if(pane.isTerminal()){pane.backend_socket="retired-backend";};
        }
        self.retryContentRetirements();
    }
    pub fn commitBackendReferences(self: *Executor, bytes: []const u8) !u64 {
        const request = try std.json.parseFromSlice(struct { base_revision: u64, edit: std.json.Value }, self.allocator, bytes, .{});
        defer request.deinit();
        const catalog = self.nativeWorkspaceCatalog() orelse return error.NativeWorkspaceUnavailable;
        if (request.value.base_revision != catalog.catalog_revision) return error.WorkspaceChanged;
        const intent = @import("workspace_transfer_window.zig").string(request.value.edit, "intent");
        if (!std.mem.eql(u8, intent, "verify") and !std.mem.eql(u8, intent, "protect_catalog") and
            !std.mem.eql(u8, intent, "resolve_catalog")) return error.InvalidWorkspaceAction;
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(request.value.edit);
        return (self.catalog_owner orelse self).persistence_revision;
    }

    pub fn setWorkspaceFont(self: *Executor, points: i64) !u64 {
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "font", .points = points });
        return (self.catalog_owner orelse self).persistence_revision;
    }

    pub fn manageResolution(self: *Executor, target: []const u8, bytes: []const u8) !u64 {
        const inputs = try std.json.parseFromSlice(struct {
            workspace_revision: u64, associations: std.json.Value, polar_instances: std.json.Value,
        }, self.allocator, bytes, .{});
        defer inputs.deinit();
        const catalog = self.nativeWorkspaceCatalog() orelse return error.NativeWorkspaceUnavailable;
        const revision = try std.math.add(u64, catalog.catalog_revision, 1);
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitTargetEdit(target, .{ .intent = "resolve_workspace",
            .workspace_revision = inputs.value.workspace_revision, .associations = inputs.value.associations,
            .polar_instances = inputs.value.polar_instances });
        return revision;
    }

    pub fn manageImport(self: *Executor, bytes: []const u8) !void {
        const imported = try std.json.parseFromSlice(std.json.Value, self.allocator, bytes, .{});
        defer imported.deinit();
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "import_copy", .copy = imported.value });
    }

    pub fn manageRename(self: *Executor, target: []const u8, name: []const u8) !void {
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitTargetEdit(target, .{ .intent = "rename_workspace", .name = name });
    }

    pub fn unbindWorkspace(self: *Executor) !void {
        if (self.nativeWorkspaceSnapshot()) |previous| {
            var empty = previous;
            var tab = (previous.tab(previous.selected_tab_id) orelse return error.InvalidSelectedTab).*;
            tab.panes = &.{}; tab.visual_pane_ids = &.{}; tab.focused_pane_id = null;
            tab.display_mode = .monitor; tab.layout.pane_order = &.{}; tab.layout.slots = &.{};
            empty.tabs = &.{tab};
            // Presentation retirement only; never a new catalog definition.
            try self.applySnapshot(empty, .force);
        }
        if (self.current) |*current| {
            current.retireAllPaneContent(self.lifecycle());
            current.deinit();
            self.current = null;
        }
        self.workspace.unbound = true;
    }

    pub fn traceSurfaceStage(self: *Executor, surface: *Surface, stage: u32) void {
        if (self.current) |*current| {
            for (current.panes.items) |pane| {
                if (pane.active and pane.isTerminal() and pane.surface == surface) {
                    @import("ipc_client.zig").trace(stage, pane.content_state.terminal.content_channel_id, pane.content_state.terminal.content_channel_generation);
                    return;
                }
            }
        }
        // Initial placeholder exists before the managed Workspace is bound.
        @import("ipc_client.zig").trace(stage, "", 0);
    }

    pub fn traceSurface(self: *Executor, surface: *Surface, key: u64) void {
        if (key == 0) return;
        const current = if (self.current) |*value| value else return;
        for (current.panes.items) |*pane| {
            if (pane.active and pane.isTerminal() and pane.surface == surface and !pane.trace_identity_emitted) {
                @import("ipc_client.zig").trace(10, pane.content_state.terminal.content_channel_id, key);
                pane.trace_identity_emitted = true;
                @import("frame_trace.zig").observe(surface.as(gtk.Widget), key);
                return;
            }
        }
    }

    pub fn deinit(self: *Executor) void {
        self.freeColumbusPreview();
        const root = self.catalog_owner orelse self;
        if (root.pending_lifecycle) |*pending| {
            if (pending.owner == self) {
                pending.owner = null;
                root.resolveEditorRetirement(false);
            }
        }
        if (self.pending_edit) |edit| {
            self.allocator.free(edit.workspace);
            if (edit.focus) |focus| self.allocator.free(focus);
            if (edit.showing) |id| self.allocator.free(id);
            if (edit.file_origin) |origin| origin.deinit();
            if (edit.setup) |setup| setup.deinit();
        }
        if (self.pending_lifecycle) |*pending| pending.arena.deinit();
        for (self.reservations) |item| if (item) |entry| {
            self.allocator.free(entry.id); self.allocator.free(entry.tab_id);
        };
        if (self.current) |*current| {
            current.retireAllPaneContent(self.lifecycle());
            current.destroyWindow();
            current.deinit();
        }
        self.retryContentRetirements();
        self.content_lifecycle.deinit();
        self.workspace.deinit();
        if (self.workspace_store) |*store| store.deinit();
        self.* = undefined;
    }

    pub fn windowRemoved(self: *Executor, window: *Window) void {
        const root = self.catalog_owner orelse self;
        if (root.pending_lifecycle) |*pending| {
            if (pending.owner == self) {
                pending.owner = null;
                root.resolveEditorRetirement(false);
            }
        }
        self.workspace.unbound = true;
        if (self.current) |*current| {
            if (current.window != window) return;
            current.retireAllPaneContent(self.lifecycle());
            current.deinit();
            self.current = null;
        }
        if (self.managed_window == window) self.managed_window = null;
    }

    /// Binds rendering to the exact managed Ghostty window that hosts the
    /// Polar Station Control Center. This pointer is borrowed; failed initial
    /// rendering and executor teardown must never destroy the window.
    pub fn setManagedWindow(self: *Executor, window: *Window) void {
        _ = self.setManagedWindowIfReady(window);
    }

    /// Binds only a ready terminal-first Window. While the current managed
    /// Window is alive, ordinary focus changes cannot move the Workspace to a
    /// different Window. After a warm Window replacement, dead native state is
    /// released and the retained Host projection is replayed once.
    pub fn setManagedWindowIfReady(self: *Executor, window: *Window) bool {
        if (window.getTabView().getNPages() == 0 or
            window.getActiveSurface() == null)
        {
            return false;
        }
        if (self.current) |*current| {
            if (current.windowExists()) {
                if (current.window == window) return false;
                // A different active Window is only a focus change while the
                // managed Workspace Window is still alive.
                return false;
            }
            current.retireAllPaneContent(self.lifecycle());
            current.deinit();
            self.current = null;
            self.managed_window = null;
        }
        if (self.managed_window) |managed| {
            if (managed == window) return true;
        }
        self.managed_window = window;
        if (self.nativeWorkspaceSnapshot()) |workspace| {
            self.applySnapshot(workspace, .force) catch |restore_error| {
                std.log.err(
                    "Polar Station native Workspace restore failed: {s}",
                    .{@errorName(restore_error)},
                );
                return false;
            };
        }
        return true;
    }

    pub fn nativePaneView(
        self: *const Executor,
        pane_id: []const u8,
    ) ?NativePaneView {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return null;
        for (snapshot.tabs) |tab| for (tab.panes) |pane| {
            if (std.mem.eql(u8, pane.id, pane_id)) return .{
                .pane_id = pane.id,
                .tab_id = tab.id,
                .execution_target_id = pane.execution_target_id,
                .tmux_session_id = pane.tmux_session_id,
            };
        };
        return null;
    }

    pub fn nativeSelectedTabId(self: *const Executor) ?[]const u8 {
        return if (self.workspace.snapshot()) |workspace| workspace.selected_tab_id else null;
    }

    pub fn nativeTabIdForPage(self: *const Executor, page: *adw.TabPage) ?[]const u8 {
        const current = self.current orelse return null;
        for (current.tabs.items) |tab| {
            if (tab.active and page.getChild() == tab.tab.as(gtk.Widget)) return tab.tab_id;
        }
        return null;
    }

    /// Borrows the one native Workspace mapping. Callers must not retain the
    /// returned slices across a native mutation.
    pub fn nativeWorkspaceSnapshot(
        self: *const Executor,
    ) ?renderpkg.Snapshot {
        return self.workspace.snapshot();
    }

    pub fn savePanelVisibility(self: *Executor, layout: bool, inbox_visible: bool) !void {
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "visibility", .layout_map = layout, .inbox = inbox_visible });
    }

    pub fn nativeWorkspaceCatalog(
        self: *const Executor,
    ) ?native_workspace_store.Catalog {
        return self.workspace.catalogView();
    }

    /// Builds the Control Center's read-only Workspace view from the native
    /// single-writer table. The Host projection contributes only display facts
    /// and action copy; it never supplies Tab order, title, mode, selection, or
    /// Pane binding truth once native persistence exists.
    pub fn nativeWorkspaceMap(
        self: *const Executor,
        allocator: std.mem.Allocator,
        rows: *workspace_view.View,
        model: *const controller_model.Model,
    ) !?controller_model.WorkspaceMap {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return .{
            .workspace_id = "", .workspace_name = "Open Workspace", .desired_revision = 0,
            .selected_tab_id = "", .tabs = &.{},
        };
        return try workspace_view.buildView(allocator, snapshot, rows, model.workspace_source, model.session_cache,
            self.workspace.observed_pane_id, snapshot.showsFoldedTabs());
    }

    pub fn nativeWorkspaceName(self: *const Executor) ?[]const u8 {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return null;
        return snapshot.workspace_name;
    }

    pub fn nativeManagedTerminalFontSize(self: *const Executor) ?u8 {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return null;
        return snapshot.font_size_points;
    }

    pub fn nativeSelectedPaneId(self: *const Executor, tab_id: []const u8) ?[]const u8 {
        return self.workspace.selectedPane(tab_id);
    }

    fn observedNativePaneId(self: *const Executor, tab_id: []const u8) ?[]const u8 {
        const current = self.current orelse return null;
        for (current.tabs.items) |tab| {
            if (!tab.active or !std.mem.eql(u8, tab.tab_id, tab_id)) continue;
            const surface = tab.tab.getActiveSurface() orelse return null;
            for (current.panes.items) |pane| {
                if (pane.active and pane.tab == tab.tab and pane.surface == surface) return pane.pane_id;
            }
        }
        return null;
    }

    /// Resolve the selected Ghostty Surface against the native Layout before
    /// closing anything. A managed Pane must use the same remove_pane intent
    /// as its Control Center control; only an unregistered extra Split may be
    /// closed directly, and never when it is the Tab's lone Surface.
    pub fn closeFocusedPaneTarget(
        self: *const Executor,
        window: *Window,
    ) ?CloseFocusedPaneTarget {
        const page = window.getTabView().getSelectedPage() orelse return null;
        const tab = gobject.ext.cast(Tab, page.getChild()) orelse return null;
        const surface = tab.getActiveSurface() orelse return null;
        if (window.getActiveSurface() != surface) return null;

        if (self.current) |*current| {
            if (current.window == window) {
                if (!current.windowExists()) return null;
                for (current.panes.items) |pane| {
                    if (pane.surface == surface) {
                        if (!pane.active or pane.tab != tab) return null;
                        return .{ .managed = pane.pane_id };
                    }
                }
                for (current.tabs.items) |binding| {
                    if (binding.tab == tab) {
                        if (!binding.active or binding.placeholder_surface == surface)
                            return null;
                        break;
                    }
                }
            }
        } else if (self.managed_window == window) {
            // Workspace restoration has not established authoritative bindings.
            return null;
        }

        if (!tab.getSplitTree().getIsSplit()) return null;
        return .{ .native_split = surface };
    }

    /// Delivers one Host-authorized Inbox draft to the exact managed Surface.
    /// No clipboard, shell command, or tmux send-keys path is involved.
    pub fn deliverInboxText(
        self: *Executor,
        workspace_id: []const u8,
        tab_id: []const u8,
        pane_id: []const u8,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
        text: []const u8,
        send: bool,
    ) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse
            return error.WorkspaceUnavailable;
        if (!std.mem.eql(u8, snapshot.workspace_id, workspace_id))
            return error.WorkspaceUnavailable;
        const tab = snapshot.tab(tab_id) orelse return error.TabNotFound;
        const desired = tab.pane(pane_id) orelse return error.PaneNotFound;
        if (!std.mem.eql(u8, desired.execution_target_id, execution_target_id) or
            !std.mem.eql(u8, desired.tmux_session_id, tmux_session_id))
            return error.StaleInboxSessionBinding;
        _ = try self.applyNativeWorkspaceAction(.{
            .activate_pane = .{ .pane_id = pane_id },
        });
        const current = if (self.current) |*value| value else return error.WorkspaceUnavailable;
        const pane = current.findPane(pane_id) orelse return error.PaneNotFound;
        if (!pane.isTerminal() or !std.mem.eql(u8, pane.content_state.terminal.execution_target_id, execution_target_id) or
            !std.mem.eql(u8, pane.content_state.terminal.tmux_session_id, tmux_session_id) or
            !pane.active) return error.StaleInboxSessionBinding;
        const core = pane.surface.core() orelse return error.SurfaceUnavailable;
        if (send) {
            const payload = try std.fmt.allocPrint(self.allocator, "{s}\r", .{text});
            defer self.allocator.free(payload);
            try core.textCallback(payload);
        } else {
            try core.textCallback(text);
        }
    }

    /// Host Session facts never mutate native membership or physical identity.
    pub fn applyControlProjection(self: *Executor, projection: *const controller_model.Projection) !void {
        _ = projection;
        if (self.current == null) if (self.nativeWorkspaceSnapshot()) |snapshot| {
            try self.applySnapshot(snapshot, .preserve_native);
        };
    }

    /// Applies a relayed Companion command to the native single-writer table
    /// without consulting or committing a Host Workspace projection.
    fn tabNumber(snapshot: renderpkg.Snapshot, id: []const u8) !usize {
        for (snapshot.tabs, 0..) |tab, i| if (std.mem.eql(u8, tab.id, id)) return i;
        return error.UnknownTab;
    }

    pub fn applyNativeWorkspaceAction(
        self: *Executor,
        action: control_intent.Action,
    ) !bool {
        if (!workspace_state.isNativeWorkspaceAction(action)) return false;
        if (self.workspace.catalogView() == null) {
            return error.NativeWorkspaceUnavailable;
        }
        if (action == .delete_tab) { try self.performNativeTabAction("close_tab", action.delete_tab.tab_id, null); return true; }
        if (action == .rename_tab) { try self.performNativeTabAction("rename_tab", action.rename_tab.tab_id, action.rename_tab.title); return true; }
        if (action == .use_existing_session) {
            const selection = action.use_existing_session;
            const workspace = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
            if (!std.mem.eql(u8, workspace.workspace_id, selection.workspace_id)) return error.WorkspaceChanged;
            const old = workspace.sessionPane(selection.execution_target_id, selection.tmux_session_id) != null;
            if (!old) return true;
        }
        try self.workspace.begin();
        // A retirement confirmation transfers this admitted writer to the
        // existing lifecycle transaction until decline or persistence reply.
        defer if ((self.catalog_owner orelse self).pending_lifecycle == null and (self.catalog_owner orelse self).pending_edit == null) self.workspace.end();
        switch (action) {
            .tab_group => |group| {
                const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
                const index: ?usize = if (group.tab_id) |id| try tabNumber(snapshot, id) else null;
                const placement: ?struct { neighbor: usize, after: bool } = if (group.placement) |place|
                    .{ .neighbor = try tabNumber(snapshot, place.neighbor), .after = place.after }
                else null;
                try self.submitEdit(.{ .intent = "tab_group", .action = .{
                    .operation = @tagName(group.operation), .index = index, .placement = placement,
                } });
            },
            .rename_workspace => |v| try self.submitEdit(.{ .intent = "rename_workspace", .name = v.name }),
            .add_tab => |v| {
                const generated = if (v.tab_id == null) try workspace_state.newNativeIdentifier(self.allocator) else null;
                defer if (generated) |id| self.allocator.free(id);
                try self.submitEdit(.{ .intent = "add_tab", .tab_id = v.tab_id orelse generated.?, .title = v.title });
            },
            .set_managed_terminal_font_size => |v| try self.submitEdit(.{ .intent = "font", .points = v.points }),
            .use_existing_session => |v| try self.submitEdit(.{ .intent = "replace_lost_session",
                .session = .{ .execution_target_id = v.execution_target_id, .tmux_session_id = v.tmux_session_id },
                .replacement = .{ .execution_target_id = v.replacement.execution_target_id, .tmux_session_id = v.replacement.tmux_session_id } }),
            .toggle_session_assignment => |v| {
                const tab = v.tab_id orelse self.nativeSelectedTabId() orelse return error.SourceTabUnavailable;
                const generated = if (v.pane_id == null) try workspace_state.newNativeIdentifier(self.allocator) else null;
                defer if (generated) |id| self.allocator.free(id);
                try self.submitEdit(.{ .intent = "toggle_session", .tab_id = tab, .pane_id = v.pane_id orelse generated.?,
                    .session = .{ .execution_target_id = v.execution_target_id, .tmux_session_id = v.tmux_session_id },
                    .focus_created = v.promote_new, .reserved = self.sessionPaneReservations(tab, v.pane_id orelse "") });
            },
            .move_pane => |v| {
                const saved = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
                const dest = saved.tab(v.to_tab_id) orelse return error.UnknownTab;
                if (self.sessionPaneReservations(dest.id, "") != 0) return error.NativeTransactionInProgress;
                try self.submitEdit(.{ .intent = "move_pane", .from_tab_id = v.from_tab_id, .to_tab_id = v.to_tab_id,
                    .pane_id = v.pane_id, .to_index = if (v.stay_in_source) dest.panes.len else v.to_index,
                    .stay_in_source = v.stay_in_source, .active = self.observedNativePaneId(v.from_tab_id) });
            },
            .select_tab => |v| try self.submitEdit(.{ .intent = "select_tab", .tab_id = v.tab_id }),
            .reorder_tab => |v| try self.submitEdit(.{ .intent = "reorder_tab", .tab_id = v.tab_id, .to_index = v.to_index }),
            .reorder_pane => |v| try self.submitEdit(.{ .intent = "reorder_pane", .tab_id = v.tab_id, .pane_id = v.pane_id, .to_index = v.to_index }),
            .set_pane_hidden => |v| try self.submitEdit(.{ .intent = "set_hidden", .tab_id = v.tab_id, .pane_id = v.pane_id, .hidden = v.hidden }),
            inline .activate_pane, .select_pane => |v| {
                const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
                const location = snapshot.pane(v.pane_id) orelse return error.PaneNotFound;
                try self.submitEdit(.{ .intent = "select_pane", .tab_id = location.tab.id, .pane_id = v.pane_id, .activate = action == .activate_pane });
            },
            .toggle_display_mode => |v| try self.submitEdit(.{ .intent = "toggle_mode", .tab_id = v.tab_id, .pane_id = self.observedNativePaneId(v.tab_id) }),
            else => {
                if (workspace_state.isNativeCatalogAction(action)) return self.applyNativeCatalogAction(action);
                return self.applyWorkspaceAction(action);
            },
        }
        return true;
    }

    pub fn hasSessionView(self: *const Executor, execution: []const u8, session: []const u8) bool {
        return self.nativePaneIdForSession(execution, session) != null;
    }
    pub const ShownView = struct { workspace: []const u8, tab: []const u8, pane: []const u8, reused: bool };
    pub fn showSession(self: *Executor, execution: []const u8, session: []const u8) !ShownView {
        const before=self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const selected=self.nativeSelectedTabId() orelse return error.SourceTabUnavailable;
        var chosen = selected;
        var reused = false;
        for (before.tabs) |tab| {
            if (self.nativePaneIdForSessionInTab(tab.id, execution, session) != null) {
                chosen = tab.id;
                reused = true;
                if (std.mem.eql(u8, chosen, selected)) break;
            }
        }
        const pane = try self.showTerminal(chosen, execution, session, null);
        if (self.managed_window) |window| window.as(gtk.Window).present();
        return .{ .workspace = before.workspace_id, .tab = chosen, .pane = pane, .reused = reused };
    }

    pub fn ensureTerminalVisible(self: *Executor, source_pane: []const u8, execution: []const u8, session: []const u8) ![]const u8 {
        const before = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const selected = self.nativeSelectedTabId() orelse return error.SourceTabUnavailable;
        const tab = before.tab(selected) orelse return error.SourceTabUnavailable;
        if (source_pane.len != 0 and tab.pane(source_pane) == null) return error.SourcePaneUnavailable;
        return self.showTerminal(selected, execution, session, source_pane);
    }

    fn showTerminal(self: *Executor, tab: []const u8, execution: []const u8, session: []const u8, editor: ?[]const u8) ![]const u8 {
        const root = self.catalog_owner orelse self;
        const id = if (self.nativePaneIdForSessionInTab(tab, execution, session)) |existing|
            try root.allocator.dupe(u8, existing) else try workspace_state.newNativeIdentifier(root.allocator);
        errdefer root.allocator.free(id);
        const focus = try root.allocator.dupe(u8, editor orelse id);
        errdefer root.allocator.free(focus);
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "show_terminal", .tab_id = tab, .pane_id = id,
            .session = .{ .execution_target_id = execution, .tmux_session_id = session },
            .reserved = self.sessionPaneReservations(tab, ""), .select = editor == null });
        root.pending_edit.?.showing = id;
        root.pending_edit.?.focus = focus;
        root.pending_edit.?.activate = focus.len != 0;
        return id;
    }
    pub fn terminalViewState(self: *const Executor, pane_id: []const u8, execution: []const u8, session: []const u8) enum { pending, ready, unavailable } {
        if ((self.catalog_owner orelse self).pending_edit) |pending| {
            if (pending.showing) |id| if (std.mem.eql(u8, id, pane_id)) return .pending;
        }
        const current = if (self.current) |*value| value else return .unavailable;
        for (current.panes.items) |*pane| {
            if (!std.mem.eql(u8,pane.pane_id,pane_id)) continue;
            if (!pane.active or !pane.isTerminal() or !std.mem.eql(u8,pane.content_state.terminal.execution_target_id,execution) or !std.mem.eql(u8,pane.content_state.terminal.tmux_session_id,session)) return .unavailable;
            if (pane.content_state.terminal.content_error != null) return .unavailable;
            return if (pane.content_state.terminal.view_ready) .ready else .pending;
        }
        return .unavailable;
    }

    pub fn checkColumbusCapacity(self: *Executor) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const tab = snapshot.tab(snapshot.selected_tab_id) orelse return error.UnknownTab;
        var placement = try @import("workspace_lifecycle.zig").planPanePlacement(
            self.allocator, tab.*, &.{}, self.sessionPaneReservations(tab.id, ""), 1,
        );
        defer placement.deinit();
        if (placement.value.full) return error.TabFull;
    }

    fn freeColumbusPreview(self: *Executor) void {
        const preview = self.columbus_preview orelse return;
        self.columbus_preview = null;
        self.allocator.free(preview.tab);
        self.allocator.free(preview.pane);
    }

    pub fn columbusPreviewSession(self: *Executor) ?controller_model.SessionIdentity {
        const preview = self.columbus_preview orelse return null;
        const current = if (self.current) |*value| value else return null;
        const binding = current.findPane(preview.pane) orelse return null;
        if (!binding.isTerminal() or !std.mem.eql(u8, binding.tab_id, preview.tab)) return null;
        const terminal = binding.content_state.terminal;
        return .{ .execution_target_id = terminal.execution_target_id, .tmux_session_id = terminal.tmux_session_id };
    }

    fn checkColumbusTab(self: *const Executor, tab_id: []const u8) !void {
        const logical = self.nativeSelectedTabId() orelse return error.WorkspaceChanged;
        const current = if (self.current) |*value| value else return error.ManagedWindowUnavailable;
        if (!std.mem.eql(u8, logical, tab_id) or !std.mem.eql(u8, current.activeNativeTabId() orelse "", tab_id))
            return error.WorkspaceChanged;
    }

    pub fn previewColumbusPane(self: *Executor, identity: controller_model.SessionIdentity) !void {
        const source = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const candidate = try workspace_state.State.planColumbus(arena.allocator(), source, source.selected_tab_id,
            &.{identity}, false, self.sessionPaneReservations(source.selected_tab_id, ""));
        const tab = candidate.tab(candidate.selected_tab_id) orelse return error.UnknownTab;
        const target = tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) orelse return error.UnknownPane;
        try self.checkColumbusTab(tab.id);
        if (self.columbus_preview != null) return error.WorkspaceChanged;
        self.columbus_preview = blk: {
            const saved_tab = try self.allocator.dupe(u8, tab.id);
            errdefer self.allocator.free(saved_tab);
            break :blk .{ .tab = saved_tab, .pane = try self.allocator.dupe(u8, target.id) };
        };
        errdefer self.closeColumbusPane() catch |err| std.log.warn("Restore Columbus layout: {s}", .{@errorName(err)});

        try self.applySnapshot(candidate, .force);
        const current = if (self.current) |*value| value else return error.ManagedWindowUnavailable;
        const pane = current.findPane(target.id) orelse return error.UnknownPane;
        const split = pane.tab.getSplitTree();
        const tree = split.getTree() orelse return error.InvalidLayout;
        const handle = tree.locate(pane.surface) orelse return error.UnknownPane;
        if (tree.nodes.len > 1) {
            tree.zoom(handle);
            split.as(gobject.Object).notify("tree");
        }
        try current.focusTab(tab.id, target.id);
        self.activateSelectedConversation();
    }

    fn releaseColumbusZoom(self: *Executor) void {
        const preview = self.columbus_preview orelse return;
        defer self.freeColumbusPreview();
        if (self.current) |*current| if (current.findTab(preview.tab)) |tab| {
            const split = tab.tab.getSplitTree();
            if (split.getTree()) |tree| if (tree.zoomed != null) {
                tree.zoom(null);
                split.as(gobject.Object).notify("tree");
            };
        };
    }

    pub fn closeColumbusPane(self: *Executor) !void {
        if (self.columbus_preview == null) return;
        self.releaseColumbusZoom();
        const workspace = self.nativeWorkspaceSnapshot() orelse return;
        try self.applySnapshot(workspace, .preserve_native);
        try self.checkColumbusTab(workspace.selected_tab_id);
        try self.focusTerminal(workspace, self.workspace.selectedPane(workspace.selected_tab_id));
    }

    pub fn placeColumbus(self: *Executor, workspace_id: []const u8, tab_id: []const u8,
        sessions: []const controller_model.SessionIdentity, batch: bool) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        if (!std.mem.eql(u8, snapshot.workspace_id, workspace_id)) return error.WorkspaceChanged;
        if (!batch) try self.checkColumbusTab(tab_id);
        // Promote only the exact preview binding. The virtual Pane ID survives
        // the save so the physical tree can retain the same Surface.
        const preview_id = if (!batch and sessions.len == 1) blk: {
            const preview = self.columbus_preview orelse break :blk null;
            const live = self.columbusPreviewSession() orelse break :blk null;
            if (!std.mem.eql(u8, preview.tab, tab_id) or
                !std.mem.eql(u8, sessions[0].execution_target_id, live.execution_target_id) or
                !std.mem.eql(u8, sessions[0].tmux_session_id, live.tmux_session_id)) break :blk null;
            break :blk preview.pane;
        } else null;
        try self.workspace.begin();
        errdefer self.workspace.end();
        if (batch) return self.submitEdit(.{ .intent = "columbus_batch", .sessions = sessions });
        if (sessions.len != 1) return error.InvalidSessionBinding;
        const tab = snapshot.tab(tab_id) orelse return error.TabNotFound;
        const reserved = self.sessionPaneReservations(tab_id, "");
        var placement = try @import("workspace_lifecycle.zig").planPanePlacement(self.allocator, tab.*, sessions, reserved, 0);
        defer placement.deinit();
        if (placement.value.full) return error.TabFull;
        try self.submitEdit(.{ .intent = "keep_session", .tab_id = tab_id, .pane_id = preview_id, .session = sessions[0], .reserved = reserved });
    }

    pub fn appendSessions(self: *Executor, workspace_id: []const u8, tab_id: []const u8, sessions: []const controller_model.SessionIdentity) !void {
        return self.completeResumePlacement(workspace_id, tab_id, sessions, false);
    }

    /// One receipt covers both the entire batch and its optional promotion to MAIN.
    pub fn completeResumePlacement(self: *Executor, workspace_id: []const u8, tab_id: []const u8,
        sessions: []const controller_model.SessionIdentity, focus_single: bool) !void {
        const before = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        if (!std.mem.eql(u8, before.workspace_id, workspace_id)) return error.WorkspaceChanged;
        if (before.tab(tab_id) == null) return error.UnknownTab;
        const promote = focus_single and sessions.len == 1 and std.mem.eql(u8, before.selected_tab_id, tab_id);
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "append_sessions", .tab_id = tab_id, .sessions = sessions,
            .focus_single = promote, .reserved = self.sessionPaneReservations(tab_id, "") });
    }

    /// Local pointer placement uses the same native commit and Surface reuse
    /// path as other Workspace edits, without adding a Host intent.
    pub fn applyPaneDrop(self: *Executor, drop: pane_interaction.PaneDrop) !bool {
        const current = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const candidate = try pane_interaction.planDrop(arena.allocator(), current, drop) orelse return false;
        const source = current.tab(drop.from_tab_id).?.pane(drop.pane_id).?;
        const target = candidate.tab(drop.to_tab_id).?;
        const survivor = if (target.pane(drop.pane_id)) |moved| moved else
            target.sessionPane(source.execution_target_id, source.tmux_session_id) orelse return error.UnknownPane;
        const root = self.catalog_owner orelse self;
        const focus_id = try root.allocator.dupe(u8, survivor.id);
        errdefer root.allocator.free(focus_id);
        const index = for (target.panes, 0..) |pane, i| {
            if (std.mem.eql(u8, pane.id, survivor.id)) break i;
        } else return error.UnknownPane;
        try self.validateSessionReservations(candidate);
        try self.workspace.begin();
        errdefer self.workspace.end();
        if (std.mem.eql(u8, drop.from_tab_id, drop.to_tab_id)) {
            try self.submitEdit(.{ .intent = "reorder_pane", .tab_id = drop.to_tab_id, .pane_id = drop.pane_id, .to_index = index });
        } else {
            try self.submitEdit(.{ .intent = "move_pane", .from_tab_id = drop.from_tab_id, .to_tab_id = drop.to_tab_id,
                .pane_id = drop.pane_id, .to_index = index, .active = self.observedNativePaneId(drop.from_tab_id) });
        }
        root.pending_edit.?.activate = true;
        root.pending_edit.?.focus = focus_id;
        return true;
    }

    pub fn repairNativeWorkspace(self: *Executor) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse
            return error.NativeWorkspaceUnavailable;
        if (self.current) |*current| {
            try current.reconnectSavedPaneContent(self.lifecycle());
        }
        try self.applySnapshot(snapshot, .force);
        if (self.current) |*current| try current.focusTab(snapshot.selected_tab_id, snapshot.tab(snapshot.selected_tab_id).?.focused_pane_id);
    }

    pub fn isStructuralAction(action: control_intent.Action) bool {
        return workspace_state.isNativeWorkspaceAction(action);
    }

    pub const QuickCreateTarget = struct { workspace_id: []const u8, tab_id: []const u8, source: ?controller_model.SessionIdentity };

    pub fn quickCreateTarget(self: *const Executor, window: *Window) !QuickCreateTarget {
        const current = self.current orelse return error.NativeWorkspaceUnavailable;
        if (current.window != window) return error.UnknownWindow;
        const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const tab_id = current.activeNativeTabId() orelse return error.UnknownTab;
        const tab = snapshot.tab(tab_id) orelse return error.UnknownTab;
        const pane_id = if (tab.display_mode == .focus) tab.focused_pane_id else self.nativeSelectedPaneId(tab.id);
        const pane = if (pane_id) |id| tab.pane(id) else null;
        return .{ .workspace_id = snapshot.workspace_id, .tab_id = tab.id, .source = if (pane) |p| if (p.content == null and p.execution_target_id.len > 0 and p.tmux_session_id.len > 0) .{ .execution_target_id = p.execution_target_id, .tmux_session_id = p.tmux_session_id } else null else null };
    }

    /// Focus order is accepted logical state; physical trees only execute it.
    pub fn canCycleNativeFocus(self: *Executor) bool {
        return (self.nativeFocusCycleTarget(.next) catch null) != null;
    }
    pub fn nativeFocusCycleTarget(self: *Executor, direction: native_layout.FocusCycleDirection) !?[]const u8 {
        const workspace = self.nativeWorkspaceSnapshot() orelse return null;
        const tab = workspace.tab(workspace.selected_tab_id) orelse return null;
        if (tab.display_mode != .focus or tab.panes.len <= 1 or tab.panes.len > 9) return null;
        var canonical: [9][]const u8 = undefined;
        var count: usize = 0;
        for (tab.panes) |pane| {
            if (pane.hidden) continue;
            canonical[count] = pane.id;
            count += 1;
        }
        if (count < 2) return null;
        var order: [9][]const u8 = undefined;
        const cycle = try native_layout.cycleFocus(canonical[0..count], tab.visibleOrder(&order), direction);
        return if (cycle.changed) cycle.mainPaneId() else null;
    }
    pub fn nativeFocusSidebarTarget(self: *Executor, slot: u8) !?[]const u8 {
        const workspace = self.nativeWorkspaceSnapshot() orelse return null;
        const tab = workspace.tab(workspace.selected_tab_id) orelse return null;
        if (tab.display_mode != .focus or slot < 1 or slot >= tab.visual_pane_ids.len) return null;
        var order: [9][]const u8 = undefined;
        const visible = tab.visibleOrder(&order);
        return if (slot < visible.len) visible[slot] else null;
    }

    /// Numbers follow canonical managed Pane identity, not the mutable Focus
    /// visual slots. An unregistered Ghostty Split has no number.
    pub fn nativeNumberedPaneTarget(self: *const Executor, number: u8) ?[]const u8 {
        if (number < 1 or number > 9) return null;
        const selected_tab_id = self.nativeSelectedTabId() orelse return null;
        const workspace = self.nativeWorkspaceSnapshot() orelse return null;
        const selected = workspace.tab(selected_tab_id) orelse return null;
        const index: usize = @as(usize, number) - 1;
        if (index >= selected.panes.len) return null;
        return selected.panes[index].id;
    }

    const pane_number_sizes = [_]struct { pixels: c_int, css_class: [:0]const u8 }{
        .{ .pixels = 32, .css_class = "polar-pane-number-size-32" },
        .{ .pixels = 48, .css_class = "polar-pane-number-size-48" },
        .{ .pixels = 64, .css_class = "polar-pane-number-size-64" },
        .{ .pixels = 96, .css_class = "polar-pane-number-size-96" },
        .{ .pixels = 128, .css_class = "polar-pane-number-size-128" },
        .{ .pixels = 160, .css_class = "polar-pane-number-size-160" },
        .{ .pixels = 192, .css_class = "polar-pane-number-size-192" },
        .{ .pixels = 256, .css_class = "polar-pane-number-size-256" },
        .{ .pixels = 320, .css_class = "polar-pane-number-size-320" },
        .{ .pixels = 384, .css_class = "polar-pane-number-size-384" },
        .{ .pixels = 448, .css_class = "polar-pane-number-size-448" },
        .{ .pixels = 512, .css_class = "polar-pane-number-size-512" },
        .{ .pixels = 640, .css_class = "polar-pane-number-size-640" },
        .{ .pixels = 768, .css_class = "polar-pane-number-size-768" },
        .{ .pixels = 896, .css_class = "polar-pane-number-size-896" },
    };

    const PaneIdentity = struct {
        const key = "station-pane-identity";
        const InputBar = @import("input_bar.zig").InputBar;
        frame: *gtk.Widget,
        number: *gtk.Label,
        pill: *gtk.Widget,
        name: *gtk.Label,
        mark: *gtk.Widget,
        icon: *gtk.DrawingArea,
        icon_path: ?[:0]u8 = null,
        size_class: ?[:0]const u8 = null,

        fn destroy(data: ?*anyopaque) callconv(.c) void {
            const self: *PaneIdentity = @ptrCast(@alignCast(data orelse return));
            if (self.icon_path) |path| std.heap.page_allocator.free(path);
            std.heap.page_allocator.destroy(self);
        }

        fn create(overlay: *gtk.Overlay) !*PaneIdentity {
            const self = try std.heap.page_allocator.create(PaneIdentity);
            const frame = gtk.Overlay.new();
            const widget = frame.as(gtk.Widget);
            widget.addCssClass("polar-pane-identity");
            widget.setCanTarget(0);
            const probe = gtk.DrawingArea.new();
            frame.setChild(probe.as(gtk.Widget));
            const stack = gtk.Box.new(.vertical, 0);
            stack.as(gtk.Widget).setValign(.center);
            const digit = gtk.Label.new("");
            digit.as(gtk.Widget).addCssClass("polar-pane-number");
            stack.append(digit.as(gtk.Widget));
            const pill = gtk.Box.new(.horizontal, 7);
            pill.as(gtk.Widget).setHalign(.center);
            pill.as(gtk.Widget).addCssClass("polar-pane-title");
            const icon = InputBar.paneIcon();
            const name = gtk.Label.new("");
            name.setEllipsize(.middle);
            name.setSingleLineMode(1);
            name.setMaxWidthChars(38);
            const mark = gtk.Label.new("✓").as(gtk.Widget);
            pill.append(icon.as(gtk.Widget));
            pill.append(name.as(gtk.Widget));
            pill.append(mark);
            stack.append(pill.as(gtk.Widget));
            frame.addOverlay(stack.as(gtk.Widget));
            frame.setClipOverlay(stack.as(gtk.Widget), 1);
            self.* = .{ .frame = widget, .number = digit, .pill = pill.as(gtk.Widget), .name = name, .mark = mark, .icon = icon };
            _ = gtk.DrawingArea.signals.resize.connect(probe, *PaneIdentity, resized, self, .{});
            overlay.addOverlay(widget);
            overlay.setMeasureOverlay(widget, 0);
            overlay.setClipOverlay(widget, 1);
            overlay.as(gobject.Object).setDataFull(key, self, destroy);
            self.resize(overlay.as(gtk.Widget).getWidth(), overlay.as(gtk.Widget).getHeight());
            return self;
        }

        fn resized(_: *gtk.DrawingArea, width: c_int, height: c_int, self: *PaneIdentity) callconv(.c) void {
            self.resize(width, height);
        }

        fn resize(self: *PaneIdentity, width: c_int, height: c_int) void {
            const target = @min(@divTrunc(@max(0, @min(width, height)) * 7, 10), @divTrunc(height - 52, 3) * 2);
            var selected = pane_number_sizes[0].css_class;
            for (pane_number_sizes) |size| {
                if (size.pixels <= target) selected = size.css_class;
            }
            const widget = self.number.as(gtk.Widget);
            if (self.size_class) |previous| {
                if (std.mem.eql(u8, previous, selected)) return;
                widget.removeCssClass(previous);
            }
            widget.addCssClass(selected);
            self.size_class = selected;
        }

        fn show(self: *PaneIdentity, arena: std.mem.Allocator, row: controller_model.PaneChoice, mode: PaneBadgeMode, active: bool) !void {
            var buf: [4]u8 = undefined;
            const ordinal = try std.mem.printSentinel(&buf, "{d}", .{row.number}, 0);
            if (!std.mem.eql(u8, std.mem.span(self.number.getLabel()), ordinal)) self.number.setText(ordinal);
            const full = mode == .identity;
            self.pill.setVisible(@intFromBool(full));
            if (full) {
                self.frame.removeCssClass("number-only");
                if (!std.mem.eql(u8, std.mem.span(self.name.getLabel()), row.title))
                    self.name.setText(try arena.dupeSentinel(u8, row.title, 0));
                if (self.icon_path == null or !std.mem.eql(u8, self.icon_path.?, row.icon_path)) {
                    const path = try std.heap.page_allocator.dupeSentinel(u8, row.icon_path, 0);
                    if (self.icon_path) |old| std.heap.page_allocator.free(old);
                    self.icon_path = path;
                    InputBar.setPaneIcon(self.icon, path);
                }
            } else self.frame.addCssClass("number-only");
            self.mark.setVisible(@intFromBool(full and active));
            if (full and active) self.frame.addCssClass("current") else self.frame.removeCssClass("current");
            self.frame.setVisible(1);
        }
    };

    pub fn setPaneBadgeMode(
        self: *Executor,
        window: *Window,
        mode: PaneBadgeMode,
        source: workspace_view.Source,
    ) void {
        self.pane_badge_mode = mode;
        const current = if (self.current) |*value| value else return;
        if (current.window != window or !current.windowExists()) return;
        var scratch = std.heap.ArenaAllocator.init(self.allocator);
        defer scratch.deinit();
        const arena = scratch.allocator();
        const tab_id = if (mode != .hidden) current.activeNativeTabId() else null;
        const workspace = self.nativeWorkspaceSnapshot();
        const selected = if (tab_id != null and workspace != null) workspace.?.tab(tab_id.?) else null;
        const rows: []const controller_model.PaneChoice = if (selected) |tab|
            workspace_view.paneChoices(arena, tab.*, source) catch &.{}
        else &.{};
        const active_id = if (selected) |tab|
            (if (tab.display_mode == .focus) tab.focused_pane_id else self.nativeSelectedPaneId(tab.id))
        else null;
        for (current.panes.items) |pane| {
            if (!pane.active) continue;
            const child = pane.surface.as(adw.Bin).getChild() orelse continue;
            const overlay = gobject.ext.cast(gtk.Overlay, child) orelse continue;
            const existing: ?*PaneIdentity = if (overlay.as(gobject.Object).getData(PaneIdentity.key)) |ptr|
                @ptrCast(@alignCast(ptr))
            else null;
            const target = for (rows) |row| {
                if (!row.hidden and std.mem.eql(u8, row.id, pane.pane_id) and
                    std.mem.eql(u8, pane.tab_id, tab_id.?)) break row;
            } else null;
            if (target) |row| {
                const identity = existing orelse PaneIdentity.create(overlay) catch continue;
                const active = if (active_id) |id| std.mem.eql(u8, id, row.id) else false;
                identity.show(arena, row, mode, active) catch identity.frame.setVisible(0);
            } else if (existing) |identity| identity.frame.setVisible(0);
        }
    }

    pub fn moveNativeTab(self: *Executor, tab_id: []const u8, target_id: ?[]const u8, new_name: []const u8) !void {
        const root = self.catalog_owner orelse self;
        if (root.pending_lifecycle != null) return error.NativeTransactionInProgress;
        if (!root.workspace.unbound and root.workspace.workspace_id == null) {
            root.workspace.workspace_id = try root.allocator.dupe(u8, root.workspace.snapshot().?.workspace_id);
        }
        const before = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        try self.workspace.begin();
        errdefer self.workspace.end();
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        const destination = target_id orelse try workspace_state.newNativeIdentifier(a);
        const replacement: ?[]const u8 = if (before.tabs.len == 1) try workspace_state.newNativeIdentifier(a) else null;
        const options = PendingLifecycle{ .arena = std.heap.ArenaAllocator.init(root.allocator), .owner = self,
            .transfer = true, .destination = destination };
        if (target_id != null) {
            try self.submitLifecycle(before.workspace_id, .{ .intent = "transfer_tab", .target_workspace_id = destination,
                .tab_id = tab_id, .replacement_tab_id = replacement }, options);
        } else {
            try self.submitLifecycle(before.workspace_id, .{ .intent = "transfer_to_new", .id = destination,
                .name = new_name, .initial_tab_id = try workspace_state.newNativeIdentifier(a),
                .tab_id = tab_id, .replacement_tab_id = replacement }, options);
        }
    }
    pub fn resumeBackend(self: *Executor) !void {
        self.backend_suspended = false;
        try self.refreshTransferredWorkspace();
    }

    pub fn applySavedWorkspaceFont(self: *Executor) !void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const applied = if (self.current) |*value| value else return;
        try applied.synchronizeManagedFontSize(snapshot.font_size_points);
    }

    pub fn refreshEditedWorkspace(self: *Executor) !void {
        if (self.nativeWorkspaceSnapshot()) |snapshot| try self.applySnapshot(snapshot, .preserve_native);
    }

    pub fn refreshTransferredWorkspace(self: *Executor) !void {
        if (self.nativeWorkspaceSnapshot()) |snapshot| try self.applySnapshot(snapshot, .force);
    }

    pub fn nativePaneIdForSurface(self: *const Executor, surface: *Surface) ?[]const u8 {
        if (self.current) |current| for (current.panes.items) |pane| {
            if (pane.active and pane.surface == surface) return pane.pane_id;
        };
        return null;
    }

    pub fn nativeActionDecision(self: *const Executor, action: []const u8, tab_id: ?[]const u8) !std.json.Parsed(@import("workspace_lifecycle.zig").Decision) {
        const catalog = self.nativeWorkspaceCatalog() orelse return error.NativeWorkspaceUnavailable;
        const snapshot = self.nativeWorkspaceSnapshot();
        const ids = try self.allocator.alloc([]const u8, catalog.workspaces.len);
        defer self.allocator.free(ids);
        for (catalog.workspaces, 0..) |workspace, i| ids[i] = workspace.workspace_id;
        var index: ?usize = null;
        if (snapshot) |workspace| for (workspace.tabs, 0..) |tab, i| {
            if (tab_id != null and std.mem.eql(u8, tab.id, tab_id.?)) { index = i; break; }
        };
        const name = try std.fmt.allocPrint(self.allocator, "native.{s}", .{action});
        defer self.allocator.free(name);
        return @import("workspace_lifecycle.zig").decide(self.allocator, .{ .action = name, .ids = ids,
            .archived = catalog.archived_workspace_ids, .open = catalog.open_workspace_ids,
            .selected = catalog.selected_workspace_id, .bound = if (snapshot) |w| w.workspace_id else null,
            .target = @as(?[]const u8, null), .tab_count = if (snapshot) |w| w.tabs.len else @as(usize, 0), .tab_index = index });
    }

    pub fn performNativeTabAction(self: *Executor, action: []const u8, tab_id: []const u8, title: ?[]const u8) !void {
        var decision = try self.nativeActionDecision(action, tab_id);
        defer decision.deinit();
        if (decision.value.@"error" != null) return error.NativeActionDisabled;
        if (std.mem.eql(u8, decision.value.effect, "close")) {
            if (self.managed_window) |window| { _ = @import("main.zig").closeManagedWindow(window); }
            return;
        }
        try self.workspace.begin();
        defer if ((self.catalog_owner orelse self).pending_lifecycle == null and (self.catalog_owner orelse self).pending_edit == null) self.workspace.end();
        const before = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        var candidate = before;
        if (std.mem.eql(u8, action, "rename_tab")) {
            const trimmed = std.mem.trim(u8, title orelse "", " \t\r\n");
            if (trimmed.len == 0) return error.InvalidTabTitle;
            return self.submitEdit(.{ .intent = "rename_tab", .tab_id = tab_id, .title = trimmed });
        } else {
            var right = false;
            for (before.tabs) |tab| {
                const target = std.mem.eql(u8, tab.id, tab_id);
                const remove = if (std.mem.eql(u8, action, "close_tab")) target
                    else if (std.mem.eql(u8, action, "close_other_tabs")) !target else right;
                if (target) right = true;
                if (remove) candidate = try workspace_state.State.planSnapshotAction(arena.allocator(), candidate,
                    .{ .delete_tab = .{ .tab_id = tab.id, .confirmation_id = "native-close" } }, null);
            }
        }
        const root = self.catalog_owner orelse self;
        const intent: []const u8 = if (std.mem.eql(u8, action, "close_tab")) "delete_tab" else action;
        try self.submitLifecycle(before.workspace_id, .{ .intent = intent, .tab_id = tab_id }, .{
            .arena = std.heap.ArenaAllocator.init(root.allocator), .owner = self, .apply_layout = true,
            .prompt = @import("main.zig").settingsPromptRemoved(self.managed_window, candidate),
            .setup = self.setupRemoved(candidate),
        });
    }

    /// Native tab-bar drag changes the same persisted order as Layout arrows.
    /// Do not interpret programmatic reconciliation or foreign pages as input.
    pub fn adoptNativeTabOrder(self: *Executor, view: *adw.TabView, page: *adw.TabPage, position: c_int) !bool {
        if (self.columbus_preview != null or self.workspace.committing or self.applying_physical_snapshot or position < 0) return false;
        const current = if (self.current) |*value| value else return false;
        if (!current.windowExists() or current.window.getTabView() != view) return false;
        const before = self.nativeWorkspaceSnapshot() orelse return false;
        const id = self.nativeTabIdForPage(page) orelse return false;
        const moved = before.tab(id) orelse return false;
        const visible_index: usize = @intCast(position);
        if (visible_index >= @as(usize, @intCast(view.getNPages()))) return false;

        var ordinary_count: usize = 0;
        for (before.tabs) |tab| {
            if (!tab.folded) ordinary_count += 1;
        }
        const boundary = current.baseline_tab_count + ordinary_count;
        var action: control_intent.Action = undefined;
        if (moved.folded and visible_index <= boundary) {
            const after = visible_index == boundary;
            const neighbor_position = if (after) visible_index - 1 else visible_index + 1;
            const neighbor_page = view.getNthPage(@intCast(neighbor_position));
            const neighbor = self.nativeTabIdForPage(neighbor_page) orelse return false;
            action = .{ .tab_group = .{ .operation = .restore, .tab_id = id,
                .placement = .{ .neighbor = neighbor, .after = after } } };
        } else {
            if (!moved.folded and visible_index >= boundary) {
                // A Tab joins the group only when dropped onto its control.
                self.applying_physical_snapshot = true;
                defer self.applying_physical_snapshot = false;
                try current.projectTabMembership(before);
                return false;
            }
            var order_index: usize = if (moved.folded) boundary else current.baseline_tab_count;
            const target = for (before.tabs, 0..) |tab, index| {
                if (tab.folded != moved.folded) continue;
                if (order_index == visible_index) break index;
                order_index += 1;
            } else return false;
            if (std.mem.eql(u8, before.tabs[target].id, id)) return false;
            action = .{ .reorder_tab = .{ .tab_id = id, .to_index = target } };
        }
        return self.applyNativeWorkspaceAction(action);
    }

    pub fn saveNativeSplitRatios(self:*Executor) !void {
        if(self.columbus_preview != null or self.workspace.committing or self.applying_physical_snapshot) return;
        const current=if(self.current) |*value| value else return;
        const snapshot=self.nativeWorkspaceSnapshot() orelse return;
        var arena=std.heap.ArenaAllocator.init(self.allocator);defer arena.deinit();
        var changes = std.json.Value{ .object = .empty };
        for(snapshot.tabs) |tab| {
            const binding=current.findTab(tab.id) orelse continue;
            if (binding.layout == null or binding.layout.?.pane_count != tab.panes.len) continue;
            const tree=binding.tab.getSurfaceTree() orelse continue;
            if(tree.nodes.len<=1 or tree.nodes.len>17)continue;
            var values:std.ArrayListUnmanaged(f32)=.empty;
            try collectSplitRatios(tree,.root,&values,arena.allocator());
            if (std.mem.eql(f32, values.items, tab.split_ratios)) continue;
            var ratios = std.json.Value{ .array = std.array_list.Managed(std.json.Value).init(arena.allocator()) };
            for (values.items) |ratio| try ratios.array.append(.{ .float = ratio });
            try changes.object.put(arena.allocator(), tab.id, ratios);
        }
        if (changes.object.count() == 0) return;
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "split_positions", .tabs = changes });
    }
    fn collectSplitRatios(tree:*Surface.Tree,node:Surface.Tree.Node.Handle,values:*std.ArrayListUnmanaged(f32),allocator:std.mem.Allocator) !void {
        switch(tree.nodes[node.idx()]){
            .leaf=>{},.split=>|split|{
                try values.append(allocator,@floatCast(split.ratio));
                try collectSplitRatios(tree,split.left,values,allocator);
                try collectSplitRatios(tree,split.right,values,allocator);
            },
        }
    }
    fn applySplitRatios(tree:*Surface.Tree,node:Surface.Tree.Node.Handle,ratios:[]const f32,index:*usize) void {
        switch(tree.nodes[node.idx()]){
            .leaf=>{},.split=>|split|{
                const current=index.*;index.*+=1;
                if(current<ratios.len)tree.resizeInPlace(node,@floatCast(ratios[current]));
                applySplitRatios(tree,split.left,ratios,index);applySplitRatios(tree,split.right,ratios,index);
            },
        }
    }

    pub fn adoptNativeTabSelection(self: *Executor) !bool {
        if (self.columbus_preview != null or self.workspace.committing or self.applying_physical_snapshot) return false;
        const current = if (self.current) |*value| value else return false;
        // Adw temporarily unparents a dragged page and selects its neighbour.
        // Committing that transient selection would recreate the detached Tab.
        if (!current.window_lifetime.alive or current.window.getTabView().getIsTransferringPage() != 0) return false;
        if (current.deferred_transfer_refresh) |policy| {
            const committed = self.nativeWorkspaceSnapshot() orelse return false;
            try self.applySnapshot(committed, policy);
            return true;
        }
        const selected = current.activeNativeTabId() orelse return false;
        const before = self.nativeWorkspaceSnapshot() orelse return false;
        const pane_changed = try self.workspace.observePane(self.observedNativePaneId(selected));
        if (std.mem.eql(u8, selected, before.selected_tab_id)) return pane_changed and before.tab(selected).?.display_mode == .monitor;
        @import("ipc_client.zig").trace(50, selected, 0);
        try self.workspace.begin();
        errdefer self.workspace.end();
        try self.submitEdit(.{ .intent = "select_tab", .tab_id = selected });
        return true;
    }

    fn applyWorkspaceAction(self: *Executor, action: control_intent.Action) !bool {
        if (action != .remove_pane) return error.UnsupportedNativeAction;
        const before = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const id = action.remove_pane.pane_id;
        const tab = (before.pane(id) orelse return error.PaneNotFound).tab;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        // Only inspect retained views to decide whether the native editor must ask.
        const candidate = try self.workspace.planAction(arena.allocator(), action, null);
        const return_pane = restore_file: {
            const window = self.managed_window orelse break :restore_file null;
            const browser = @import("main.zig").filePane(window, id) orelse break :restore_file null;
            const origin = browser.file_origin orelse break :restore_file null;
            const kept = candidate.tab(candidate.selected_tab_id) orelse break :restore_file null;
            break :restore_file origin.restore(kept.id, kept.visual_pane_ids);
        };
        var background = false;
        var restore_monitor = false;
        if (self.current) |*current| {
            if (current.findPane(id)) |binding| if (binding.content_state == .setup) {
                background = current.window.getActiveSurface() != binding.surface;
                restore_monitor = binding.content_state.setup.controller.restore_monitor;
            };
        }
        try self.submitLifecycle(before.workspace_id, .{ .intent = "remove_pane", .tab_id = tab.id, .pane_id = id,
            .return_to = return_pane, .restore_monitor = restore_monitor }, .{
            .arena = std.heap.ArenaAllocator.init(self.allocator), .owner = self, .apply_layout = true,
            .prompt = @import("main.zig").settingsPromptRemoved(self.managed_window, candidate),
            .setup = self.setupRemoved(candidate), .focus = return_pane, .background = background,
        });
        return true;
    }

    pub fn actionMovesTerminalFocus(action: control_intent.Action) bool {
        return switch (action) {
            .select_pane, .activate_pane, .move_pane, .toggle_display_mode, .select_tab, .add_tab, .delete_tab, .remove_pane, .toggle_session_assignment, .select_workspace, .create_workspace, .delete_workspace => true,
            else => false,
        };
    }

    pub fn refocusSessionPane(self: *Executor, pane_id: []const u8) void {
        const snapshot = self.nativeWorkspaceSnapshot() orelse return;
        self.focusTerminal(snapshot, pane_id) catch {};
    }

    fn focusTerminal(self: *Executor, snapshot: renderpkg.Snapshot, requested: ?[]const u8) !void {
        const current = if (self.current) |*value| value else return;
        const tab = snapshot.tab(snapshot.selected_tab_id) orelse return;
        const pane_id = native_surface_transition.terminalFocusPaneId(
            if (tab.display_mode == .focus) .focus else .monitor,
            tab.focused_pane_id,
            requested,
        );
        try current.focusTab(tab.id, pane_id);
        self.activateSelectedConversation();
        if (current.window.getActiveSurface()) |surface| for (current.panes.items) |pane| {
            if (pane.active and pane.surface==surface and pane.display()!=null) {self.content_hooks.activated(pane.pane_id);break;}
        };
    }

    pub fn launchSetup(self:*Executor,material:setup_surface.Material) !void {
        const current=if(self.current) |*value| value else return error.NativeWorkspaceUnavailable;
        if(current.pending_setup != null) return error.NativeTransactionInProgress;
        const snapshot=self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const tab=snapshot.tab(snapshot.selected_tab_id) orelse return error.UnknownTab;
        var next=material;
        next.restore_monitor=tab.display_mode == .monitor;
        var replace:?[]const u8=null;
        if (material.replace_setup_id) |id| {
            for (current.panes.items) |pane| {
                if (!pane.active or pane.content_state != .setup) continue;
                const old=pane.content_state.setup;
                if (!old.controller.finished or !std.mem.eql(u8,old.identity.setup_id,id)) continue;
                if (!std.mem.eql(u8,pane.tab_id,tab.id)) return error.WorkspaceChanged;
                next.restore_monitor=old.controller.restore_monitor;
                replace=pane.pane_id;
                break;
            }
        }
        const root = self.catalog_owner orelse self;
        const bytes = try std.json.Stringify.valueAlloc(self.allocator, next, .{});
        defer self.allocator.free(bytes);
        const owned = try std.json.parseFromSlice(setup_surface.Material, root.allocator, bytes, .{ .allocate = .alloc_always });
        errdefer owned.deinit();
        try self.openContent(.{.kind=.tool_setup,.setup_id=material.setup.id,.execution_target_id=material.setup.execution_target_id},replace);
        root.pending_edit.?.setup = owned;
    }
    pub fn recoveryKey(self: *Executor, focus: *gtk.Widget, close: bool) bool {
        const current = if (self.current) |*value| value else return false;
        for (current.panes.items) |pane| {
            if (!pane.active or !pane.isTerminal() or !pane.surface.getFocused()) continue;
            const widget = pane.surface.as(gtk.Widget);
            if (focus != widget and focus.isAncestor(widget) == 0) continue;
            const controls = pane.content_state.terminal.recovery_controls orelse return false;
            if (!controls.can_close or (!close and controls.action != .@"resume")) return false;
            controls.perform(close);
            return true;
        }
        return false;
    }

    fn closeRecovery(ptr: *anyopaque, controls: *terminal_recovery.Controls) void {
        const self: *Executor = @ptrCast(@alignCast(ptr));
        const current = if (self.current) |*value| value else return;
        for (current.panes.items) |pane| {
            if (!pane.active or !pane.isTerminal() or pane.content_state.terminal.recovery_controls != controls) continue;
            const id = self.allocator.dupe(u8, pane.pane_id) catch return;
            defer self.allocator.free(id);
            _ = self.applyNativeWorkspaceAction(.{ .remove_pane = .{ .pane_id = id } }) catch |err| {
                std.log.warn("Could not close this Pane: {}", .{err});
            };
            return;
        }
    }

    pub fn setupResult(self:*Executor,status:setup_surface.Status) !void {
        const current=if(self.current) |*value| value else return;
        for(current.panes.items) |pane| {
            if(!pane.active or pane.content_state != .setup) continue;
            const setup=pane.content_state.setup;
            if(!setup.controller.finished or !std.mem.eql(u8,setup.identity.setup_id,status.setup_id)) continue;
            if(!status.close) return setup.controller.showResult(status);
            const id=try self.allocator.dupe(u8,pane.pane_id);
            defer self.allocator.free(id);
            _=try self.applyNativeWorkspaceAction(.{.remove_pane=.{.pane_id=id}});
            return;
        }
    }
    pub fn focusSetup(self:*Executor,id:[]const u8) !void {
        const snapshot=self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        for(snapshot.tabs) |tab| for(tab.panes) |pane| if(pane.content) |content| {
            if(content.kind == .tool_setup and std.mem.eql(u8,content.setup_id,id)) {
                _=try self.applyNativeWorkspaceAction(.{.activate_pane=.{.pane_id=pane.id}});return;
            }
        };
    }
    pub fn setupRemoved(self:*Executor,candidate:?renderpkg.Snapshot) bool {
        const current=if(self.current) |*value| value else return false;
        for(current.panes.items) |pane| {
            if(!pane.active or pane.content_state != .setup or pane.content_state.setup.controller.finished) continue;
            const old=pane.content_state.setup.identity;
            var retained=false;
            if(candidate) |snapshot| for(snapshot.tabs) |tab| {
                for(tab.panes) |saved| if(std.mem.eql(u8,saved.id,pane.pane_id)) {
                    if(saved.content) |content| {retained=content.eql(old);}
                };
            };
            if(!retained) return true;
        }
        return false;
    }
    /// User-opened structured content shares the existing native workspace owner.
    pub fn openContent(self: *Executor, content: renderpkg.Content, replace_pane: ?[]const u8) !void {
        // Creating a Tab emits selection/focus signals synchronously. Keep the
        // accepted catalog alive until its physical tree and focus converge.
        try self.workspace.begin();
        errdefer self.workspace.end();
        const root = self.catalog_owner orelse self;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const plan = if (replace_pane) |pane_id|
            self.workspace.planReplaceContent(arena.allocator(), pane_id, content) catch |err| switch (err) {
                error.NoConversationInCurrentTab => try self.workspace.planOpenContent(arena.allocator(), content),
                else => return err,
            }
        else
            try self.workspace.planOpenContent(arena.allocator(), content);
        const workspace = self.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        try self.validateSessionReservations(plan.snapshot);
        const focus = try root.allocator.dupe(u8, plan.pane_id);
        errdefer root.allocator.free(focus);
        var file_origin: ?native_surface_transition.FileOrigin = null;
        defer if (file_origin) |origin| origin.deinit();
        if (content.kind == .file_browser and replace_pane == null) {
            const tab = workspace.tab(plan.tab_id) orelse return error.UnknownTab;
            const source = if (tab.display_mode == .focus) tab.focused_pane_id else self.observedNativePaneId(tab.id) orelse self.nativeSelectedPaneId(tab.id);
            if (source) |id| file_origin = try native_surface_transition.FileOrigin.init(self.allocator, tab.id, id);
        }
        const replacing = replace_pane != null and std.mem.eql(u8, replace_pane.?, plan.pane_id);
        try self.submitEdit(.{ .intent = @as([]const u8, if (replacing) "replace_content" else "open_content"),
            .tab_id = plan.tab_id, .pane_id = plan.pane_id, .content = content });
        root.pending_edit.?.focus = focus;
        root.pending_edit.?.activate = true;
        root.pending_edit.?.file_origin = file_origin;
        file_origin = null;
        root.pending_edit.?.non_input = switch (content.kind) {
            .file_browser, .local_diagnostics, .remote_hosts, .settings_text, .settings_pane, .tool_setup, .unavailable => true,
            else => false,
        };
    }

    fn applyNativeCatalogAction(self: *Executor, action: control_intent.Action) !bool {
        if (action == .delete_workspace) return error.WorkspaceDeletionForbidden;
        const root = self.catalog_owner orelse self;
        const catalog = (root.workspace.catalog orelse return error.NativeWorkspaceUnavailable).value;
        const old = self.nativeWorkspaceSnapshot();
        const base = old orelse catalog.selected() orelse return error.InvalidSelectedWorkspace;
        const replacing: ?[]const u8 = if (old != null and !self.workspace.unbound) base.workspace_id else null;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        const id = if (action == .select_workspace) action.select_workspace.workspace_id else try workspace_state.newNativeIdentifier(a);
        const switching = replacing != null and !std.mem.eql(u8, replacing.?, id);
        const options = PendingLifecycle{ .arena = std.heap.ArenaAllocator.init(root.allocator), .owner = self,
            .destination = id, .apply_layout = true, .setup = switching and self.setupRemoved(null),
            .prompt = switching and @import("main.zig").settingsPromptInWindow(self.managed_window) };
        if (action == .select_workspace) {
            try self.submitLifecycle(id, .{ .intent = "bind_workspace", .replacing = replacing }, options);
        } else {
            var name = std.mem.trim(u8, action.create_workspace.name, " \t\r\n");
            if (std.mem.eql(u8, name, "Workspace")) {
                var suffix: usize = 2;
                while (true) : (suffix += 1) {
                    for (catalog.workspaces) |w| {
                        if (std.mem.eql(u8, w.workspace_name, name)) break;
                    } else break;
                    name = try std.fmt.allocPrint(a, "Workspace {d}", .{suffix});
                }
            }
            try self.submitLifecycle(base.workspace_id, .{ .intent = "create_workspace", .id = id, .name = name,
                .points = base.font_size_points, .tab_id = try workspace_state.newNativeIdentifier(a), .replacing = replacing }, options);
        }
        return true;
    }

    /// The serial worker checks the base and publishes after read-back. Do
    /// not retain a pointer to the window across an asynchronous save.
    fn submitEdit(self: *Executor, edit: anytype) !void {
        return self.submitTargetEdit(null, edit);
    }

    fn submitTargetEdit(self: *Executor, target: ?[]const u8, edit: anytype) !void {
        const root = self.catalog_owner orelse self;
        if (!root.catalog_loaded or root.pending_edit != null or root.pending_lifecycle != null) return error.NativeTransactionInProgress;
        const store = root.workspace_store orelse return error.NativeWorkspaceUnavailable;
        const catalog = root.workspace.catalog orelse return error.NativeWorkspaceUnavailable;
        const base = self.nativeWorkspaceSnapshot() orelse catalog.value.workspaces[0];
        const callback = root.lifecycle().submit_native_state orelse return error.ContentWorkerUnavailable;
        const next = try std.math.add(u64, root.persistence_revision, 1);
        const id = try root.allocator.dupe(u8, target orelse base.workspace_id);
        errdefer root.allocator.free(id);
        const command = try std.json.Stringify.valueAlloc(self.allocator, .{
            .base_revision = catalog.value.catalog_revision, .workspace_id = id, .initial_tab_id = base.tabs[0].id, .edit = edit,
        }, .{});
        defer self.allocator.free(command);
        const request = try std.json.Stringify.valueAlloc(self.allocator, .{ .path = store.path, .revision = next, .command = command }, .{});
        defer self.allocator.free(request);
        const focus: ?[]u8 = if (@hasField(@TypeOf(edit), "activate")) try root.allocator.dupe(u8, edit.pane_id) else null;
        errdefer if (focus) |pane| root.allocator.free(pane);
        const intent: []const u8 = if (@TypeOf(edit) == std.json.Value) @import("workspace_transfer_window.zig").string(edit, "intent") else edit.intent;
        const columbus = std.mem.eql(u8, intent, "keep_session") or std.mem.eql(u8, intent, "columbus_batch");
        const resume_focus = if (@hasField(@TypeOf(edit), "focus_single")) edit.focus_single else false;
        const activate = columbus or resume_focus or std.mem.eql(u8, intent, "move_pane") or std.mem.eql(u8, intent, "toggle_session") or std.mem.eql(u8, intent, "tab_group") or focus != null or std.mem.eql(u8, intent, "select_tab") or
            std.mem.eql(u8, intent, "add_tab") or std.mem.eql(u8, intent, "toggle_mode");
        try callback(root.lifecycle().submit_context, request);
        root.persistence_revision = next;
        root.pending_edit = .{ .revision = next, .workspace = id, .generation = self.workspace.mutation_revision,
            .focus = focus, .columbus = columbus, .activate = activate, .selection = std.mem.eql(u8, intent, "select_tab"),
            .render = !std.mem.eql(u8, intent, "open_windows") and !std.mem.eql(u8, intent, "visibility") and
                !std.mem.eql(u8, intent, "split_positions") and !std.mem.eql(u8, intent, "import_copy") };
    }

    pub fn enqueueInitialStateRead(self: *Executor) !void {
        const store = self.workspace_store orelse return error.NativeWorkspaceUnavailable;
        const callback = self.lifecycle().submit_native_state orelse return error.ContentWorkerUnavailable;
        const request = try std.json.Stringify.valueAlloc(self.allocator, .{ .path = store.path, .revision = @as(u64, 0) }, .{});
        defer self.allocator.free(request);
        try callback(self.lifecycle().submit_context, request);
    }

    fn enqueueLayoutCommand(self: *Executor, command: []const u8) !void {
        const store = self.workspace_store orelse return error.NativeWorkspaceUnavailable;
        const callback = self.lifecycle().submit_native_state orelse return error.ContentWorkerUnavailable;
        const next = try std.math.add(u64, self.persistence_revision, 1);
        const request = try std.json.Stringify.valueAlloc(self.allocator, .{ .path = store.path, .revision = next, .command = command }, .{});
        defer self.allocator.free(request);
        try callback(self.lifecycle().submit_context, request);
        self.persistence_revision = next;
    }
    pub fn pendingSetupCloseRequired(self:*Executor) bool {
        const pending = self.pending_lifecycle orelse return false;
        return pending.owner != null and pending.setup;
    }
    pub fn pendingPromptCloseRequired(self:*Executor) bool {
        const pending = self.pending_lifecycle orelse return false;
        return pending.owner != null and pending.prompt;
    }
    pub fn pendingCloseParent(self:*Executor) ?*gtk.Window {
        const pending=self.pending_lifecycle orelse return null;
        const owner=pending.owner orelse return null;
        return if(owner.managed_window) |window| window.as(gtk.Window) else null;
    }
    /// Resume the existing native lifecycle transaction only after the shared editor permits closure.
    pub fn resolveEditorRetirement(self:*Executor,accepted:bool) void {
        const pending=if(self.pending_lifecycle) |*value| value else return;
        if(!pending.awaiting_editor) return;
        if(!accepted or pending.owner==null) {
            pending.arena.deinit();self.pending_lifecycle=null;self.workspace.end();return;
        }
        self.enqueueLayoutCommand(pending.command) catch |err| {
            pending.arena.deinit();self.pending_lifecycle=null;self.workspace.end();
            @import("main.zig").settingsPromptPersistenceFailed(@errorName(err));return;
        };
        pending.awaiting_editor=false;pending.revision=self.persistence_revision;
    }

    fn acceptReceipt(self: *Executor, receipt: []const u8) !?native_workspace_store.OwnedCatalog {
        var prior = self.workspace.catalog orelse return error.NativeWorkspaceUnavailable;
        const header = try std.json.parseFromSlice(struct { catalog_revision: u64 }, self.allocator, receipt, .{ .ignore_unknown_fields = true });
        defer header.deinit();
        if (header.value.catalog_revision == prior.value.catalog_revision) return null;
        self.workspace.catalog = try native_workspace_store.applyReceipt(self.allocator, &prior, receipt);
        return prior;
    }

    pub fn applyNativeStateResponse(self: *Executor, payload: []const u8) !bool {
        const Response = struct { revision: u64, document: ?[]const u8, @"error": ?[]const u8 };
        var parsed = try std.json.parseFromSlice(Response, self.allocator, payload, .{ .ignore_unknown_fields = true });
        defer parsed.deinit();
        const value = parsed.value;
        if (value.revision > 0) {
            if (value.revision <= self.acknowledged_revision or value.revision > self.persistence_revision) return false;
            self.acknowledged_revision = value.revision;
        }
        if (self.pending_edit) |pending| {
            if (pending.revision == value.revision) {
                self.pending_edit = null;
                defer self.allocator.free(pending.workspace);
                defer if (pending.showing) |id| self.allocator.free(id);
                defer if (pending.setup) |setup| setup.deinit();
                var file_origin = pending.file_origin;
                defer if (file_origin) |origin| origin.deinit();
                defer if (pending.focus) |pane| self.allocator.free(pane);
                defer self.workspace.end();
                if (value.@"error" != null) {
                    if (pending.setup) |setup| @import("main.zig").toolSetupStarted(setup.value.source, "Could not save the setup Pane.");
                    if (pending.render) if (@import("main.zig").committedEditWindow(pending.workspace, pending.generation)) |owner| {
                        if (owner.nativeWorkspaceSnapshot()) |saved| try owner.applySnapshot(saved, .force);
                    };
                    return error.NativeStatePersistenceFailed;
                }
                const receipt = value.document orelse return error.InvalidLayoutReceipt;
                var previous = try self.acceptReceipt(receipt);
                const changed = previous != null;
                defer if (previous) |*old| old.deinit();
                if (!pending.render) return changed;
                const owner = @import("main.zig").committedEditWindow(pending.workspace, pending.generation) orelse return changed;
                if (pending.columbus) owner.releaseColumbusZoom();
                const snapshot = owner.nativeWorkspaceSnapshot() orelse return changed;
                if (pending.setup) |setup| if (owner.current) |*current| { current.pending_setup = setup.value; };
                defer if (pending.setup != null) { if (owner.current) |*current| current.pending_setup = null; };
                if (file_origin != null) if (owner.managed_window) |window| owner.content_hooks.seedFile(window, pending.focus.?);
                if (changed or pending.columbus) owner.applySnapshot(snapshot, if (pending.activate) .force else .preserve_native) catch return error.PhysicalRepairPending;
                if (pending.non_input) {
                    const id = pending.focus.?;
                    if (owner.current) |*current| try current.focusTab(snapshot.selected_tab_id, id);
                    if (owner.managed_window) |window| {
                        if (file_origin != null) if (@import("main.zig").filePane(window, id)) |browser| {
                            browser.file_origin = file_origin;
                            file_origin = null;
                        };
                        owner.content_hooks.nonInput(window, id);
                    }
                } else if (pending.activate) try owner.focusTerminal(snapshot, pending.focus);
                if (pending.selection) @import("ipc_client.zig").trace(51, snapshot.selected_tab_id, pending.generation);
                return true;
            }
        }
        if (self.pending_lifecycle) |pending| {
            if (!pending.awaiting_editor and value.revision == pending.revision) {
                self.pending_lifecycle = null;
                self.workspace.end();
                var arena = pending.arena;
                defer arena.deinit();
                if (value.@"error" != null) return error.NativeStatePersistenceFailed;
                var previous = try self.acceptReceipt(value.document orelse return error.InvalidLayoutReceipt);
                defer if (previous) |*old| old.deinit();
                if (pending.apply_layout) if (pending.owner) |owner| {
                    if (pending.destination) |destination| {
                        const binding = try owner.allocator.dupe(u8, destination);
                        if (owner.workspace.workspace_id) |id| owner.allocator.free(id);
                        owner.workspace.workspace_id = binding;
                        owner.workspace.unbound = false;
                    }
                    try owner.refreshTransferredWorkspace();
                    if (!pending.background) if (owner.nativeWorkspaceSnapshot()) |snapshot| try owner.focusTerminal(snapshot, pending.focus);
                };
                if (pending.archive) if (pending.owner) |owner| { try owner.unbindWorkspace(); };
                if (pending.transfer) if (pending.owner) |owner| { try @import("main.zig").finishNativeTabTransfer(owner, pending.destination.?); };
                return true;
            }
        }
        if (value.@"error" != null) return error.NativeStatePersistenceFailed;
        if (value.revision != self.persistence_revision) return false;
        if (value.revision != 0) return false;
        if (self.catalog_loaded) return false;
        const document = value.document orelse {
            self.catalog_loaded = true;
            return false;
        };
        @import("ipc_client.zig").trace(19, "", 0);
        const acceptance = blk: {
            var saved = try native_workspace_store.decodeCatalog(self.allocator, document);
            errdefer saved.deinit();
            break :blk try self.workspace.prepareAcceptance(saved);
        };
        var previous = self.workspace.accept(acceptance);
        self.catalog_loaded = true;
        defer if (previous) |*old| old.deinit();
        if (self.managed_window != null) {
            const snapshot = self.nativeWorkspaceSnapshot().?;
            try self.applySnapshot(snapshot, .preserve_native);
            try self.focusTerminal(snapshot, null);
        }
        return true;
    }

    pub fn nativePaneIdForSession(
        self: *const Executor,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
    ) ?[]const u8 {
        const workspace = self.nativeWorkspaceSnapshot() orelse return null;
        const pane = workspace.sessionPane(execution_target_id, tmux_session_id) orelse return null;
        return pane.id;
    }

    pub fn nativePaneIdForSessionInTab(
        self: *const Executor,
        tab_id: []const u8,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
    ) ?[]const u8 {
        const workspace = self.nativeWorkspaceSnapshot() orelse return null;
        const tab = workspace.tab(tab_id) orelse return null;
        for (tab.panes) |pane| {
            if (std.mem.eql(u8, pane.execution_target_id, execution_target_id) and
                std.mem.eql(u8, pane.tmux_session_id, tmux_session_id))
            {
                return pane.id;
            }
        }
        return null;
    }

    /// Joins Host Session identity to the click-time native Workspace table.
    /// Returned slices are borrowed and must not survive a native mutation.
    pub fn nativeSessionAssignment(
        self: *const Executor,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
    ) NativeSessionAssignment {
        const workspace = self.nativeWorkspaceSnapshot() orelse
            return .no_managed_tab;
        const selected_tab_id = self.nativeSelectedTabId() orelse
            workspace.selected_tab_id;
        const selected_tab = workspace.tab(selected_tab_id) orelse
            return .no_managed_tab;
        for (selected_tab.panes) |pane| {
            if (std.mem.eql(u8, pane.execution_target_id, execution_target_id) and
                std.mem.eql(u8, pane.tmux_session_id, tmux_session_id))
            {
                return .{ .assigned_here = .{
                    .tab_id = selected_tab.id,
                    .pane_id = pane.id,
                } };
            }
        }
        if (selected_tab.panes.len >= 9) {
            return .{ .tab_full = .{ .tab_id = selected_tab.id } };
        }
        return .{ .available = .{ .tab_id = selected_tab.id } };
    }

    pub fn nativeTabCount(self: *const Executor) usize {
        return if (self.nativeWorkspaceSnapshot()) |workspace|
            workspace.tabs.len
        else
            0;
    }

    pub fn render(self: *Executor, json: []const u8) ![]u8 {
        var request = try renderpkg.RenderRequest.parse(
            self.allocator,
            json,
            self.identity,
        );
        defer request.deinit();

        self.applySnapshot(request.snapshot, .preserve_native) catch |render_error| {
            std.log.err(
                "Polar Station Workspace render failed: {s}",
                .{@errorName(render_error)},
            );
            return renderpkg.encodeRejectedReceipt(
                self.allocator,
                self.identity,
                request.transaction_id,
                request.snapshot.workspace_id,
                request.snapshot.workspace_revision,
                request.snapshot.snapshot_fingerprint,
                "frontend_render_failed",
                "managed Ghostty could not render the Workspace snapshot",
                true,
            );
        };
        return renderpkg.encodeAppliedReceipt(
            self.allocator,
            self.identity,
            request.transaction_id,
            request.snapshot.workspace_id,
            request.snapshot.workspace_revision,
            request.snapshot.snapshot_fingerprint,
        );
    }

    fn applySnapshot(
        self: *Executor,
        logical_snapshot: renderpkg.Snapshot,
        selection_policy: SelectionPolicy,
    ) !void {
        if (self.backend_suspended) return;
        if (self.current) |*current| {
            if (current.window_lifetime.alive and current.window.getTabView().getIsTransferringPage() != 0) {
                // The catalog may still advance. Keep no borrowed snapshot.
                if (current.deferred_transfer_refresh != .force) current.deferred_transfer_refresh = selection_policy;
                return;
            }
            current.deferred_transfer_refresh = null;
        }
        var projection_arena = std.heap.ArenaAllocator.init(self.allocator);
        defer projection_arena.deinit();
        const snapshot = try self.physicalSnapshot(projection_arena.allocator(), logical_snapshot, selection_policy);
        self.applying_physical_snapshot = true;
        defer self.applying_physical_snapshot = false;
        @import("ipc_client.zig").trace(15, "", snapshot.workspace_revision);
        defer @import("ipc_client.zig").trace(16, "", snapshot.workspace_revision);
        if (self.current) |*current| {
            if (!current.windowExists()) {
                current.retireAllPaneContent(self.lifecycle());
                current.deinit();
                self.current = null;
            }
        }
        if (self.current) |*current| {
            try current.reconcile(
                snapshot,
                selection_policy,
                self.lifecycle(),
            );
            self.retryContentRetirements();
            return;
        }

        const window = self.managed_window orelse
            return error.ManagedWindowUnavailable;
        var created = try AppliedRenderState.initBorrowed(
            self.allocator,
            self.app,
            window,
            snapshot,
        );
        errdefer {
            created.cleanupFailedInitialRender(self.lifecycle());
            created.deinit();
            self.retryContentRetirements();
        }
        created.hooks = self.content_hooks;
        try created.buildInitial(snapshot, self.lifecycle());
        try created.verify();
        created.present();
        self.current = created;
        self.retryContentRetirements();
    }

    fn physicalSnapshot(self: *const Executor, allocator: std.mem.Allocator, snapshot: renderpkg.Snapshot, policy: SelectionPolicy) !renderpkg.Snapshot {
        if (!hasSharedTerminal(snapshot) and !hasHiddenPane(snapshot)) return snapshot;
        var selected = snapshot.selected_tab_id;
        var resident: std.ArrayList([]const u8) = .empty;
        if (self.current) |current| {
            if (std.mem.eql(u8, current.workspace_id, snapshot.workspace_id)) {
                if (policy == .preserve_native) if (current.activeNativeTabId()) |native| {
                    if (snapshot.tab(native) != null) selected = native;
                };
                for (current.panes.items) |pane| {
                    if (pane.active and pane.isTerminal()) try resident.append(allocator, pane.pane_id);
                }
            }
        }
        return (try renderpkg.singleWindowProjection(allocator, snapshot, selected, resident.items)) orelse snapshot;
    }

    /// Called for explicit native Pane/Tab navigation, never for arbitrary
    /// focus changes into an editor, menu, search field or popover.
    pub fn terminalSelection(self: *Executor, allocator: std.mem.Allocator, pane_id: []const u8) ?[]u8 {
        const current = if (self.current) |*value| value else return null;
        const surface = current.window.getActiveSurface() orelse return null;
        for (current.panes.items) |pane| {
            if (!pane.active or pane.surface != surface or !pane.isTerminal() or !std.mem.eql(u8,pane.pane_id,pane_id)) continue;
            const core = pane.surface.core() orelse return null;
            core.renderer_state.mutex.lockUncancelable(global.io());
            defer core.renderer_state.mutex.unlock(global.io());
            const selection = core.io.terminal.screens.active.selection orelse return null;
            var selected = core.dumpTextLocked(allocator,selection) catch return null;
            defer selected.deinit(allocator);
            if (selected.text.len == 0 or selected.text.len > 1024 * 1024) return null;
            return allocator.dupe(u8,selected.text) catch null;
        }
        return null;
    }

    pub fn activateSelectedConversation(self: *Executor) void {
        const current = if (self.current) |*value| value else return;
        if (!current.windowExists()) return;
        if (self.nativeSelectedTabId()) |tab| {
            if (self.nativeSelectedPaneId(tab)) |id| {
                for (current.panes.items) |pane| {
                    if (!pane.active or !std.mem.eql(u8, pane.pane_id, id)) continue;
                    if (pane.content_state == .display and pane.content_state.display.identity.kind == .file_browser) {
                        self.content_hooks.nonInput(current.window, pane.pane_id);
                        return;
                    }
                }
            }
        }
        const surface = current.window.getActiveSurface() orelse return;
        for (current.panes.items) |pane| {
            if (pane.active and pane.surface == surface) {
                switch (pane.content_state) {
                    .display => |display| {
                        if (display.identity.kind == .file_browser or display.identity.kind == .local_diagnostics or display.identity.kind == .remote_hosts or display.identity.kind == .settings_text or display.identity.kind == .settings_pane)
                            self.content_hooks.nonInput(current.window, pane.pane_id)
                        else self.content_hooks.selected(pane.pane_id);
                    },
                    .setup => self.content_hooks.nonInput(current.window,pane.pane_id),
                    .terminal => |terminal| {
                        if (self.backend_suspended or (terminal.source != null and !terminal.view_ready))
                            self.content_hooks.nonInput(current.window, pane.pane_id)
                        else self.content_hooks.deselected(current.window, pane.pane_id, terminal.execution_target_id, terminal.tmux_session_id);
                    },
                }
                return;
            }
        }
    }

    pub fn syncTerminalFocus(self: *Executor) void {
        if (self.current) |*current| {
            for (current.panes.items) |*pane| {
                if (pane.active and pane.isTerminal()) pane.content_state.terminal.focus_listener.sync(false);
            }
        }
    }

    pub fn applyContentResponse(self: *Executor, payload: []const u8) !void {
        var parsed = try std.json.parseFromSlice(std.json.Value, self.allocator, payload, .{});
        defer parsed.deinit();
        const response = parsed.value.object;
        const request_id = (response.get("request_id") orelse return error.InvalidContentResponse).string;
        const channel_id = (response.get("channel_id") orelse return error.InvalidContentResponse).string;
        const generation = std.math.cast(u64, (response.get("channel_generation") orelse return error.InvalidContentResponse).integer) orelse return error.InvalidContentResponse;
        const revision = std.math.cast(u64, (response.get("content_revision") orelse return error.InvalidContentResponse).integer) orelse return error.InvalidContentResponse;
        const result = (response.get("result") orelse return error.InvalidContentResponse).object;
        // A control acknowledgement never changes layout, binding or recovery UI.
        if (std.mem.eql(u8, (result.get("status") orelse return error.InvalidContentResponse).string, "terminal_control")) return;
        if (std.mem.eql(u8, (result.get("status") orelse return error.InvalidContentResponse).string, "recovery")) {
            if (self.current) |*current| {
                for (current.panes.items) |*pane| {
                    if (!pane.active or !pane.isTerminal() or !std.mem.eql(u8, pane.content_state.terminal.content_channel_id, channel_id) or generation != pane.content_state.terminal.content_channel_generation or revision < pane.content_state.terminal.content_revision) continue;
                    const view = (result.get("view") orelse return error.InvalidContentResponse).object;
                    const phase = (view.get("phase") orelse return error.InvalidContentResponse).string;
                    const was_ready = pane.content_state.terminal.view_ready;
                    pane.content_state.terminal.view_ready = std.mem.eql(u8,phase,"hidden");
                    if (pane.content_state.terminal.source != null and was_ready != pane.content_state.terminal.view_ready) self.activateSelectedConversation();
                    if (pane.content_state.terminal.source == null and !was_ready and pane.content_state.terminal.view_ready)
                        @import("main.zig").refreshRestoredInput(current.window, pane.pane_id);
                    if (std.mem.eql(u8, phase, "hidden") or std.mem.eql(u8, phase, "recovered")) pane.content_state.terminal.focus_listener.ready(revision);
                    const child = pane.surface.as(adw.Bin).getChild() orelse continue;
                    const overlay = gobject.ext.cast(gtk.Overlay, child) orelse continue;
                    if (pane.content_state.terminal.recovery_controls == null) pane.content_state.terminal.recovery_controls = try terminal_recovery.Controls.create(current.arena.allocator(), self, closeRecovery, self.lifecycle(), overlay, pane.surface.as(gtk.Widget), pane.content_state.terminal.content_control_socket, pane.content_state.terminal.content_channel_id, pane.content_state.terminal.content_channel_generation);
                    pane.content_state.terminal.recovery_controls.?.revision = revision;
                    try pane.content_state.terminal.recovery_controls.?.render((result.get("view") orelse return error.InvalidContentResponse).object);
                }
            }
            return;
        }
        if (self.current) |*current| {
            for (current.panes.items) |*pane| {
                if (!pane.active or !pane.isTerminal() or !std.mem.eql(u8, pane.content_state.terminal.content_channel_id, channel_id) or
                    generation != pane.content_state.terminal.content_channel_generation or revision != pane.content_state.terminal.content_revision or
                    !std.mem.eql(u8, pane.content_state.terminal.content_pending_request_id orelse continue, request_id)) continue;
                var outcome = try pane_content.decodeResponse(self.allocator, payload, .{
                    .request_id = request_id,
                    .channel_id = channel_id,
                    .channel_generation = pane.content_state.terminal.content_channel_generation,
                    .content_revision = pane.content_state.terminal.content_revision,
                });
                defer outcome.deinit(self.allocator);
                pane.content_state.terminal.content_pending_request_id = null;
                if (outcome.kind == .accepted or outcome.kind == .ready) {
                    const binding = outcome.binding orelse return error.InvalidContentBinding;
                    if (!std.mem.eql(u8, binding.execution_target, pane.content_state.terminal.execution_target_id) or
                        !std.mem.eql(u8, binding.tmux_session_id, pane.content_state.terminal.tmux_session_id)) return error.ContentBindingMismatch;
                    pane.content_state.terminal.content_applied_revision = pane.content_state.terminal.content_revision;
                    pane.content_state.terminal.content_error = null;
                } else {
                    pane.content_state.terminal.content_error = try current.arena.allocator().dupe(u8, outcome.error_message orelse "The terminal connection is unavailable.");
                    std.log.warn("Polar Station terminal connection rejected channel={s}", .{channel_id});
                }
                return;
            }
        }
        var index: usize = 0;
        while (self.lifecycle().retirementAt(index)) |lease| : (index += 1) {
            if (!std.mem.eql(u8, lease.channel_id, channel_id) or generation != lease.channel_generation or
                revision != lease.content_revision or !std.mem.eql(u8, lease.request_id, request_id)) continue;
            const lease_id = lease.lease_id;
            var outcome = try pane_content.decodeResponse(self.allocator, payload, .{
                .request_id = lease.request_id,
                .channel_id = lease.channel_id,
                .channel_generation = lease.channel_generation,
                .content_revision = lease.content_revision,
            });
            defer outcome.deinit(self.allocator);
            if (outcome.kind == .detached or
                (outcome.error_code != null and std.mem.eql(u8, outcome.error_code.?, "content_endpoint_gone")))
            {
                _ = self.lifecycle().completeRetirement(lease_id);
            } else {
                self.lifecycle().markRetirementInFlight(lease_id, false);
            }
            return;
        }
        // Removed/replaced channels deliberately ignore late completions.
    }

    fn retryContentRetirements(self: *Executor) void {
        var index: usize = 0;
        while (self.lifecycle().retirementAt(index)) |lease| {
            const lease_id = lease.lease_id;
            if (lease.in_flight) {
                index += 1;
                continue;
            }
            const request = pane_content.encodeRetire(
                self.allocator,
                .{
                    .request_id = lease.request_id,
                    .channel_id = lease.channel_id,
                    .channel_generation = lease.channel_generation,
                    .content_revision = lease.content_revision,
                },
            ) catch {
                index += 1;
                continue;
            };
            defer self.allocator.free(request);
            self.lifecycle().submit(lease.control_socket, request) catch |retire_error| {
                self.lifecycle().markRetirementAttempt(lease_id);
                std.log.warn(
                    "Polar Station retained Pane retirement lease={d} attempt_error={s}",
                    .{ lease_id, @errorName(retire_error) },
                );
                index += 1;
                continue;
            };
            self.lifecycle().markRetirementAttempt(lease_id);
            self.lifecycle().markRetirementInFlight(lease_id, true);
            index += 1;
        }
    }
};

fn captureSurfaceSet(
    tab: *Tab,
    storage: *[10]*Surface,
) ![]const *Surface {
    const tree = tab.getSurfaceTree() orelse return storage[0..0];
    var count: usize = 0;
    var iterator = tree.iterator();
    while (iterator.next()) |entry| {
        if (count == storage.len) return error.TooManySurfaces;
        storage[count] = entry.view;
        count += 1;
    }
    return storage[0..count];
}

fn findAddedSurface(
    tab: *Tab,
    prior_surfaces: []const *Surface,
) ?*Surface {
    const tree = tab.getSurfaceTree() orelse return null;
    var iterator = tree.iterator();
    while (iterator.next()) |entry| {
        for (prior_surfaces) |prior| {
            if (prior == entry.view) break;
        } else return entry.view;
    }
    return null;
}

const AppliedRenderState = struct {
    deferred_transfer_refresh: ?SelectionPolicy = null,
    hooks: ContentHooks = .{},
    arena: std.heap.ArenaAllocator,
    app: *Application,
    workspace_id: []const u8,
    workspace_name: []const u8,
    workspace_revision: u64,
    snapshot_fingerprint: []const u8,
    window: *Window,
    window_lifetime: *WindowLifetime,
    owns_window: bool,
    pending_setup:?setup_surface.Material=null,
    baseline_tab_count: usize,
    parked_tabs: ?*adw.TabView = null,
    window_id: []const u8,
    tabs: std.ArrayList(TabBinding) = .empty,
    panes: std.ArrayList(PaneBinding) = .empty,

    const TabBinding = struct {
        display_number: usize = 0,
        displayed_folded: bool = false,
        displayed_focus: ?bool = null,
        tab_id: []const u8,
        title: []const u8,
        physical_tab_id: []const u8,
        tab: *Tab,
        owns_tab: bool,
        placeholder_surface: ?*Surface = null,
        layout: ?native_layout.Layout = null,
        active: bool = true,
    };

    const TerminalBinding = struct {
        source: ?@import("portable_content.zig").Source = null,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
        content_channel_id: []const u8,
        content_channel_generation: u64,
        content_revision: u64,
        content_applied_revision: u64 = 1,
        content_pending_request_id: ?[]const u8 = null,
        content_error: ?[]const u8 = null,
        view_ready: bool = false,
        focus_listener: *terminal_focus.Focus,
        recovery_controls: ?*terminal_recovery.Controls = null,
        content_control_socket: []const u8,
    };

    const PaneBinding = struct {
        pane_id: []const u8,
        physical_surface_id: []const u8,
        tab_id: []const u8,
        tab: *Tab,
        attach_fingerprint: []const u8,
        backend_socket: []const u8 = "",
        surface: *Surface,
        trace_identity_emitted: bool = false,
        active: bool = true,
        content_state: union(enum) {
            terminal: TerminalBinding,
            display: struct { controller: *DisplaySurface, identity: renderpkg.Content },
            setup:struct {controller:*setup_surface.SetupSurface,identity:renderpkg.Content},
        },

        fn isTerminal(self: PaneBinding) bool {
            return self.content_state == .terminal;
        }

        fn display(self: PaneBinding) ?*DisplaySurface {
            return switch (self.content_state) {
                .terminal, .setup => null,
                .display => |value| value.controller,
            };
        }

        // Called only after queuePaneRetirement has disconnected subscribers.
        fn release(self: PaneBinding) void {
            switch (self.content_state) {
                .terminal => |terminal| terminal.focus_listener.detach(),
                .setup=>|value| value.controller.destroy(),
                .display => |value| value.controller.destroy() catch {},
            }
            self.surface.unref();
        }
    };

    fn init(
        allocator: std.mem.Allocator,
        app: *Application,
        snapshot: renderpkg.Snapshot,
    ) !AppliedRenderState {
        var arena = std.heap.ArenaAllocator.init(allocator);
        errdefer arena.deinit();
        const alloc = arena.allocator();
        const window = Window.new(app, .none);
        _ = app.as(gobject.Object).bindProperty(
            "config",
            window.as(gobject.Object),
            "config",
            .{},
        );
        const state: AppliedRenderState = .{
            .arena = arena,
            .app = app,
            .workspace_id = try alloc.dupe(u8, snapshot.workspace_id),
            .workspace_name = try alloc.dupe(u8, snapshot.workspace_name),
            .workspace_revision = snapshot.workspace_revision,
            .snapshot_fingerprint = try alloc.dupe(
                u8,
                snapshot.snapshot_fingerprint,
            ),
            .window = window,
            .window_lifetime = try alloc.create(WindowLifetime),
            .owns_window = true,
            .baseline_tab_count = 0,
            .window_id = try physicalId(alloc, "window", window),
        };
        state.window_lifetime.* = .{};
        window.as(gobject.Object).weakRef(
            appliedWindowWeakNotify,
            state.window_lifetime,
        );
        return state;
    }

    fn initBorrowed(
        allocator: std.mem.Allocator,
        app: *Application,
        window: *Window,
        snapshot: renderpkg.Snapshot,
    ) !AppliedRenderState {
        var arena = std.heap.ArenaAllocator.init(allocator);
        errdefer arena.deinit();
        const alloc = arena.allocator();
        const state: AppliedRenderState = .{
            .arena = arena,
            .app = app,
            .workspace_id = try alloc.dupe(u8, snapshot.workspace_id),
            .workspace_name = try alloc.dupe(u8, snapshot.workspace_name),
            .workspace_revision = snapshot.workspace_revision,
            .snapshot_fingerprint = try alloc.dupe(
                u8,
                snapshot.snapshot_fingerprint,
            ),
            .window = window,
            .window_lifetime = try alloc.create(WindowLifetime),
            .owns_window = false,
            .baseline_tab_count = @intCast(window.getTabView().getNPages()),
            .window_id = try physicalId(alloc, "window", window),
        };
        state.window_lifetime.* = .{};
        window.as(gobject.Object).weakRef(
            appliedWindowWeakNotify,
            state.window_lifetime,
        );
        return state;
    }

    fn deinit(self: *AppliedRenderState) void {
        if (self.window_lifetime.alive) {
            self.window.as(gobject.Object).weakUnref(
                appliedWindowWeakNotify,
                self.window_lifetime,
            );
            self.window_lifetime.alive = false;
        }
        for (self.panes.items) |pane| {
            pane.release();
        }
        for (self.tabs.items) |tab| {
            if (tab.placeholder_surface) |surface| surface.unref();
            tab.tab.as(gobject.Object).unref();
        }
        if (self.parked_tabs) |view| view.as(gobject.Object).unref();
        self.arena.deinit();
        self.* = undefined;
    }

    fn destroyWindow(self: *AppliedRenderState) void {
        if (self.owns_window and self.windowExists()) {
            self.window.as(gtk.Window).destroy();
        }
    }

    fn cleanupFailedInitialRender(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
    ) void {
        if (self.owns_window) {
            self.retireAllPaneContent(lifecycle);
            self.destroyWindow();
        } else {
            self.cleanupFailedBorrowedRender(lifecycle) catch {};
        }
    }

    fn present(self: *AppliedRenderState) void {
        if (self.window.as(gtk.Window).isMaximized() == 0 and
            self.window.as(gtk.Window).isFullscreen() == 0)
        {
            if (self.window.getActiveSurface()) |surface| {
                surface.estimateInitialSize();
                if (surface.getDefaultSize()) |size| {
                    self.window.as(gtk.Window).setDefaultSize(
                        @intCast(size.width),
                        @intCast(size.height),
                    );
                }
            }
        }
        gtk.Window.present(self.window.as(gtk.Window));
    }

    fn buildInitial(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        for (snapshot.tabs, 0..) |tab, index| {
            if (index == 0 and !self.owns_window and self.baseline_tab_count > 0) {
                try self.bindManagedTab(tab);
            } else {
                try self.createTab(tab, lifecycle);
            }
            // Finish this Tab while Ghostty still has its page selected.
            // Creating a later Tab changes the selected page, and splitting
            // the borrowed startup Tab only afterwards can leave that Tab
            // partially materialized.
            for (tab.panes) |pane| {
                _ = try self.ensurePane(tab.id, pane, lifecycle);
            }
            try self.applyLayout(tab.id, tab);
        }
        try self.finishSnapshot(snapshot, .force);
        try self.focusTab(snapshot.selected_tab_id, snapshot.tab(snapshot.selected_tab_id).?.focused_pane_id);
    }

    fn reconcile(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
        selection_policy: SelectionPolicy,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        if (!std.mem.eql(u8, self.workspace_name, snapshot.workspace_name))
            self.workspace_name = try self.arena.allocator().dupe(u8, snapshot.workspace_name);
        if (std.mem.eql(
            u8,
            self.snapshot_fingerprint,
            snapshot.snapshot_fingerprint,
        ) and self.workspace_revision == snapshot.workspace_revision) {
            const physically_current = blk: {
                self.verifyDesired(snapshot) catch break :blk false;
                self.verify() catch break :blk false;
                break :blk true;
            };
            if (physically_current) {
                try self.finishSnapshot(snapshot, selection_policy);
                return;
            }
            // A native Tab/Surface can disappear without a Layout change.
            // Reconcile against saved intent rather than its fingerprint.
        }

        for (snapshot.tabs) |tab| try self.ensureTab(tab, lifecycle);
        try self.moveRetainedPaneSurfaces(snapshot, lifecycle);
        for (snapshot.tabs) |tab| {
            var bindings_changed = false;
            for (tab.panes) |pane| {
                if (try self.ensurePane(tab.id, pane, lifecycle)) {
                    bindings_changed = true;
                }
            }
            const existing = self.findTab(tab.id) orelse return error.UnknownTab;
            const desired_layout = try desiredNativeLayout(tab);
            const layout_changed = !nativeLayoutsEqual(
                existing.layout,
                desired_layout,
            );
            if (bindings_changed or layout_changed or
                !self.physicalTreeMatches(tab))
            {
                try self.applyLayout(tab.id, tab);
            }
        }
        self.markTabsOmitted(snapshot);
        self.markPanesOmitted(snapshot);
        try self.finishSnapshot(snapshot, selection_policy);
        self.retireStaleTabs(snapshot, lifecycle);
        self.retireInactivePanes(lifecycle);
        try self.verifyDesired(snapshot);
        try self.verify();
    }

    const RetainedMove = struct {
        index: usize,
        target_tab_id: []const u8,
        desired: renderpkg.Pane,
        pane_id: []const u8,
    };

    const DetachingTab = struct {
        source: *TabBinding,
        desired: ?*const renderpkg.Tab,
        retained_tree: ?Surface.Tree = null,
    };

    /// Transfer the existing Surface objects and their content channels.
    /// Detach every source before installing any destination so the trees
    /// can exchange Surfaces without giving a widget two parents.
    fn moveRetainedPaneSurfaces(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        const scratch = self.arena.child_allocator;
        var moves: std.ArrayList(RetainedMove) = .empty;
        defer moves.deinit(scratch);
        for (snapshot.tabs) |tab| {
            for (tab.panes) |pane| {
                const index = self.transferCandidate(snapshot, pane) orelse continue;
                const resident = &self.panes.items[index];
                if (std.mem.eql(u8, resident.tab_id, tab.id) and std.mem.eql(u8, resident.pane_id, pane.id)) continue;
                try moves.append(scratch, .{
                    .index = index,
                    .target_tab_id = tab.id,
                    .desired = pane,
                    .pane_id = if (std.mem.eql(u8, resident.pane_id, pane.id)) resident.pane_id else try self.arena.allocator().dupe(u8, pane.id),
                });
            }
        }
        if (moves.items.len == 0) return;

        var sources: std.ArrayList(DetachingTab) = .empty;
        defer {
            for (sources.items) |*source| {
                if (source.retained_tree) |*tree| tree.deinit();
            }
            sources.deinit(scratch);
        }
        for (self.tabs.items) |*tab| {
            if (!tab.active) continue;
            var departing: [9][]const u8 = undefined;
            var count: usize = 0;
            for (moves.items) |move| {
                const pane = &self.panes.items[move.index];
                if (pane.tab != tab.tab) continue;
                if (count == departing.len) return error.InvalidLayout;
                departing[count] = pane.pane_id;
                count += 1;
            }
            if (count == 0) continue;
            const desired = snapshot.tab(tab.tab_id);
            try self.preflightMoveLayout(tab.tab_id, desired, moves.items);
            const current = tab.layout orelse return error.InvalidLayout;
            const retained = try native_surface_transition.layoutAfterDetach(current, departing[0..count]);
            const source = try sources.addOne(scratch);
            source.* = .{ .source = tab, .desired = desired };
            if (desired != null) {
                if (retained) |layout| source.retained_tree = try self.buildTree(layout);
            }
        }

        var rebind: ?RetainedMove = null;
        for (moves.items) |*move| {
            const pane = &self.panes.items[move.index];
            const target = snapshot.tab(move.target_tab_id) orelse return error.UnknownTab;
            try self.preflightMoveLayout(target.id, target, moves.items);
            move.target_tab_id = (self.findTab(target.id) orelse return error.UnknownTab).tab_id;
            if (native_surface_transition.planContentMutation(
                pane.tab_id,
                pane.attach_fingerprint,
                target.id,
                move.desired.attach_fingerprint,
            ) == .move_and_rebind) {
                if (moves.items.len != 1 or !pane.isTerminal() or !move.desired.isTerminal()) {
                    return error.ContentIdentityRequiresNewSurface;
                }
                rebind = move.*;
            }
        }
        if (rebind) |move| {
            try self.rebindPaneContent(&self.panes.items[move.index], move.desired, lifecycle);
        }

        // Ghostty closes a Tab when its split tree becomes empty. Reuse the
        // normal empty-Tab placeholder if all its Surfaces are departing.
        for (sources.items) |*source| {
            if (source.retained_tree == null and source.desired != null) {
                const placeholder = try self.ensurePlaceholder(source.source.tab_id);
                source.retained_tree = try Surface.Tree.init(scratch, placeholder);
            }
        }
        // End the old placement before GTK can synchronously map its replacement.
        for (moves.items) |move| {
            const pane = &self.panes.items[move.index];
            if (pane.isTerminal()) pane.content_state.terminal.focus_listener.willMove();
        }
        for (sources.items) |*source| {
            source.source.tab.getSplitTree().setTree(
                if (source.retained_tree) |*tree| tree else null,
            );
        }
        for (moves.items) |move| {
            const target = self.findTab(move.target_tab_id).?;
            self.panes.items[move.index].pane_id = move.pane_id;
            self.panes.items[move.index].tab_id = target.tab_id;
            self.panes.items[move.index].tab = target.tab;
        }

        for (sources.items) |source| {
            if (source.desired) |tab| {
                try self.applyRetainedLayout(tab.*);
            } else {
                source.source.layout = null;
                for (self.panes.items) |*pane| {
                    if (pane.tab == source.source.tab) pane.active = false;
                }
            }
        }
        for (moves.items) |move| {
            const tab = snapshot.tab(move.target_tab_id).?;
            if (!self.physicalTreeMatches(tab.*)) try self.applyRetainedLayout(tab.*);
        }
    }

    fn transferCandidate(self: *AppliedRenderState, snapshot: renderpkg.Snapshot, desired: renderpkg.Pane) ?usize {
        if (self.findActivePaneIndex(desired.id)) |index| return index;
        if (!desired.isTerminal() or !std.mem.eql(u8, self.workspace_id, snapshot.workspace_id)) return null;
        for (snapshot.tabs) |tab| for (tab.panes) |pane| {
            if (!std.mem.eql(u8, pane.id, desired.id) and renderpkg.sameTerminal(pane, desired)) return null;
        };
        for (self.panes.items, 0..) |pane, index| {
            if (!pane.active or !pane.isTerminal() or snapshot.pane(pane.pane_id) != null) continue;
            const terminal = pane.content_state.terminal;
            if (std.mem.eql(u8, terminal.execution_target_id, desired.execution_target_id) and
                std.mem.eql(u8, terminal.tmux_session_id, desired.tmux_session_id) and
                std.mem.eql(u8, pane.attach_fingerprint, desired.attach_fingerprint)) return index;
        }
        return null;
    }

    fn applyRetainedLayout(self: *AppliedRenderState, tab: renderpkg.Tab) !void {
        var retained: [9]renderpkg.Pane = undefined;
        var count: usize = 0;
        for (tab.panes) |pane| {
            if (self.findPaneIncludingInactive(pane.id) == null) continue;
            retained[count] = pane;
            count += 1;
        }
        if (count == tab.panes.len) return self.applyLayout(tab.id, tab);
        var arena = std.heap.ArenaAllocator.init(self.arena.child_allocator);
        defer arena.deinit();
        const staged = try renderpkg.tabWithPhysicalPanes(arena.allocator(), tab, retained[0..count]);
        try self.applyLayout(tab.id, staged);
    }

    fn preflightMoveLayout(
        self: *AppliedRenderState,
        tab_id: []const u8,
        desired: ?*const renderpkg.Tab,
        moves: []const RetainedMove,
    ) !void {
        const tab = desired orelse return;
        const layout = try desiredNativeLayout(tab.*) orelse return;
        for (layout.visualPaneIds()) |pane_id| {
            const planned_tab = for (moves) |move| {
                if (std.mem.eql(u8, move.desired.id, pane_id)) break move.target_tab_id;
            } else if (self.findPaneIncludingInactive(pane_id)) |pane| pane.tab_id else continue;
            if (!std.mem.eql(u8, planned_tab, tab_id)) return error.InvalidLayout;
        }
    }

    fn ensureTab(
        self: *AppliedRenderState,
        desired: renderpkg.Tab,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        switch (workspace_reconciliation.tabBindingDecision(
            self.tabs.items,
            desired.id,
        )) {
            .reuse_active => |index| {
                if (!self.tabExists(self.tabs.items[index].tab)) {
                    try self.restoreClosedTab(index, desired, lifecycle);
                    return;
                }
                if (!std.mem.eql(
                    u8,
                    self.tabs.items[index].title,
                    desired.title,
                )) {
                    try self.renameTab(desired.id, desired.title);
                }
            },
            .reactivate => |index| {
                if (!self.tabExists(self.tabs.items[index].tab)) {
                    try self.restoreClosedTab(index, desired, lifecycle);
                    return;
                }
                self.deactivateTabID(desired.id);
                self.tabs.items[index].active = true;
                if (!std.mem.eql(
                    u8,
                    self.tabs.items[index].title,
                    desired.title,
                )) {
                    try self.renameTab(desired.id, desired.title);
                }
            },
            .create => try self.createTab(desired, lifecycle),
        }
    }

    /// Ghostty closes a Tab when its final Surface exits. The logical Tab ID
    /// stays in the Workspace, but neither its Tab nor its Pane channels may
    /// be reused after the native page has disappeared.
    fn restoreClosedTab(
        self: *AppliedRenderState,
        index: usize,
        desired: renderpkg.Tab,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        const closed = self.tabs.items[index];
        self.removePaneBindingsForTab(closed.tab, false, false, lifecycle);
        if (closed.placeholder_surface) |surface| surface.unref();
        closed.tab.as(gobject.Object).unref();
        _ = self.tabs.orderedRemove(index);
        try self.createTab(desired, lifecycle);
    }

    fn updateTabStrip(self: *AppliedRenderState, snapshot: renderpkg.Snapshot) !void {
        const numbers = try @import("workspace_lifecycle.zig").tabNumbers(
            self.arena.child_allocator, snapshot.tabs, snapshot.showsFoldedTabs(), snapshot.selectedSlot(),
        );
        defer numbers.deinit();
        for (snapshot.tabs, numbers.value) |desired, ordinal| {
            const number = ordinal orelse 0;
            const tab = self.findTab(desired.id) orelse return error.UnknownTab;
            const focused = desired.display_mode == .focus;
            if (tab.display_number == number and tab.displayed_focus == focused and tab.displayed_folded == desired.folded) continue;
            const native = self.pageForTab(tab.tab) orelse return error.UnknownTab;
            const page = native.page;
            if (tab.display_number != number or tab.displayed_folded != desired.folded) {
                const allocator = self.arena.child_allocator;
                const marker: []const u8 = if (desired.folded) "▣  " else "";
                const caption = if (ordinal) |visible|
                    try std.fmt.allocPrintSentinel(allocator, "{s}{d}  {s}", .{ marker, visible, desired.title }, 0)
                else
                    try std.fmt.allocPrintSentinel(allocator, "{s}{s}", .{ marker, desired.title }, 0);
                defer allocator.free(caption);
                page.as(gobject.Object).setData("polar-station-numbered-title", page);
                page.setTitle(caption);
                tab.display_number = number;
                tab.displayed_folded = desired.folded;
            }
            if (tab.displayed_focus != focused) {
                const icon = gio.ThemedIcon.new(if (focused) "view-fullscreen-symbolic" else "view-grid-symbolic");
                defer icon.unref();
                page.setIndicatorIcon(icon.as(gio.Icon));
                page.setIndicatorActivatable(1);
                page.setIndicatorTooltip(if (focused) "Focus on — switch to Monitor" else "Focus off — switch to Focus");
                tab.displayed_focus = focused;
            }
        }
    }

    fn finishSnapshot(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
        selection_policy: SelectionPolicy,
    ) !void {
        try self.projectTabMembership(snapshot);
        try self.updateTabStrip(snapshot);
        var selected_tab_id = snapshot.selected_tab_id;
        var should_select = selection_policy == .force;
        if (!should_select) {
            if (self.activeNativeTabId()) |native_tab_id| {
                if (snapshot.tab(native_tab_id) != null) {
                    selected_tab_id = native_tab_id;
                } else {
                    should_select = true;
                }
            } else {
                should_select = true;
            }
        }
        if (should_select) try self.selectTab(selected_tab_id);
        const selected = snapshot.tab(selected_tab_id) orelse
            return error.UnknownTab;
        _ = selected;
        self.synchronizeManagedFontSize(snapshot.font_size_points) catch |err| {
            std.log.warn("Could not apply saved Workspace font: {s}", .{@errorName(err)});
        };
        self.workspace_id = try self.arena.allocator().dupe(
            u8,
            snapshot.workspace_id,
        );
        self.workspace_revision = snapshot.workspace_revision;
        self.snapshot_fingerprint = try self.arena.allocator().dupe(
            u8,
            snapshot.snapshot_fingerprint,
        );
    }

    fn createTab(
        self: *AppliedRenderState,
        desired: renderpkg.Tab,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        if (self.findTab(desired.id)) |existing| existing.active = false;
        const first_pane: ?*const renderpkg.Pane =
            if (desired.panes.len == 0) null else &desired.panes[0];
        var setup:?*setup_surface.SetupSurface=if(first_pane) |pane| try self.takeSetup(pane.content) else null;
        errdefer if(setup) |value| value.destroy();
        var display: ?*DisplaySurface = if (first_pane) |pane|
            if (pane.content != null and setup == null) try newDisplay(self.arena.child_allocator, pane.content.?) else null
        else
            null;
        errdefer if (display) |value| value.destroy() catch {};
        const content_launch: ?TerminalLaunch = if (first_pane) |pane|
            if (pane.isTerminal()) try self.terminalLaunch(pane.*, lifecycle) else null
        else
            null;
        if (content_launch) |launch| @import("ipc_client.zig").trace(17, launch.channel_id, launch.channel_generation);
        const title = try self.arena.allocator().dupeSentinel(u8, desired.title, 0);
        self.window.newTabForWindow(null, .{
            .station_surface = if(setup) |value| value.surface else if (display) |value| value.surface else null,
            .station_terminal_config = if (content_launch) |launch| launch.terminal_config else null,
            .title = title,
        });
        const tab_view = self.window.getTabView();
        const page = tab_view.getSelectedPage() orelse return error.TabCreationFailed;
        const tab = gobject.ext.cast(Tab, page.getChild()) orelse
            return error.TabCreationFailed;
        tab.setTitleOverride(title);
        _ = tab.as(gobject.Object).ref();
        var references_transferred = false;
        errdefer if (!references_transferred) tab.as(gobject.Object).unref();
        const placeholder_surface = if (first_pane == null)
            tab.getActiveSurface() orelse return error.SurfaceCreationFailed
        else
            null;
        if (placeholder_surface) |surface| _ = surface.ref();
        errdefer if (!references_transferred) {
            if (placeholder_surface) |surface| surface.unref();
        };
        try self.tabs.append(self.arena.allocator(), .{
            .tab_id = try self.arena.allocator().dupe(u8, desired.id),
            .title = try self.arena.allocator().dupe(u8, desired.title),
            .physical_tab_id = try physicalId(self.arena.allocator(), "tab", tab),
            .tab = tab,
            .owns_tab = true,
            .placeholder_surface = placeholder_surface,
        });
        references_transferred = true;

        if (first_pane) |pane| {
            if(setup) |value| {
                try self.addSetupPane(desired.id,pane.*,value);setup=null;
            } else if (display) |value| {
                try self.addDisplayPane(desired.id, pane.*, value);
                display = null; // PaneBinding now owns the controller.
            } else {
                const surface = tab.getActiveSurface() orelse return error.SurfaceCreationFailed;
                try self.addPane(desired.id, pane.*, surface, content_launch.?, lifecycle);
                @import("ipc_client.zig").trace(18, content_launch.?.channel_id, content_launch.?.channel_generation);
            }
            for (desired.panes[1..]) |extra| {
                try self.createSurface(desired.id, extra, lifecycle);
            }
            // Semantic Surfaces are created detached. Install the complete
            // tree before buildInitial/reconcile checks physical membership.
            try self.applyLayout(desired.id, desired);
        }
    }

    /// Binds the already open startup Tab instead of manufacturing a second
    /// Tab beside it. The existing shell Surface remains as an adapter-owned
    /// placeholder until the first logical Pane tree is installed.
    fn bindManagedTab(
        self: *AppliedRenderState,
        desired: renderpkg.Tab,
    ) !void {
        if (self.owns_window or self.findTab(desired.id) != null) {
            return error.InvalidManagedTabBinding;
        }
        const tab_view = self.window.getTabView();
        const page = tab_view.getSelectedPage() orelse
            return error.ManagedTabUnavailable;
        const tab = gobject.ext.cast(Tab, page.getChild()) orelse
            return error.ManagedTabUnavailable;
        if (self.findTabByPointer(tab) != null) return error.ManagedTabAlreadyBound;
        const placeholder = tab.getActiveSurface() orelse
            return error.ManagedTabHasNoSurface;
        if (self.baseline_tab_count == 0) return error.ManagedTabUnavailable;

        _ = tab.as(gobject.Object).ref();
        var references_transferred = false;
        errdefer if (!references_transferred) tab.as(gobject.Object).unref();
        _ = placeholder.ref();
        errdefer if (!references_transferred) placeholder.unref();
        const title = try self.arena.allocator().dupeSentinel(u8, desired.title, 0);
        tab.setTitleOverride(title);
        try self.tabs.append(self.arena.allocator(), .{
            .tab_id = try self.arena.allocator().dupe(u8, desired.id),
            .title = title,
            .physical_tab_id = try physicalId(self.arena.allocator(), "tab", tab),
            .tab = tab,
            .owns_tab = false,
            .placeholder_surface = placeholder,
        });
        references_transferred = true;
        self.baseline_tab_count -= 1;
    }

    fn addPane(
        self: *AppliedRenderState,
        tab_id: []const u8,
        desired: renderpkg.Pane,
        surface: *Surface,
        content_launch: TerminalLaunch,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        if (self.findPane(desired.id)) |existing| existing.active = false;
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        _ = surface.ref();
        errdefer surface.unref();
        const focus_listener = try terminal_focus.Focus.create(self.arena.allocator(), lifecycle, surface, "", content_launch.channel_id, content_launch.channel_generation);
        errdefer focus_listener.detach();
        try self.panes.append(self.arena.allocator(), .{
            .pane_id = try self.arena.allocator().dupe(u8, desired.id),
            .physical_surface_id = try physicalId(
                self.arena.allocator(),
                "surface",
                surface,
            ),
            .tab_id = try self.arena.allocator().dupe(u8, tab_id),
            .tab = tab.tab,
            .backend_socket = if(self.hooks.host_socket)|get|try self.arena.allocator().dupe(u8,get(self.hooks.context)) else "",
            .attach_fingerprint = try self.arena.allocator().dupe(
                u8,
                desired.attach_fingerprint,
            ),
            .surface = surface,
            .content_state = .{ .terminal = .{
                .source = if (desired.source) |source| try source.clone(self.arena.allocator()) else null,
                .execution_target_id = try self.arena.allocator().dupe(
                    u8,
                    desired.execution_target_id,
                ),
                .tmux_session_id = try self.arena.allocator().dupe(
                    u8,
                    desired.tmux_session_id,
                ),

                .content_channel_id = content_launch.channel_id,
                .content_channel_generation = content_launch.channel_generation,
                .content_revision = 1,
                .content_control_socket = "",

                .focus_listener = focus_listener,
            } },
        });
    }

    fn ensurePane(
        self: *AppliedRenderState,
        tab_id: []const u8,
        desired: renderpkg.Pane,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !bool {
        if (self.findPane(desired.id)) |existing| {
            if(existing.isTerminal()) if(self.hooks.host_socket)|get| if(!std.mem.eql(u8,existing.backend_socket,get(self.hooks.context))) {
                self.queuePaneRetirement(lifecycle,existing.*);
                self.deactivatePaneID(desired.id);
                try self.createSurface(tab_id,desired,lifecycle);
                return true;
            };
            if (!self.tabExists(existing.tab) or
                !self.surfaceExists(existing.tab, existing.surface))
            {
                self.deactivatePaneID(desired.id);
                try self.createSurface(tab_id, desired, lifecycle);
                return true;
            }
            switch (native_surface_transition.planContentMutation(
                existing.tab_id,
                existing.attach_fingerprint,
                tab_id,
                desired.attach_fingerprint,
            )) {
                .reuse_surface => return false,
                .rebind_content => {
                    if (!existing.isTerminal() or desired.content != null) {
                        self.deactivatePaneID(desired.id);
                        try self.createSurface(tab_id, desired, lifecycle);
                        return true;
                    }
                    self.rebindPaneContent(existing, desired, lifecycle) catch |bind_error| {
                        if (bind_error != error.FileNotFound and
                            bind_error != error.ConnectionRefused)
                            return bind_error;
                        self.deactivatePaneID(desired.id);
                        try self.createSurface(tab_id, desired, lifecycle);
                        return true;
                    };
                    return false;
                },
                .move_surface, .move_and_rebind => {},
            }
        }
        switch (workspace_reconciliation.paneBindingDecision(
            self.panes.items,
            desired.id,
            tab_id,
            desired.attach_fingerprint,
        )) {
            .reuse_active => {
                return false;
            },
            .reactivate => |index| {
                const resident = self.panes.items[index];
                if (!self.tabExists(resident.tab) or !self.surfaceExists(resident.tab, resident.surface)) {
                    self.deactivatePaneID(desired.id);
                    try self.createSurface(tab_id, desired, lifecycle);
                    return true;
                }
                self.deactivatePaneID(desired.id);
                self.panes.items[index].active = true;
                return true;
            },
            .create => {
                self.deactivatePaneID(desired.id);
                try self.createSurface(tab_id, desired, lifecycle);
                return true;
            },
        }
    }

    fn rebindPaneContent(
        self: *AppliedRenderState,
        existing: *PaneBinding,
        desired: renderpkg.Pane,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        if (!existing.isTerminal() or desired.content != null) return error.NotTerminalPane;
        const allocator = self.arena.child_allocator;
        const revision = existing.content_state.terminal.content_revision + 1;
        const request_id = try lifecycle.allocateRequestId(allocator);
        defer allocator.free(request_id);
        const request = try pane_content.encodeBind(
            allocator,
            .{
                .request_id = request_id,
                .channel_id = existing.content_state.terminal.content_channel_id,
                .channel_generation = existing.content_state.terminal.content_channel_generation,
                .content_revision = revision,
            },
            .{
                .source = desired.source,
                .execution_target = desired.execution_target_id,
                .tmux_session_id = desired.tmux_session_id,
            },
        );
        defer allocator.free(request);
        const target = try self.arena.allocator().dupe(u8, desired.execution_target_id);
        const session = try self.arena.allocator().dupe(u8, desired.tmux_session_id);
        const fingerprint = try self.arena.allocator().dupe(u8, desired.attach_fingerprint);
        const pending = try self.arena.allocator().dupe(u8, request_id);
        try lifecycle.submit(existing.content_state.terminal.content_control_socket, request);
        existing.content_state.terminal.source = if (desired.source) |source| try source.clone(self.arena.allocator()) else null;
        existing.content_state.terminal.execution_target_id = target;
        existing.content_state.terminal.tmux_session_id = session;
        existing.attach_fingerprint = fingerprint;
        existing.content_state.terminal.content_revision = revision;
        existing.content_state.terminal.content_pending_request_id = pending;
        existing.content_state.terminal.content_error = null;
    }

    fn reconnectSavedPaneContent(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        const allocator = self.arena.child_allocator;
        for (self.panes.items) |*pane| {
            if (!pane.active or !pane.isTerminal()) continue;
            const revision = pane.content_state.terminal.content_revision + 1;
            const request_id = try lifecycle.allocateRequestId(allocator);
            defer allocator.free(request_id);
            const request = try pane_content.encodeReconnect(
                allocator,
                .{
                    .request_id = request_id,
                    .channel_id = pane.content_state.terminal.content_channel_id,
                    .channel_generation = pane.content_state.terminal.content_channel_generation,
                    .content_revision = revision,
                },
                .{
                    .source = pane.content_state.terminal.source,
                    .execution_target = pane.content_state.terminal.execution_target_id,
                    .tmux_session_id = pane.content_state.terminal.tmux_session_id,
                },
            );
            defer allocator.free(request);
            try lifecycle.submit(pane.content_state.terminal.content_control_socket, request);
            pane.content_state.terminal.content_revision = revision;
            pane.content_state.terminal.content_pending_request_id = try self.arena.allocator().dupe(u8, request_id);
            pane.content_state.terminal.content_error = null;
        }
    }

    fn createSurface(
        self: *AppliedRenderState,
        tab_id: []const u8,
        desired: renderpkg.Pane,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        if (desired.content != null) {
            try self.createDisplayPane(tab_id, desired);
            return;
        }
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        const content_launch = try self.terminalLaunch(desired, lifecycle);
        @import("ipc_client.zig").trace(17, content_launch.channel_id, content_launch.channel_generation);
        defer @import("ipc_client.zig").trace(18, content_launch.channel_id, content_launch.channel_generation);
        const anchor = tab.tab.getActiveSurface();
        var prior_storage: [10]*Surface = undefined;
        const prior_surfaces = try captureSurfaceSet(
            tab.tab,
            &prior_storage,
        );
        try tab.tab.getSplitTree().newSplit(
            .right,
            anchor,
            .{
                .station_terminal_config = content_launch.terminal_config,
            },
        );
        const surface = findAddedSurface(tab.tab, prior_surfaces) orelse
            return error.SurfaceCreationFailed;
        self.addPane(tab_id, desired, surface, content_launch, lifecycle) catch |err| {
            surface.close();
            return err;
        };
    }

    fn takeSetup(self:*AppliedRenderState,content:?renderpkg.Content) !?*setup_surface.SetupSurface {
        const identity=content orelse return null;
        if(identity.kind != .tool_setup) return null;
        const material=self.pending_setup orelse return null;
        if(!std.mem.eql(u8,material.setup.id,identity.setup_id) or !std.mem.eql(u8,material.setup.execution_target_id,identity.execution_target_id)) return null;
        self.pending_setup=null;
        return try setup_surface.SetupSurface.create(self.arena.child_allocator,material);
    }
    fn addSetupPane(self:*AppliedRenderState,tab_id:[]const u8,desired:renderpkg.Pane,setup:*setup_surface.SetupSurface) !void {
        const tab=self.findTab(tab_id) orelse return error.UnknownTab;
        const allocator=self.arena.allocator();
        _=setup.surface.ref();errdefer setup.surface.unref();
        try self.panes.append(allocator,.{
            .pane_id=try allocator.dupe(u8,desired.id),.physical_surface_id=try physicalId(allocator,"setup",setup.surface),
            .tab_id=try allocator.dupe(u8,tab_id),.tab=tab.tab,.attach_fingerprint=try allocator.dupe(u8,desired.attach_fingerprint),
            .surface=setup.surface,.content_state=.{.setup=.{.controller=setup,.identity=try desired.content.?.clone(allocator)}},
        });
    }
    fn createDisplayPane(self: *AppliedRenderState, tab_id: []const u8, desired: renderpkg.Pane) !void {
        if(try self.takeSetup(desired.content)) |setup| {
            errdefer setup.destroy();
            try self.addSetupPane(tab_id,desired,setup);return;
        }
        const display = try newDisplay(self.arena.child_allocator, desired.content.?);
        errdefer display.destroy() catch {};
        // The already-existing native layout will place this Surface into its
        // tree. Do not create a terminal split merely to obtain a GTK slot.
        try self.addDisplayPane(tab_id, desired, display);
    }

    fn addDisplayPane(self: *AppliedRenderState, tab_id: []const u8, desired: renderpkg.Pane, display: *DisplaySurface) !void {
        const content = desired.content orelse return error.InvalidContentIdentity;
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        const allocator = self.arena.allocator();
        const id = try allocator.dupe(u8, desired.id);
        const saved_content = try content.clone(allocator);
        _ = display.surface.ref();
        errdefer display.surface.unref();
        try self.panes.append(allocator, .{
            .pane_id = id,
            .physical_surface_id = try physicalId(allocator, "display", display.surface),
            .tab_id = try allocator.dupe(u8, tab_id),
            .tab = tab.tab,
            .attach_fingerprint = try allocator.dupe(u8, desired.attach_fingerprint),
            .surface = display.surface,
            .content_state = .{ .display = .{ .controller = display, .identity = saved_content } },
        });
        self.hooks.created(id, self.workspace_id, self.window, saved_content, display);
    }

    fn terminalLaunch(
        self: *AppliedRenderState,
        desired: renderpkg.Pane,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !TerminalLaunch {
        if (desired.content != null) return error.NotTerminalPane;
        const allocator = self.arena.allocator();
        return makeTerminalLaunch(allocator, lifecycle, self.workspace_name, .{ .execution_target_id = desired.execution_target_id, .tmux_session_id = desired.tmux_session_id }, desired.source);

    }

    fn cleanupFailedBorrowedRender(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        while (self.activeTabCount() > 0) {
            const tab = for (self.tabs.items) |*candidate| {
                if (candidate.active) break candidate;
            } else return error.UnknownTab;
            if (tab.owns_tab) {
                try self.closeLogicalTab(tab.tab_id, lifecycle);
            } else {
                try self.releaseBoundManagedTab(tab.tab_id, lifecycle);
            }
        }
    }

    fn releaseBoundManagedTab(
        self: *AppliedRenderState,
        tab_id: []const u8,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        if (tab.owns_tab) return error.ManagedTabOwnershipMismatch;
        const placeholder = try self.ensurePlaceholder(tab_id);
        var tree = try Surface.Tree.init(self.arena.child_allocator, placeholder);
        defer tree.deinit();
        tab.tab.getSplitTree().setTree(&tree);
        const visible = self.window.getTabView();
        const native = self.pageForTab(tab.tab) orelse return error.UnknownTab;
        if (native.view != visible) native.view.transferPage(native.page, visible, visible.getNPages());
        const page = native.page;
        page.as(gobject.Object).setData("polar-station-numbered-title", null);
        page.setIndicatorIcon(null);
        page.setIndicatorActivatable(0);
        tab.display_number = 0;
        tab.displayed_focus = null;
        tab.tab.setTitleOverride(null);
        tab.layout = null;
        tab.active = false;
        self.removePaneBindingsForTab(tab.tab, true, false, lifecycle);
        self.baseline_tab_count += 1;
    }

    fn applyLayout(
        self: *AppliedRenderState,
        tab_id: []const u8,
        desired: renderpkg.Tab,
    ) !void {
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        const source_layout = try desiredNativeLayout(desired);
        if (source_layout == null) {
            const placeholder = try self.ensurePlaceholder(tab_id);
            for (self.panes.items) |*pane| {
                if (pane.tab == tab.tab) pane.active = false;
            }
            var tree = try Surface.Tree.init(self.arena.child_allocator, placeholder);
            defer tree.deinit();
            tab.tab.getSplitTree().setTree(&tree);
            tab.layout = null;
            return;
        }
        const layout = try cloneNativeLayout(
            self.arena.allocator(),
            source_layout.?,
        );
        for (self.panes.items) |*pane| {
            if (pane.tab == tab.tab) pane.active = false;
        }
        for (layout.visualPaneIds()) |pane_id| {
            const pane = self.findPaneIncludingInactive(pane_id) orelse
                return error.UnknownPane;
            if (!std.mem.eql(u8, pane.tab_id, tab_id)) return error.InvalidLayout;
            pane.active = true;
        }
        var tree = try self.buildTree(layout);
        defer tree.deinit();
        var ratio_index:usize=0;
        Executor.applySplitRatios(&tree,.root,desired.split_ratios,&ratio_index);
        tab.tab.getSplitTree().setTree(&tree);
        if (tab.placeholder_surface) |placeholder| {
            placeholder.unref();
            tab.placeholder_surface = null;
        }
        tab.layout = layout;
    }

    fn ensurePlaceholder(
        self: *AppliedRenderState,
        tab_id: []const u8,
    ) !*Surface {
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        if (tab.placeholder_surface) |placeholder| {
            if (self.surfaceExists(tab.tab, placeholder)) return placeholder;
            placeholder.unref();
            tab.placeholder_surface = null;
        }

        const anchor = tab.tab.getActiveSurface();
        var prior_storage: [10]*Surface = undefined;
        const prior_surfaces = try captureSurfaceSet(
            tab.tab,
            &prior_storage,
        );
        try tab.tab.getSplitTree().newSplit(.right, anchor, .{});
        const placeholder = findAddedSurface(tab.tab, prior_surfaces) orelse
            return error.SurfaceCreationFailed;
        _ = placeholder.ref();
        tab.placeholder_surface = placeholder;
        return placeholder;
    }

    fn buildTree(
        self: *AppliedRenderState,
        layout: native_layout.Layout,
    ) !Surface.Tree {
        // Ghostty's setTree clones with the source tree's child allocator.
        // That allocator must outlive this AppliedRenderState because GTK
        // object finalization can run after Window.destroy returns.
        const tree_alloc = self.arena.child_allocator;
        return self.buildTreeNode(layout.tree, layout.tree.root, tree_alloc);
    }

    fn buildTreeNode(
        self: *AppliedRenderState,
        tree: native_layout.Tree,
        node_index: u8,
        allocator: std.mem.Allocator,
    ) !Surface.Tree {
        return switch (tree.nodes[node_index]) {
            .surface => |pane_id| blk: {
                const pane = self.findPane(pane_id) orelse return error.UnknownPane;
                break :blk Surface.Tree.init(allocator, pane.surface);
            },
            .split => |split| blk: {
                var first = try self.buildTreeNode(tree, split.first, allocator);
                defer first.deinit();
                var second = try self.buildTreeNode(tree, split.second, allocator);
                defer second.deinit();
                break :blk first.split(
                    allocator,
                    .root,
                    if (split.axis == .horizontal) .right else .down,
                    @floatCast(ratioValue(split.ratio)),
                    &second,
                );
            },
        };
    }

    fn selectTab(self: *AppliedRenderState, tab_id: ?[]const u8) !void {
        const id = tab_id orelse return;
        const tab = self.findTab(id) orelse return error.UnknownTab;
        const native = self.pageForTab(tab.tab) orelse return error.UnknownTab;
        if (native.view != self.window.getTabView()) return error.TabHidden;
        native.view.setSelectedPage(native.page);
    }

    fn focusTab(self: *AppliedRenderState, tab_id: []const u8, pane_id: ?[]const u8) !void {
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        const surface = if (pane_id) |id| blk: {
            const pane = self.findPane(id) orelse return error.UnknownPane;
            if (pane.tab != tab.tab) return error.InvalidLayout;
            break :blk pane.surface;
        } else tab.tab.getActiveSurface() orelse return;
        @import("ipc_client.zig").trace(3, pane_id orelse "", 0);
        _ = tab.tab.getSplitTree().focusSurface(surface);
        if (surface.getFocused()) @import("ipc_client.zig").trace(4, pane_id orelse "", 0);
    }

    fn projectTabMembership(self: *AppliedRenderState, snapshot: renderpkg.Snapshot) !void {
        const visible = self.window.getTabView();
        const expanded = snapshot.showsFoldedTabs();
        var position: c_int = @intCast(self.baseline_tab_count);
        // Reattach ordinary and revealed Tab pages before parking anything.
        // The visible TabView never goes through an empty intermediate state.
        for ([_]bool{ false, true }) |group| {
            for (snapshot.tabs) |desired| {
                if (desired.folded != group) continue;
                if (group and !expanded and !std.mem.eql(u8, desired.id, snapshot.selected_tab_id)) continue;
                const binding = self.findTab(desired.id) orelse return error.UnknownTab;
                const native = self.pageForTab(binding.tab) orelse return error.UnknownTab;
                if (native.view != visible) {
                    native.view.transferPage(native.page, visible, position);
                } else if (visible.getPagePosition(native.page) != position) {
                    if (visible.reorderPage(native.page, position) == 0) return error.TabReorderFailed;
                }
                position += 1;
            }
        }
        if (expanded) return;
        for (snapshot.tabs) |desired| {
            if (!desired.folded or std.mem.eql(u8, desired.id, snapshot.selected_tab_id)) continue;
            const binding = self.findTab(desired.id) orelse return error.UnknownTab;
            const native = self.pageForTab(binding.tab) orelse return error.UnknownTab;
            if (native.view != visible) continue;
            const parked = self.parked_tabs orelse blk: {
                const view = adw.TabView.new();
                _ = view.as(gobject.Object).refSink();
                self.parked_tabs = view;
                break :blk view;
            };
            visible.transferPage(native.page, parked, parked.getNPages());
        }
    }

    fn renameTab(self: *AppliedRenderState, tab_id: []const u8, title: []const u8) !void {
        const tab = self.findTab(tab_id) orelse return error.UnknownTab;
        const title_z = try self.arena.allocator().dupeSentinel(u8, title, 0);
        tab.tab.setTitleOverride(title_z);
        tab.title = title_z;
        tab.display_number = 0;
    }

    fn synchronizeManagedFontSize(
        self: *AppliedRenderState,
        points: u8,
    ) !void {
        var surface_count: usize = 0;
        var pre_realization_count: usize = 0;
        var failed = false;
        for (self.tabs.items) |tab| {
            if (!tab.active) continue;
            const tree = tab.tab.getSurfaceTree() orelse continue;
            var iterator = tree.iterator();
            while (iterator.next()) |entry| {
                surface_count += 1;
                const result = entry.view.synchronizeManagedFontSize(@floatFromInt(points)) catch |err| {
                    std.log.warn("Could not synchronize terminal font: {s}", .{@errorName(err)});
                    failed = true;
                    continue;
                };
                if (result == .pending_realization) {
                    pre_realization_count += 1;
                }
            }
        }
        if (surface_count == 0 or failed) return error.ManagedSurfaceUnavailable;
        std.log.info(
            "Polar Station managed font synchronized: points={d} surfaces={d} pre_realization={d}",
            .{ points, surface_count, pre_realization_count },
        );
    }

    fn retireAllPaneContent(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
    ) void {
        for (self.panes.items) |pane| {
            self.queuePaneRetirement(lifecycle, pane);
        }
    }

    /// Stage the exact identity before the Surface reference is closed or
    /// released. Network I/O runs later from Executor ownership, after native
    /// tree mutation has completed.
    fn queuePaneRetirement(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
        pane: PaneBinding,
    ) void {
        if (pane.display()) |display| {
            // Physical identity is part of the notification. A delayed old
            // retirement cannot close the replacement with the same Pane ID.
            if (display.handle != null or display.graphics_widget != null) {
                self.hooks.retired(pane.pane_id, display);
                display.retire() catch {};
            }
            return;
        }
        if(pane.content_state == .setup) {pane.content_state.setup.controller.retire();return;}
        lifecycle.submitOperation(pane.content_state.terminal.content_control_socket, pane.content_state.terminal.content_channel_id, pane.content_state.terminal.content_channel_generation, "unobserve_recovery") catch {};
        if (pane.content_state.terminal.content_revision == std.math.maxInt(u64)) {
            std.log.err(
                "Polar Station cannot retire exhausted content revision channel={s}",
                .{pane.content_state.terminal.content_channel_id},
            );
            return;
        }
        _ = lifecycle.beginRetirement(.{
            .channel_id = pane.content_state.terminal.content_channel_id,
            .channel_generation = pane.content_state.terminal.content_channel_generation,
            .content_revision = pane.content_state.terminal.content_revision + 1,
            .control_socket = pane.content_state.terminal.content_control_socket,
        }) catch |retire_error| {
            std.log.err(
                "Polar Station could not stage Pane retirement channel={s} error={s}",
                .{ pane.content_state.terminal.content_channel_id, @errorName(retire_error) },
            );
        };
    }

    fn retireStaleTabs(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
        lifecycle: *content_lifecycle.Lifecycle,
    ) void {
        var index = self.tabs.items.len;
        while (index > 0) {
            index -= 1;
            const tab = self.tabs.items[index];
            if (tab.active and snapshot.tab(tab.tab_id) != null) continue;
            if (self.tabExists(tab.tab)) {
                tab.tab.getSplitTree().setTree(null);
                // Empty-tree notification may synchronously remove the page.
                if (self.tabExists(tab.tab)) {
                    const native = self.pageForTab(tab.tab).?;
                    native.view.closePage(native.page);
                }
            }
            self.removePaneBindingsForTab(tab.tab, false, false, lifecycle);
            if (tab.placeholder_surface) |surface| surface.unref();
            tab.tab.as(gobject.Object).unref();
            _ = self.tabs.orderedRemove(index);
        }
    }

    fn markTabsOmitted(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
    ) void {
        for (self.tabs.items) |*tab| {
            if (snapshot.tab(tab.tab_id) == null) tab.active = false;
        }
    }

    fn markPanesOmitted(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
    ) void {
        for (self.panes.items) |*pane| {
            const desired = snapshot.pane(pane.pane_id) orelse {
                pane.active = false;
                continue;
            };
            if (!std.mem.eql(u8, desired.tab.id, pane.tab_id) or
                !std.mem.eql(
                    u8,
                    desired.pane.attach_fingerprint,
                    pane.attach_fingerprint,
                ))
            {
                pane.active = false;
            }
        }
    }

    fn retireInactivePanes(
        self: *AppliedRenderState,
        lifecycle: *content_lifecycle.Lifecycle,
    ) void {
        var index = self.panes.items.len;
        while (index > 0) {
            index -= 1;
            const pane = self.panes.items[index];
            if (pane.active) continue;
            self.queuePaneRetirement(lifecycle, pane);
            if (self.surfaceExists(pane.tab, pane.surface)) {
                pane.surface.close();
            }
            pane.release();
            _ = self.panes.orderedRemove(index);
        }
    }

    fn verify(self: *AppliedRenderState) !void {
        if (!self.windowExists()) return error.WindowMissing;
        if (self.baseline_tab_count + self.activeTabCount() !=
            @as(usize, @intCast(self.window.getTabView().getNPages())) +
                @as(usize, @intCast(if (self.parked_tabs) |parked| parked.getNPages() else 0)))
        {
            return error.TabSetMismatch;
        }
        for (self.tabs.items) |tab| {
            if (!self.tabExists(tab.tab)) return error.TabMissing;
            if (!tab.active) continue;
            const layout = tab.layout;
            var tree_count: usize = 0;
            if (tab.tab.getSurfaceTree()) |tree| {
                var iterator = tree.iterator();
                while (iterator.next()) |_| tree_count += 1;
            }
            var binding_count: usize = 0;
            for (self.panes.items) |pane| {
                if (pane.active and pane.tab == tab.tab) {
                    binding_count += 1;
                }
            }
            const expected_binding_count = if (layout) |native|
                native.pane_count
            else
                0;
            const placeholder_count: usize =
                if (layout == null and tab.placeholder_surface != null) 1 else 0;
            if (tree_count != binding_count + placeholder_count or
                binding_count != expected_binding_count)
            {
                return error.PaneSetMismatch;
            }
        }
    }

    fn verifyDesired(
        self: *AppliedRenderState,
        snapshot: renderpkg.Snapshot,
    ) !void {
        if (!self.windowExists()) return error.WindowMissing;
        if (self.activeTabCount() != snapshot.tabs.len) {
            return error.TabSetMismatch;
        }
        for (snapshot.tabs) |desired| {
            const tab = self.findTab(desired.id) orelse return error.TabMissing;
            if (!self.tabExists(tab.tab)) return error.TabMissing;
            const desired_layout = try desiredNativeLayout(desired);
            if (!nativeLayoutsEqual(tab.layout, desired_layout)) {
                return error.LayoutMismatch;
            }
            var tree_count: usize = 0;
            if (tab.tab.getSurfaceTree()) |tree| {
                var iterator = tree.iterator();
                while (iterator.next()) |_| tree_count += 1;
            }
            const expected_tree_count: usize =
                if (desired.panes.len == 0) 1 else desired.panes.len;
            if (tree_count != expected_tree_count) {
                return error.PaneSetMismatch;
            }
            for (desired.panes) |pane| {
                const binding = self.findPane(pane.id) orelse
                    return error.PaneMissing;
                if (binding.isTerminal()) if (self.hooks.host_socket) |get| {
                    if (!std.mem.eql(u8, binding.backend_socket, get(self.hooks.context))) return error.PaneBindingMismatch;
                };
                if (binding.tab != tab.tab or
                    !std.mem.eql(
                        u8,
                        binding.attach_fingerprint,
                        pane.attach_fingerprint,
                    ))
                {
                    return error.PaneBindingMismatch;
                }
            }
        }
    }

    fn physicalTreeMatches(self: *AppliedRenderState, desired: renderpkg.Tab) bool {
        const tab = self.findTab(desired.id) orelse return false;
        if (!self.tabExists(tab.tab)) return false;
        const tree = tab.tab.getSurfaceTree() orelse return false;
        var count: usize = 0;
        var iterator = tree.iterator();
        while (iterator.next()) |_| count += 1;
        if (count != @max(desired.panes.len, 1)) return false;
        if (desired.panes.len == 0) {
            const placeholder = tab.placeholder_surface orelse return false;
            return self.surfaceExists(tab.tab, placeholder);
        }
        for (desired.panes) |pane| {
            const binding = self.findPane(pane.id) orelse return false;
            if (binding.tab != tab.tab or !self.surfaceExists(tab.tab, binding.surface)) return false;
        }
        return true;
    }

    fn closeLogicalTab(
        self: *AppliedRenderState,
        tab_id: []const u8,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        for (self.tabs.items, 0..) |tab, index| {
            if (!tab.active or !std.mem.eql(u8, tab.tab_id, tab_id)) continue;
            tab.tab.getSplitTree().setTree(null);
            if (self.tabExists(tab.tab)) {
                const native = self.pageForTab(tab.tab).?;
                native.view.closePage(native.page);
            }
            self.removePaneBindingsForTab(tab.tab, true, true, lifecycle);
            if (tab.placeholder_surface) |surface| surface.unref();
            tab.tab.as(gobject.Object).unref();
            _ = self.tabs.orderedRemove(index);
            self.reactivateTab(tab_id);
            return;
        }
        return error.UnknownTab;
    }

    fn closeLogicalPane(
        self: *AppliedRenderState,
        pane_id: []const u8,
        lifecycle: *content_lifecycle.Lifecycle,
    ) !void {
        for (self.panes.items, 0..) |pane, index| {
            if (!pane.active or !std.mem.eql(u8, pane.pane_id, pane_id)) continue;
            self.queuePaneRetirement(lifecycle, pane);
            pane.surface.close();
            pane.release();
            _ = self.panes.orderedRemove(index);
            self.reactivatePane(pane_id);
            return;
        }
        return error.UnknownPane;
    }

    fn removePaneBindingsForTab(
        self: *AppliedRenderState,
        tab: *Tab,
        active_only: bool,
        reactivate: bool,
        lifecycle: *content_lifecycle.Lifecycle,
    ) void {
        var index = self.panes.items.len;
        while (index > 0) {
            index -= 1;
            const pane = self.panes.items[index];
            if (pane.tab != tab) continue;
            if (active_only and !pane.active) continue;
            const pane_id = pane.pane_id;
            self.queuePaneRetirement(lifecycle, pane);
            pane.release();
            _ = self.panes.orderedRemove(index);
            if (reactivate) self.reactivatePane(pane_id);
        }
    }

    fn reactivateTab(self: *AppliedRenderState, tab_id: []const u8) void {
        var index = self.tabs.items.len;
        while (index > 0) {
            index -= 1;
            if (std.mem.eql(u8, self.tabs.items[index].tab_id, tab_id)) {
                self.tabs.items[index].active = true;
                return;
            }
        }
    }

    fn reactivatePane(self: *AppliedRenderState, pane_id: []const u8) void {
        var index = self.panes.items.len;
        while (index > 0) {
            index -= 1;
            if (std.mem.eql(u8, self.panes.items[index].pane_id, pane_id)) {
                self.panes.items[index].active = true;
                return;
            }
        }
    }

    fn activeTabCount(self: *const AppliedRenderState) usize {
        var count: usize = 0;
        for (self.tabs.items) |tab| if (tab.active) {
            count += 1;
        };
        return count;
    }

    fn findTab(self: *AppliedRenderState, tab_id: []const u8) ?*TabBinding {
        for (self.tabs.items) |*tab| {
            if (tab.active and std.mem.eql(u8, tab.tab_id, tab_id)) return tab;
        }
        return null;
    }

    /// Returns the logical Tab represented by Ghostty's current selected page.
    /// Ctrl+Shift+Left/Right is a native Ghostty action and therefore does not
    /// update the Rust projection's selected_tab_id. Focus arrows must follow
    /// this native page first, falling back to the projection only while the
    /// TabView has no selected managed page yet during startup.
    fn activeNativeTabId(self: *const AppliedRenderState) ?[]const u8 {
        if (!self.windowExists()) return null;
        const page = self.window.getTabView().getSelectedPage() orelse return null;
        const selected_tab = gobject.ext.cast(Tab, page.getChild()) orelse return null;
        for (self.tabs.items) |binding| {
            if (binding.active and binding.tab == selected_tab) {
                return binding.tab_id;
            }
        }
        return null;
    }

    fn findPane(self: *AppliedRenderState, pane_id: []const u8) ?*PaneBinding {
        for (self.panes.items) |*pane| {
            if (pane.active and std.mem.eql(u8, pane.pane_id, pane_id)) return pane;
        }
        return null;
    }

    fn findActivePaneIndex(
        self: *AppliedRenderState,
        pane_id: []const u8,
    ) ?usize {
        var index = self.panes.items.len;
        while (index > 0) {
            index -= 1;
            const pane = self.panes.items[index];
            if (pane.active and std.mem.eql(u8, pane.pane_id, pane_id)) {
                return index;
            }
        }
        return null;
    }

    fn findPaneIncludingInactive(
        self: *AppliedRenderState,
        pane_id: []const u8,
    ) ?*PaneBinding {
        var index = self.panes.items.len;
        while (index > 0) {
            index -= 1;
            if (std.mem.eql(u8, self.panes.items[index].pane_id, pane_id)) {
                return &self.panes.items[index];
            }
        }
        return null;
    }

    fn deactivateTabID(
        self: *AppliedRenderState,
        tab_id: []const u8,
    ) void {
        for (self.tabs.items) |*tab| {
            if (std.mem.eql(u8, tab.tab_id, tab_id)) tab.active = false;
        }
    }

    fn deactivatePaneID(
        self: *AppliedRenderState,
        pane_id: []const u8,
    ) void {
        for (self.panes.items) |*pane| {
            if (std.mem.eql(u8, pane.pane_id, pane_id)) pane.active = false;
        }
    }

    fn windowExists(self: *const AppliedRenderState) bool {
        if (!self.window_lifetime.alive) return false;
        const list = @as(?*glib.List, self.app.as(gtk.Application).getWindows());
        var current: ?*glib.List = list;
        while (current) |node| : (current = node.f_next) {
            const data = node.f_data orelse continue;
            if (@intFromPtr(data) != @intFromPtr(self.window)) continue;
            const gtk_window = self.window.as(gtk.Window);
            return gtk_window.as(gtk.Widget).getVisible() != 0 and
                gtk_window.as(gtk.Widget).getMapped() != 0 and
                gtk_window.as(gtk.Native).getSurface() != null;
        }
        return false;
    }

    const NativePage = struct { view: *adw.TabView, page: *adw.TabPage };

    fn pageForTab(self: *AppliedRenderState, expected: *Tab) ?NativePage {
        for ([_]?*adw.TabView{ self.window.getTabView(), self.parked_tabs }) |candidate| {
            const view = candidate orelse continue;
            const count: usize = @intCast(view.getNPages());
            for (0..count) |index| {
                const page = view.getNthPage(@intCast(index));
                if (page.getChild() == expected.as(gtk.Widget)) return .{ .view = view, .page = page };
            }
        }
        return null;
    }

    fn tabExists(self: *AppliedRenderState, expected: *Tab) bool {
        return self.pageForTab(expected) != null;
    }

    fn findTabByPointer(self: *AppliedRenderState, expected: *Tab) ?*TabBinding {
        for (self.tabs.items) |*tab| if (tab.tab == expected) return tab;
        return null;
    }

    fn surfaceExists(
        self: *AppliedRenderState,
        tab: *Tab,
        expected: *Surface,
    ) bool {
        _ = self;
        const tree = tab.getSurfaceTree() orelse return false;
        var iterator = tree.iterator();
        while (iterator.next()) |entry| {
            if (entry.view == expected) return true;
        }
        return false;
    }
};

const TerminalLaunch = struct {
    channel_id: []const u8,
    channel_generation: u64,
    terminal_config: [:0]const u8,
};

fn physicalId(allocator: std.mem.Allocator, prefix: []const u8, ptr: anytype) ![]u8 {
    return std.fmt.allocPrint(allocator, "{s}-{x}", .{ prefix, @intFromPtr(ptr) });
}

fn ratioValue(ratio: native_layout.Ratio) f32 {
    return @as(f32, @floatFromInt(ratio.numerator)) /
        @as(f32, @floatFromInt(ratio.denominator));
}

fn hasHiddenPane(snapshot: renderpkg.Snapshot) bool {
    for (snapshot.tabs) |tab| for (tab.panes) |pane| {
        if (pane.hidden) return true;
    };
    return false;
}

fn hasSharedTerminal(snapshot: renderpkg.Snapshot) bool {
    for (snapshot.tabs) |tab| for (tab.panes) |pane| {
        if (renderpkg.canShareTerminal(snapshot, pane)) return true;
    };
    return false;
}

fn desiredNativeLayout(tab: renderpkg.Tab) !?native_layout.Layout {
    if (tab.panes.len == 0) return null;
    var pane_ids: [9][]const u8 = undefined;
    if (tab.visual_pane_ids.len == tab.panes.len) {
        for (tab.visual_pane_ids, 0..) |pane_id, index| {
            pane_ids[index] = pane_id;
        }
    } else {
        for (tab.panes, 0..) |pane, index| pane_ids[index] = pane.id;
    }
    const mode: native_layout.Mode = switch (tab.display_mode) {
        .monitor => .monitor,
        .focus => .focus,
    };
    return @as(
        ?native_layout.Layout,
        try native_layout.layout(
            pane_ids[0..tab.panes.len],
            mode,
            if (mode == .focus) tab.focused_pane_id else null,
        ),
    );
}

fn cloneNativeLayout(
    allocator: std.mem.Allocator,
    source: native_layout.Layout,
) !native_layout.Layout {
    var pane_ids: [9][]const u8 = undefined;
    for (source.visualPaneIds(), 0..) |pane_id, index| {
        pane_ids[index] = try allocator.dupe(u8, pane_id);
    }
    return native_layout.layout(
        pane_ids[0..source.pane_count],
        source.mode,
        if (source.mode == .focus) pane_ids[0] else null,
    );
}

fn nativeLayoutsEqual(
    left: ?native_layout.Layout,
    right: ?native_layout.Layout,
) bool {
    if (left == null or right == null) return left == null and right == null;
    if (left.?.mode != right.?.mode or left.?.pane_count != right.?.pane_count) {
        return false;
    }
    for (left.?.visualPaneIds(), right.?.visualPaneIds()) |left_id, right_id| {
        if (!std.mem.eql(u8, left_id, right_id)) return false;
    }
    return std.mem.eql(
        usize,
        left.?.columnPopulations(),
        right.?.columnPopulations(),
    );
}








fn makeTerminalLaunch(allocator: std.mem.Allocator, lifecycle: *content_lifecycle.Lifecycle, workspace_name: []const u8, identity: controller_model.SessionIdentity, source: ?@import("portable_content.zig").Source) !TerminalLaunch {
        const channel = try lifecycle.allocateChannel(allocator);
        const json = try std.json.Stringify.valueAlloc(allocator, .{
            .binding = .{
                .execution_target = identity.execution_target_id,
                .tmux_session_id = identity.tmux_session_id,
                .source = source,
            },
            .size = .{ .columns = @as(u16, 80), .rows = @as(u16, 24) },
            .workspace_name = workspace_name,
            .channel = .{ .id = channel.channel_id, .generation = channel.channel_generation },
        }, .{});
        return .{
            .terminal_config = try allocator.dupeSentinel(u8, json, 0),
            .channel_id = channel.channel_id,
            .channel_generation = channel.channel_generation,
        };
}
