//! One process-wide native GTK Resources editor.

const global = @import("../../../global.zig");

const auxiliary = @import("auxiliary_window.zig");
const std = @import("std");
const adw = @import("adw");
const gio = @import("gio");
const glib = @import("glib");
const gobject = @import("gobject");
const gtk = @import("gtk");
const file_launcher = @import("native_file_launcher.zig");
const Application = @import("../class/application.zig").Application;
const resource = @import("resources.zig");

pub const Action = union(enum) {
    apply: resource.Catalog,
    restart: []const u8,
    open_mirror: []const u8,
    get_log: []const u8,
    reload,
    cancel_file_open,
    toggle_file_browser: *gtk.Window,
};

pub const ActionFn = *const fn (?*anyopaque, Action) void;

const CommonRow = struct {
    id: []u8,
    root: *gtk.Box,
    enabled: *gtk.ToggleButton,
    name: *gtk.Entry,
    target: *gtk.ComboBoxText,
};

const FileRow = struct {
    owner: *Panel,
    common: CommonRow,
    remote_error: *gtk.Label,
    local_error: *gtk.Label,
    remote_path: *gtk.Entry,
    local_path: *gtk.Entry,
};

const PortRow = struct {
    owner: *Panel,
    common: CommonRow,
    bind_address: *gtk.Entry,
    allow_non_loopback: *gtk.ToggleButton,
    local_start: *gtk.SpinButton,
    local_end: *gtk.SpinButton,
    remote_host: *gtk.Entry,
    remote_start: *gtk.SpinButton,
    remote_range: *gtk.Label,
};

const AndroidRow = struct {
    owner: *Panel,
    common: CommonRow,
    bind_address: *gtk.Entry,
    allow_non_loopback: *gtk.ToggleButton,
    local_port: *gtk.SpinButton,
    remote_host: *gtk.Entry,
    remote_port: *gtk.SpinButton,
    scrcpy_arguments: *gtk.TextView,
};

pub const Panel = struct {
    allocator: std.mem.Allocator,
    app: *Application,
    action_fn: ActionFn,
    action_context: ?*anyopaque,
    page_footer: ?*gtk.Box = null,
    editor_root: ?*gtk.Widget = null,
    log_window: ?*adw.Window = null,
    log_body: ?*gtk.Box = null,
    body: ?*gtk.Box = null,
    navigation: ?*gtk.Box = null,
    directory_rows: ?*gtk.Box = null,
    directory_key: ?u64 = null,
    directory_add: ?*gtk.Button = null,
    filter_buttons: [4]*gtk.Button = undefined,
    state_label: ?*gtk.Label = null,
    conflict_label: ?*gtk.Label = null,
    reload_button: ?*gtk.Button = null,
    apply_button: ?*gtk.Button = null,
    form_key: ?u64 = null,
    navigation_key: ?u64 = null,
    selected: ?[]u8 = null,
    editor: @import("resource_editor.zig").Adapter = .{},
    projection_fn: ?*const fn (?*anyopaque) ?*const resource.Projection = null,
    leave_dialog: ?*adw.MessageDialog = null,
    backend_available: bool = false,
    can_apply: bool = false,
    rendering: bool = false,
    files: std.ArrayList(*FileRow) = .empty,
    ports: std.ArrayList(*PortRow) = .empty,
    android: std.ArrayList(*AndroidRow) = .empty,

    pub fn init(
        allocator: std.mem.Allocator,
        app: *Application,
        action_fn: ActionFn,
        action_context: ?*anyopaque,
    ) Panel {
        return .{
            .allocator = allocator,
            .app = app,
            .action_fn = action_fn,
            .action_context = action_context,
        };
    }

    pub fn deinit(self: *Panel) void {
        self.editor.deinit();
        if (self.selected) |id| self.allocator.free(id);
        file_launcher.cancel(.resources);

        if (self.log_window) |window| auxiliary.destroy(window);
        self.clearRows();
        if (self.editor_root) |root| root.as(gobject.Object).unref();
        self.files.deinit(self.allocator);
        self.ports.deinit(self.allocator);
        self.android.deinit(self.allocator);
        self.* = undefined;
    }

    pub fn embed(self: *Panel, projection: ?*const resource.Projection, selected: []const u8) ?auxiliary.ContentLease {
        self.ensureContent();
        if (projection) |value| self.render(value, false);
        if (selected.len > 0 and !equal(selected, self.selected orelse "")) self.editorAction(.{ .type = "open", .id = selected }, true);
        return auxiliary.ContentLease.borrow(self.editor_root.?);
    }

    /// Prepare the original mapping draft; the caller presents its Settings route.
    pub fn prefillFile(self: *Panel, target: []const u8, remote: []const u8, source: []const u8, request_id: []const u8) ?[]u8 {
        self.ensureContent();
        if (self.projection_fn) |projection| if (projection(self.action_context)) |value| self.render(value, false);
        var result = self.editor.dispatch(self.allocator, .{ .type = "prefill", .prefill = .{ .execution_target_id = target, .remote_directory = remote, .source_path = source, .request_id = request_id } }) orelse return null;
        defer result.deinit();
        self.renderEditor(result.value, true);
        return if (result.value.view.selected) |id| self.allocator.dupe(u8, id) catch null else null;
    }
    pub fn setBackendAvailable(self: *Panel, available: bool) void {
        if (self.backend_available == available) return;
        self.backend_available = available;
        if (self.editor_root == null) return;
        self.editorAction(.{ .type = "refresh_view" }, false);
    }

    pub fn render(self: *Panel, projection: *const resource.Projection, _: bool) void {
        self.ensureContent();
        var result = self.editor.dispatch(self.allocator, .{ .type = "observe", .projection = projection }) orelse return;
        defer result.deinit();
        setLabel(self.allocator, self.state_label.?, projection.aggregate_message) catch {};
        self.renderEditor(result.value, false);
    }
    fn renderEditor(self: *Panel, output: @import("resource_editor.zig").Output, rebuild: bool) void {
        const view = output.view;
        const issue = view.message orelse view.validation;
        self.conflict_label.?.as(gtk.Widget).setVisible(@intFromBool(issue != null));
        if (issue) |message| setLabel(self.allocator, self.conflict_label.?, message) catch {};
        self.can_apply = view.can_apply;
        self.page_footer.?.as(gtk.Widget).setVisible(@intFromBool(view.dirty));
        self.applyBackendAvailability();
        if (!equal(self.selected orelse "", view.selected orelse "")) {
            const next = if (view.selected) |id| self.allocator.dupe(u8, id) catch return else null;
            if (self.selected) |old| self.allocator.free(old);
            self.selected = next;
        }
        const projection = if (self.projection_fn) |get| get(self.action_context) else null;
        const entry_value = if (projection) |current| current.entry(view.selected orelse "") else null;
        const can_add = self.backend_available and view.loaded and if (projection) |current| current.available_target_ids.len > 0 else false;
        // Runtime updates can repaint a detail without replacing the focused entry.
        const directory_key = if (equal(view.page, "directory")) self.fingerprint(.{
            view.groups, if (view.groups.len == 0) view.filter else null, can_add, self.backend_available,
        }) catch return else null;
        const key = self.fingerprint(.{ view.page, view.loaded, view.filter, directory_key, if (equal(view.page, "detail")) view.detail else null, view.source_path, entry_value, can_add, self.backend_available }) catch return;
        if (self.navigation_key != key) {
            self.navigation_key = key;
            self.drawPage(view, entry_value, can_add, directory_key) catch return;
        }
        if (equal(view.page, "edit")) {
            const form_key = std.hash.Wyhash.hash(view.catalog.revision, view.selected orelse "");
            if (self.form_key != form_key or rebuild) {
                self.rendering = true;
                defer self.rendering = false;
                clearBox(self.body.?);
                self.clearRows();
                self.buildForm(view) catch return;
                self.form_key = form_key;
            }
            for (self.files.items) |row| {
                inline for (.{ "remote_path", "local_path" }, .{ row.remote_error, row.local_error }) |field, w| {
                    const matches = if (view.path_problem) |error_field| equal(error_field[0], field) else false;
                    w.as(gtk.Widget).setVisible(@intFromBool(matches));
                    if (matches) setLabel(self.allocator, w, view.path_problem.?[1]) catch {};
                }
            }
        } else if (self.form_key != null) {
            self.rendering = true;
            clearBox(self.body.?);
            self.clearRows();
            self.rendering = false;
            self.form_key = null;
        }
        if (view.confirmation != null and self.leave_dialog == null) {
            const title = self.allocator.dupeSentinel(u8, view.confirmation_title, 0) catch return;
            defer self.allocator.free(title);
            const dialog = adw.MessageDialog.new(auxiliary.contentParent(self.app, self.editor_root.?), title, null);
            inline for (.{ "discard", "keep_editing" }, .{ view.discard_label, view.keep_label }) |id, label_text| {
                const value = self.allocator.dupeSentinel(u8, label_text, 0) catch return;
                defer self.allocator.free(value);
                dialog.addResponse(id, value);
            }
            dialog.setResponseAppearance("discard", .destructive);
            dialog.setDefaultResponse("keep_editing");
            dialog.setCloseResponse("keep_editing");
            _ = adw.MessageDialog.signals.response.connect(dialog, *Panel, leaveResponse, self, .{});
            self.leave_dialog = dialog;
            dialog.as(gtk.Window).present();
        }
        for (output.effects) |effect| {
            if (std.mem.eql(u8, effect.type, "apply")) {
                if (effect.catalog) |catalog| self.action_fn(self.action_context, .{ .apply = catalog });
            } else if (std.mem.eql(u8, effect.type, "reload")) self.action_fn(self.action_context, .reload) else if (std.mem.eql(u8, effect.type, "close")) {
                self.action_fn(self.action_context, .cancel_file_open);
                auxiliary.closeContent(self.editor_root.?);
            }
        }
    }
    fn leaveResponse(dialog: *adw.MessageDialog, response: [*:0]const u8, self: *Panel) callconv(.c) void {
        self.leave_dialog = null;
        dialog.as(gtk.Window).destroy();
        self.editorAction(.{ .type = std.mem.span(response) }, true);
    }
    fn editorAction(self: *Panel, input: anytype, rebuild: bool) void {
        self.ensureContent();
        var result = self.editor.dispatch(self.allocator, input) orelse return;
        defer result.deinit();
        self.renderEditor(result.value, rebuild);
    }
    pub fn showError(self: *Panel, message: []const u8) void {
        self.editorAction(.{ .type = "failed", .message = message }, false);
    }

    pub fn showLog(self: *Panel, tail: *const resource.LogTail) void {
        if (self.log_window == null) {
            const window = auxiliary.create(self.app);
            window.as(gtk.Window).setTitle("Resource Log");
            window.as(gtk.Window).setIconName("com.polarealm.PolarStation");
            window.as(gtk.Window).setDefaultSize(640, 380);
            window.as(gtk.Window).setHideOnClose(1);
            const root = gtk.Box.new(.vertical, 8);
            setMargins(root.as(gtk.Widget), 16);
            root.append(label("Resource Log", "title-2").as(gtk.Widget));
            const scroll = gtk.ScrolledWindow.new();
            scroll.as(gtk.Widget).setVexpand(1);
            const body = gtk.Box.new(.vertical, 5);
            scroll.setChild(body.as(gtk.Widget));
            root.append(scroll.as(gtk.Widget));
            const toolbar = adw.ToolbarView.new();
            toolbar.addTopBar(adw.HeaderBar.new().as(gtk.Widget));
            toolbar.setContent(root.as(gtk.Widget));
            window.setContent(toolbar.as(gtk.Widget));
            self.log_window = window;
            self.log_body = body;
        }
        clearBox(self.log_body.?);
        for (tail.events) |event| {
            const line = std.fmt.allocPrint(
                self.allocator,
                "{s}  {s}",
                .{ event.level, event.message },
            ) catch continue;
            defer self.allocator.free(line);
            const owned = self.allocator.dupeSentinel(u8, line, 0) catch continue;
            defer self.allocator.free(owned);
            self.log_body.?.append(label(owned, "monospace").as(gtk.Widget));
        }
        auxiliary.present(self.app, self.log_window.?);
    }

    fn ensureContent(self: *Panel) void {
        if (self.editor_root != null) return;
        const root = gtk.Box.new(.vertical, 0);
        _ = root.as(gobject.Object).refSink();
        self.editor_root = root.as(gtk.Widget);
        const navigation = gtk.Box.new(.vertical, 9);
        const body = gtk.Box.new(.vertical, 8);
        const content = gtk.Box.new(.vertical, 10);
        setMargins(content.as(gtk.Widget), 12);
        content.append(navigation.as(gtk.Widget));
        content.append(body.as(gtk.Widget));
        const scroll = gtk.ScrolledWindow.new();
        scroll.setPolicy(.never, .automatic);
        scroll.as(gtk.Widget).setVexpand(1);
        scroll.setChild(content.as(gtk.Widget));
        const state = label("Loading Resources…", "caption");
        const conflict = label("", "warning");
        conflict.as(gtk.Widget).setVisible(0);
        const footer = gtk.Box.new(.horizontal, 6);
        setMargins(footer.as(gtk.Widget), 8);
        const note = label("Unapplied changes", "caption");
        note.as(gtk.Widget).setHexpand(1);
        footer.append(note.as(gtk.Widget));
        const reload = gtk.Button.newWithLabel("Discard…");
        const apply = gtk.Button.newWithLabel("Apply");
        apply.as(gtk.Widget).addCssClass("suggested-action");
        footer.append(reload.as(gtk.Widget));
        footer.append(apply.as(gtk.Widget));
        footer.as(gtk.Widget).setVisible(0);
        root.append(state.as(gtk.Widget));
        const browse = gtk.Button.newWithLabel("File Browser");
        browse.as(gtk.Widget).setHalign(.start);
        browse.as(gtk.Widget).setTooltipText("Ctrl+Shift+F");
        browse.as(gtk.Widget).setFocusOnClick(0);
        connect(browse, Panel, browseClicked, self);
        root.append(browse.as(gtk.Widget));
        root.append(scroll.as(gtk.Widget));
        root.append(conflict.as(gtk.Widget));
        root.append(footer.as(gtk.Widget));
        connect(reload, Panel, reloadClicked, self);
        connect(apply, Panel, applyClicked, self);
        self.body = body;
        self.navigation = navigation;
        self.state_label = state;
        self.conflict_label = conflict;
        self.reload_button = reload;
        self.apply_button = apply;
        self.page_footer = footer;
        self.applyBackendAvailability();
    }

    fn applyBackendAvailability(self: *Panel) void {
        self.apply_button.?.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and self.can_apply));
        self.state_label.?.as(gtk.Widget).setVisible(@intFromBool(!self.backend_available));
        if (!self.backend_available) setLabel(self.allocator, self.state_label.?, "Host disconnected. Your changes are kept.") catch {};
    }

    fn control(self: *Panel, box: *gtk.Box, title: [*:0]const u8, key: []const u8, comptime callback: *const fn (*gtk.Button, *Panel) callconv(.c) void) !*gtk.Button {
        const button = gtk.Button.newWithLabel(title);
        const name = try self.allocator.dupeSentinel(u8, key, 0);
        defer self.allocator.free(name);
        button.as(gtk.Widget).setName(name);
        box.append(button.as(gtk.Widget));
        connect(button, Panel, callback, self);
        return button;
    }
    fn routeClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        self.editorAction(.{ .type = std.mem.span(button.as(gtk.Widget).getName()) }, true);
    }
    fn filterClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        const kind = std.mem.span(button.as(gtk.Widget).getName());
        self.editorAction(.{ .type = "filter", .kind = if (equal(kind, "all")) @as(?[]const u8, null) else kind }, false);
    }
    fn openClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        self.editorAction(.{ .type = "open", .id = std.mem.span(button.as(gtk.Widget).getName()) }, true);
    }
    fn runtimeClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        if (!self.backend_available) return;
        const id = self.selected orelse return;
        const key = std.mem.span(button.as(gtk.Widget).getName());
        const get = self.projection_fn orelse return;
        const current = get(self.action_context) orelse return;
        const e = current.entry(id) orelse return;
        if (equal(key, "log") and e.can_open_log) self.action_fn(self.action_context, .{ .get_log = id });
        if (equal(key, "restart") and e.status.can_restart) self.action_fn(self.action_context, .{ .restart = id });
        if (equal(key, "mirror") and e.status.can_open_mirror) self.action_fn(self.action_context, .{ .open_mirror = id });
        if (equal(key, "folder") and e.can_reveal_local_path) {
            const parent = auxiliary.contentParent(self.app, self.editor_root.?) orelse return;
            for (current.catalog.file_mappings) |m| if (equal(m.id, id)) {
                openLocalPath(self.allocator, parent, m.local_path, false, .resources, id, self, resourceLaunchFinished) catch self.showError("Could not open the folder.");
                break;
            };
        }
    }
    fn fingerprint(self: *Panel, value: anytype) !u64 {
        const bytes = try std.json.Stringify.valueAlloc(self.allocator, value, .{});
        defer self.allocator.free(bytes);
        return std.hash.Wyhash.hash(0, bytes);
    }
    fn drawPage(self: *Panel, view: @import("resource_editor.zig").View, projected: ?*const resource.Entry, can_add: bool, directory_key: ?u64) !void {
        const nav = self.navigation.?;
        if (!view.loaded or !equal(view.page, "directory") or self.directory_rows == null) {
            self.directory_rows = null;
            self.directory_key = null;
            self.directory_add = null;
            clearBox(nav);
        }
        if (!view.loaded) {
            try self.caption(nav, "Loading resources…", "caption");
            return;
        }
        if (equal(view.page, "directory")) {
            if (self.directory_rows == null) {
                const head = gtk.Box.new(.horizontal, 6);
                const heading = label("Resources", "title-3");
                heading.as(gtk.Widget).setHexpand(1);
                head.append(heading.as(gtk.Widget));
                nav.append(head.as(gtk.Widget));
                const add = gtk.Button.newFromIconName("list-add-symbolic");
                add.as(gtk.Widget).setName("choose_type");
                connect(add, Panel, routeClicked, self);
                head.append(add.as(gtk.Widget));
                describeIconButton(add.as(gtk.Widget), "Add resource");
                self.directory_add = add;
                const filters = gtk.Box.new(.horizontal, 0);
                filters.as(gtk.Widget).addCssClass("linked");
                inline for (.{ "All", "Files", "Ports", "Android" }, .{ "all", "file_mapping", "port_forward", "android_mirror" }, 0..) |title, kind, index| {
                    self.filter_buttons[index] = try self.control(filters, title, kind, filterClicked);
                }
                nav.append(filters.as(gtk.Widget));
                const rows = gtk.Box.new(.vertical, 8);
                nav.append(rows.as(gtk.Widget));
                self.directory_rows = rows;
            }
            self.directory_add.?.as(gtk.Widget).setSensitive(@intFromBool(can_add));
            for (self.filter_buttons) |button| {
                const selected = equal(view.filter orelse "all", std.mem.span(button.as(gtk.Widget).getName()));
                if (selected) button.as(gtk.Widget).addCssClass("suggested-action") else button.as(gtk.Widget).removeCssClass("suggested-action");
            }
            // An unchanged list keeps its focused row and any queued native activation.
            if (self.directory_key == directory_key) return;
            self.directory_key = directory_key;
            const rows = self.directory_rows.?;
            clearBox(rows);
            if (!can_add and self.backend_available) try self.caption(rows, "Add an SSH host in Connections to create resources.", "caption");
            if (view.groups.len == 0) try self.caption(rows, if (view.filter == null) "No resources yet" else "No matching resources", "heading");
            for (view.groups) |group| {
                try self.caption(rows, group.host, "heading");
                for (group.items) |item| {
                    const b = gtk.Button.new();
                    const id = try self.allocator.dupeSentinel(u8, item.id, 0);
                    defer self.allocator.free(id);
                    b.as(gtk.Widget).setName(id);
                    const card = gtk.Box.new(.vertical, 2);
                    const title = label("", "heading");
                    try setLabel(self.allocator, title, item.name);
                    card.append(title.as(gtk.Widget));
                    try self.caption(card, item.summary, "caption");
                    try self.statusLine(card, item);
                    const line = gtk.Box.new(.horizontal, 8);
                    const kind_icon = gtk.Image.newFromIconName(if (equal(item.kind, "file_mapping")) "folder-symbolic" else if (equal(item.kind, "port_forward")) "network-wired-symbolic" else "phone-symbolic");
                    line.append(kind_icon.as(gtk.Widget));
                    card.as(gtk.Widget).setHexpand(1);
                    line.append(card.as(gtk.Widget));
                    line.append(gtk.Image.newFromIconName("go-next-symbolic").as(gtk.Widget));
                    b.setChild(line.as(gtk.Widget));
                    b.as(gtk.Accessible).updateRelation(.labelled_by, title.as(gtk.Accessible), @as(?*anyopaque, null), @as(c_int, -1));
                    rows.append(b.as(gtk.Widget));
                    connect(b, Panel, openClicked, self);
                }
            }
            return;
        }
        _ = try self.control(nav, if (equal(view.page, "edit")) "‹ Resource" else "‹ Resources", "back", routeClicked);
        if (equal(view.page, "add")) {
            try self.caption(nav, "Add resource", "title-3");
            _ = try self.control(nav, "Add File Mapping", "file_mapping", addFileClicked);
            _ = try self.control(nav, "Add Port Forward", "port_forward", addPortClicked);
            _ = try self.control(nav, "Add Android Mirror", "android_mirror", addAndroidClicked);
            return;
        }
        if (equal(view.page, "edit")) {
            if (view.source_path) |source| {
                try self.caption(nav, "File to open after Apply", "heading");
                try self.caption(nav, source, "caption");
            }
            return;
        }
        const item = view.detail orelse return;
        const detail_head = gtk.Box.new(.horizontal, 6);
        const name = label("", "title-3");
        try setLabel(self.allocator, name, item.name);
        name.as(gtk.Widget).setHexpand(1);
        detail_head.append(name.as(gtk.Widget));
        nav.append(detail_head.as(gtk.Widget));
        try self.statusLine(nav, item);
        if (projected) |e| if (!equal(e.status.message, item.status)) try self.caption(nav, e.status.message, "caption");
        for (item.fields) |field| {
            try self.caption(nav, field[0], "caption");
            try self.caption(nav, field[1], "body");
        }
        if (equal(item.kind, "file_mapping") or equal(item.kind, "android_mirror")) {
            const file = equal(item.kind, "file_mapping");
            const b = try self.control(nav, if (file) "Open in Files" else "Open mirror", if (file) "folder" else "mirror", runtimeClicked);
            b.as(gtk.Widget).addCssClass("suggested-action");
            b.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and if (projected) |e| (if (file) e.can_reveal_local_path else e.status.can_open_mirror) else false));
        }
        _ = try self.control(nav, if (equal(item.kind, "file_mapping")) "Edit mapping" else if (equal(item.kind, "port_forward")) "Edit port forward" else "Edit Android mirror", "edit", routeClicked);
        const log = try self.control(nav, "View log", "log", runtimeClicked);
        log.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and if (projected) |e| e.can_open_log else false));
        const more = gtk.MenuButton.new();
        more.setIconName("view-more-symbolic");
        describeIconButton(more.as(gtk.Widget), "Resource actions");
        const menu = gtk.Popover.new();
        const actions = gtk.Box.new(.vertical, 4);
        const restart = try self.control(actions, "Restart", "restart", runtimeClicked);
        restart.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and if (projected) |e| e.status.can_restart else false));
        _ = try self.control(actions, "Remove resource…", "request_remove", routeClicked);
        menu.setChild(actions.as(gtk.Widget));
        more.setPopover(menu);
        detail_head.append(more.as(gtk.Widget));
    }
    fn statusLine(self: *Panel, parent: *gtk.Box, item: @import("resource_editor.zig").Item) !void {
        const row = gtk.Box.new(.horizontal, 5);
        const icon_name: [*:0]const u8 = if (item.runtime_state) |state| switch (state) {
            .running => "emblem-ok-symbolic",
            .needs_attention => "dialog-warning-symbolic",
            .recovering, .waiting_for_ssh, .starting, .stopping => "alarm-symbolic",
            .disabled, .stopped => "media-playback-stop-symbolic",
        } else "document-edit-symbolic";
        const icon = gtk.Image.newFromIconName(icon_name);
        icon.setPixelSize(13);
        if (item.runtime_state) |state| switch (state) {
            .running => icon.as(gtk.Widget).addCssClass("success"),
            .needs_attention => icon.as(gtk.Widget).addCssClass("error"),
            .recovering, .waiting_for_ssh => icon.as(gtk.Widget).addCssClass("warning"),
            else => {},
        };
        row.append(icon.as(gtk.Widget));
        try self.caption(row, item.status, "caption");
        parent.append(row.as(gtk.Widget));
    }
    fn caption(self: *Panel, box: *gtk.Box, value: []const u8, css: [*:0]const u8) !void {
        const w = label("", css);
        w.setWrap(1);
        w.setWrapMode(.word_char);
        try setLabel(self.allocator, w, value);
        box.append(w.as(gtk.Widget));
    }
    fn buildForm(self: *Panel, view: @import("resource_editor.zig").View) !void {
        const id = view.selected orelse return;
        for (view.catalog.file_mappings) |value| if (equal(id, value.id)) {
            const row = try self.createFileRow(value);
            self.body.?.append(row.common.root.as(gtk.Widget));
            return;
        };
        for (view.catalog.port_forwards) |value| if (equal(id, value.id)) {
            const row = try self.createPortRow(value);
            self.body.?.append(row.common.root.as(gtk.Widget));
            return;
        };
        for (view.catalog.android_mirrors) |value| if (equal(id, value.id)) {
            const row = try self.createAndroidRow(value);
            self.body.?.append(row.common.root.as(gtk.Widget));
            return;
        };
    }

    fn createCommon(
        self: *Panel,
        id: []const u8,
        name_value: []const u8,
        enabled_value: bool,
        target_value: []const u8,
    ) !CommonRow {
        const root = gtk.Box.new(.vertical, 6);
        root.as(gtk.Widget).addCssClass("card");
        setMargins(root.as(gtk.Widget), 8);
        const enabled = toggle("Enabled", enabled_value);
        const name = try entry(self.allocator, name_value);
        root.append(label("Name", "caption").as(gtk.Widget));
        root.append(name.as(gtk.Widget));
        root.append(enabled.as(gtk.Widget));
        const target = gtk.ComboBoxText.new();
        if (self.projection_fn) |get| if (get(self.action_context)) |projection| {
            for (projection.available_target_ids) |item| {
                const value = try self.allocator.dupeSentinel(u8, item, 0);
                defer self.allocator.free(value);
                target.append(value, value);
            }
        };
        const selected = try self.allocator.dupeSentinel(u8, target_value, 0);
        defer self.allocator.free(selected);
        if (target.as(gtk.ComboBox).setActiveId(selected) == 0 and selected.len > 0) {
            target.append(selected, selected);
            _ = target.as(gtk.ComboBox).setActiveId(selected);
        }
        root.append(label("SSH host", "caption").as(gtk.Widget));
        root.append(target.as(gtk.Widget));
        _ = gtk.ComboBox.signals.changed.connect(target.as(gtk.ComboBox), *Panel, targetChanged, self, .{});
        self.watchEntry(name);
        self.watchToggle(enabled);
        return .{
            .id = try self.allocator.dupe(u8, id),
            .root = root,
            .enabled = enabled,
            .name = name,
            .target = target,
        };
    }

    fn createFileRow(
        self: *Panel,
        value: resource.FileMapping,
    ) !*FileRow {
        const row = try self.allocator.create(FileRow);
        errdefer self.allocator.destroy(row);
        row.* = .{
            .owner = self,
            .common = try self.createCommon(
                value.id,
                value.name,
                value.enabled,
                value.execution_target_id,
            ),
            .remote_error = label("", "error"),
            .local_error = label("", "error"),
            .remote_path = try entry(self.allocator, value.remote_path),
            .local_path = try entry(self.allocator, value.local_path),
        };
        row.remote_path.setPlaceholderText("Remote path");
        row.local_path.setPlaceholderText("Local path");
        row.common.root.prepend(section("File Mapping").as(gtk.Widget));
        row.common.root.append(section("Remote on target").as(gtk.Widget));
        row.common.root.append(row.remote_path.as(gtk.Widget));
        row.common.root.append(row.remote_error.as(gtk.Widget));
        row.common.root.append(section("On this computer").as(gtk.Widget));
        row.common.root.append(row.local_path.as(gtk.Widget));
        row.common.root.append(row.local_error.as(gtk.Widget));
        self.watchEntry(row.remote_path);
        self.watchEntry(row.local_path);
        try self.files.append(self.allocator, row);
        return row;
    }

    fn createPortRow(
        self: *Panel,
        value: resource.PortForward,
    ) !*PortRow {
        const row = try self.allocator.create(PortRow);
        errdefer self.allocator.destroy(row);
        row.* = .{
            .owner = self,
            .common = try self.createCommon(
                value.id,
                value.name,
                value.enabled,
                value.execution_target_id,
            ),
            .bind_address = try entry(self.allocator, value.bind_address),
            .allow_non_loopback = toggle("Allow non-loopback", value.allow_non_loopback),
            .local_start = configurePortSpinButton(gtk.SpinButton.newWithRange(1, 65535, 1)),
            .local_end = configurePortSpinButton(gtk.SpinButton.newWithRange(1, 65535, 1)),
            .remote_host = try entry(self.allocator, value.remote_host),
            .remote_start = configurePortSpinButton(gtk.SpinButton.newWithRange(1, 65535, 1)),
            .remote_range = label("Remote range:", "caption"),
        };
        row.local_start.setValue(@floatFromInt(value.local_port_start));
        row.local_end.setValue(@floatFromInt(value.local_port_end));
        row.remote_start.setValue(@floatFromInt(value.remote_port_start));
        row.common.root.prepend(section("Port Forwarding").as(gtk.Widget));
        row.common.root.append(section("This computer").as(gtk.Widget));
        row.bind_address.setPlaceholderText("Bind address");
        row.common.root.append(row.bind_address.as(gtk.Widget));
        const local_range = gtk.Box.new(.horizontal, 8);
        local_range.append(label("From", "caption").as(gtk.Widget));
        local_range.append(row.local_start.as(gtk.Widget));
        local_range.append(label("To", "caption").as(gtk.Widget));
        local_range.append(row.local_end.as(gtk.Widget));
        row.common.root.append(local_range.as(gtk.Widget));
        row.common.root.append(section("Remote through target").as(gtk.Widget));
        row.remote_host.setPlaceholderText("Remote host");
        row.common.root.append(row.remote_host.as(gtk.Widget));
        row.common.root.append(row.remote_start.as(gtk.Widget));
        row.common.root.append(row.remote_range.as(gtk.Widget));
        const advanced = gtk.Expander.new("Advanced");
        advanced.setChild(row.allow_non_loopback.as(gtk.Widget));
        row.common.root.append(advanced.as(gtk.Widget));
        _ = gtk.SpinButton.signals.value_changed.connect(
            row.local_start,
            *PortRow,
            portRangeChanged,
            row,
            .{},
        );
        _ = gtk.SpinButton.signals.value_changed.connect(
            row.local_end,
            *PortRow,
            portRangeChanged,
            row,
            .{},
        );
        _ = gtk.SpinButton.signals.value_changed.connect(
            row.remote_start,
            *PortRow,
            portRangeChanged,
            row,
            .{},
        );
        updatePortRange(row);
        self.watchEntry(row.bind_address);
        self.watchEntry(row.remote_host);
        self.watchToggle(row.allow_non_loopback);
        self.watchSpin(row.local_start);
        self.watchSpin(row.local_end);
        self.watchSpin(row.remote_start);
        try self.ports.append(self.allocator, row);
        return row;
    }

    fn createAndroidRow(
        self: *Panel,
        value: resource.AndroidMirror,
    ) !*AndroidRow {
        const row = try self.allocator.create(AndroidRow);
        errdefer self.allocator.destroy(row);
        const args = try std.mem.join(self.allocator, "\n", value.scrcpy_arguments);
        defer self.allocator.free(args);
        row.* = .{
            .owner = self,
            .common = try self.createCommon(
                value.id,
                value.name,
                value.enabled,
                value.execution_target_id,
            ),
            .bind_address = try entry(self.allocator, value.bind_address),
            .allow_non_loopback = toggle("Allow non-loopback", value.allow_non_loopback),
            .local_port = configurePortSpinButton(gtk.SpinButton.newWithRange(1, 65535, 1)),
            .remote_host = try entry(self.allocator, value.remote_adb_host),
            .remote_port = configurePortSpinButton(gtk.SpinButton.newWithRange(1, 65535, 1)),
            .scrcpy_arguments = gtk.TextView.new(),
        };
        row.local_port.setValue(@floatFromInt(value.local_adb_port));
        row.remote_port.setValue(@floatFromInt(value.remote_adb_port));
        row.common.root.prepend(section("Android · ADB + scrcpy").as(gtk.Widget));
        row.common.root.append(section("Local ADB").as(gtk.Widget));
        row.bind_address.setPlaceholderText("Local ADB host");
        row.common.root.append(row.bind_address.as(gtk.Widget));
        row.common.root.append(row.local_port.as(gtk.Widget));
        row.common.root.append(section("Remote ADB through target").as(gtk.Widget));
        row.remote_host.setPlaceholderText("Remote ADB host");
        row.common.root.append(row.remote_host.as(gtk.Widget));
        row.common.root.append(row.remote_port.as(gtk.Widget));
        row.common.root.append(label("scrcpy arguments · one per line", "caption").as(gtk.Widget));
        row.scrcpy_arguments.as(gtk.Widget).setSizeRequest(-1, 56);
        row.common.root.append(row.scrcpy_arguments.as(gtk.Widget));
        const advanced = gtk.Expander.new("Advanced");
        advanced.setChild(row.allow_non_loopback.as(gtk.Widget));
        row.common.root.append(advanced.as(gtk.Widget));
        self.watchEntry(row.bind_address);
        self.watchEntry(row.remote_host);
        const arg_text = try self.allocator.dupeSentinel(u8, args, 0);
        defer self.allocator.free(arg_text);
        row.scrcpy_arguments.getBuffer().setText(arg_text, @intCast(args.len));
        _ = gtk.TextBuffer.signals.changed.connect(row.scrcpy_arguments.getBuffer(), *Panel, argsChanged, self, .{});
        self.watchToggle(row.allow_non_loopback);
        self.watchSpin(row.local_port);
        self.watchSpin(row.remote_port);
        try self.android.append(self.allocator, row);
        return row;
    }

    fn clearRows(self: *Panel) void {
        for (self.files.items) |row| {
            self.allocator.free(row.common.id);
            self.allocator.destroy(row);
        }
        for (self.ports.items) |row| {
            self.allocator.free(row.common.id);
            self.allocator.destroy(row);
        }
        for (self.android.items) |row| {
            self.allocator.free(row.common.id);
            self.allocator.destroy(row);
        }
        self.files.clearRetainingCapacity();
        self.ports.clearRetainingCapacity();
        self.android.clearRetainingCapacity();
    }

    fn watchEntry(self: *Panel, value: *gtk.Entry) void {
        _ = gtk.Editable.signals.changed.connect(value.as(gtk.Editable), *Panel, entryChanged, self, .{});
    }
    fn watchToggle(self: *Panel, value: *gtk.ToggleButton) void {
        _ = gtk.ToggleButton.signals.toggled.connect(value, *Panel, toggleChanged, self, .{});
    }
    fn watchSpin(self: *Panel, value: *gtk.SpinButton) void {
        _ = gtk.SpinButton.signals.value_changed.connect(value, *Panel, spinChanged, self, .{});
    }
    fn entryChanged(_: *gtk.Editable, self: *Panel) callconv(.c) void {
        self.fieldsChanged();
    }
    fn toggleChanged(_: *gtk.ToggleButton, self: *Panel) callconv(.c) void {
        self.fieldsChanged();
    }
    fn spinChanged(_: *gtk.SpinButton, self: *Panel) callconv(.c) void {
        self.fieldsChanged();
    }
    fn targetChanged(_: *gtk.ComboBox, self: *Panel) callconv(.c) void {
        self.fieldsChanged();
    }
    fn argsChanged(_: *gtk.TextBuffer, self: *Panel) callconv(.c) void {
        self.fieldsChanged();
    }
    fn fieldsChanged(self: *Panel) void {
        if (self.rendering) return;
        for (self.files.items) |row| {
            self.changeEntry("file_mapping", resource.FileMapping{
                .id = row.common.id,
                .name = text(row.common.name),
                .enabled = row.common.enabled.getActive() != 0,
                .execution_target_id = if (row.common.target.as(gtk.ComboBox).getActiveId()) |id| std.mem.span(id) else "",
                .remote_path = text(row.remote_path),
                .local_path = text(row.local_path),
            });
        }
        for (self.ports.items) |row| {
            self.changeEntry("port_forward", resource.PortForward{
                .id = row.common.id,
                .name = text(row.common.name),
                .enabled = row.common.enabled.getActive() != 0,
                .execution_target_id = if (row.common.target.as(gtk.ComboBox).getActiveId()) |id| std.mem.span(id) else "",
                .bind_address = text(row.bind_address),
                .allow_non_loopback = row.allow_non_loopback.getActive() != 0,
                .local_port_start = @intCast(row.local_start.getValueAsInt()),
                .local_port_end = @intCast(row.local_end.getValueAsInt()),
                .remote_host = text(row.remote_host),
                .remote_port_start = @intCast(row.remote_start.getValueAsInt()),
            });
        }
        for (self.android.items) |row| {
            var split_args = std.ArrayList([]const u8).empty;
            defer split_args.deinit(self.allocator);
            const buffer = row.scrcpy_arguments.getBuffer();
            var start: gtk.TextIter = undefined;
            var end: gtk.TextIter = undefined;
            buffer.getBounds(&start, &end);
            const raw = buffer.getText(&start, &end, 0);
            defer glib.free(raw);
            var iterator = std.mem.tokenizeAny(u8, std.mem.span(raw), "\r\n");
            while (iterator.next()) |argument| {
                split_args.append(self.allocator, argument) catch return;
            }
            self.changeEntry("android_mirror", resource.AndroidMirror{
                .id = row.common.id,
                .name = text(row.common.name),
                .enabled = row.common.enabled.getActive() != 0,
                .execution_target_id = if (row.common.target.as(gtk.ComboBox).getActiveId()) |id| std.mem.span(id) else "",
                .bind_address = text(row.bind_address),
                .allow_non_loopback = row.allow_non_loopback.getActive() != 0,
                .local_adb_port = @intCast(row.local_port.getValueAsInt()),
                .remote_adb_host = text(row.remote_host),
                .remote_adb_port = @intCast(row.remote_port.getValueAsInt()),
                .scrcpy_arguments = split_args.items,
            });
        }
    }
    fn changeEntry(self: *Panel, kind: []const u8, value: anytype) void {
        self.editorAction(.{ .type = "change_entry", .entry = .{ .kind = kind, .value = value } }, false);
    }

    fn reloadClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.editorAction(.{ .type = "reload" }, false);
    }
    fn doneClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.editorAction(.{ .type = "close" }, false);
    }
    fn applyClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.editorAction(.{ .type = "apply" }, false);
    }
    fn addFileClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.addResource("file_mapping");
    }
    fn addPortClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.addResource("port_forward");
    }
    fn addAndroidClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.addResource("android_mirror");
    }
    fn addResource(self: *Panel, kind: []const u8) void {
        const projection = if (self.projection_fn) |get| get(self.action_context) else null;
        const target = if (projection) |current| if (current.available_target_ids.len > 0) current.available_target_ids[0] else "" else "";
        self.editorAction(.{ .type = "add", .kind = kind, .execution_target_id = target }, true);
    }
};

pub fn openLocalPath(allocator: std.mem.Allocator, parent: *gtk.Window, path: []const u8, reveal: bool, slot: file_launcher.Slot, id: []const u8, context: ?*anyopaque, callback: file_launcher.Callback) !void {
    const expanded = try expandHome(allocator, path);
    defer allocator.free(expanded);
    try file_launcher.start(slot, parent, expanded, reveal, id, context, callback);
}
fn browseClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
    const root = button.as(gtk.Widget).getRoot() orelse return;
    const window = gobject.ext.cast(gtk.Window, root.as(gobject.Object)) orelse return;
    self.action_fn(self.action_context, .{ .toggle_file_browser = window });
}
fn resourceLaunchFinished(raw: ?*anyopaque, _: []const u8, message: ?[]const u8, cancelled: bool) void {
    const owner: *Panel = @ptrCast(@alignCast(raw orelse return));
    if (!cancelled) if (message) |error_message| owner.showError(error_message);
}
fn portRangeChanged(_: *gtk.SpinButton, row: *PortRow) callconv(.c) void {
    updatePortRange(row);
}
fn updatePortRange(row: *PortRow) void {
    const local_start = row.local_start.getValueAsInt();
    const local_end = row.local_end.getValueAsInt();
    const remote_start = row.remote_start.getValueAsInt();
    if (local_end < local_start or remote_start + (local_end - local_start) > 65535) {
        setLabel(row.owner.allocator, row.remote_range, "Remote range: Invalid range") catch {};
        return;
    }
    const remote_end = remote_start + (local_end - local_start);
    const message = if (local_start == local_end)
        std.fmt.allocPrint(row.owner.allocator, "Remote range: {d}", .{remote_start})
    else
        std.fmt.allocPrint(
            row.owner.allocator,
            "Remote range: {d}–{d}",
            .{ remote_start, remote_end },
        );
    const owned = message catch return;
    defer row.owner.allocator.free(owned);
    setLabel(row.owner.allocator, row.remote_range, owned) catch {};
}
const describeIconButton = @import("form_controls.zig").describeIconButton;

fn equal(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}

fn section(title_text: [*:0]const u8) *gtk.Box {
    const result = gtk.Box.new(.vertical, 8);
    result.append(label(title_text, "heading").as(gtk.Widget));
    return result;
}

fn toggle(title_text: [*:0]const u8, active: bool) *gtk.ToggleButton {
    const result = gtk.ToggleButton.new();
    result.as(gtk.Button).setChild(label(title_text, "caption").as(gtk.Widget));
    result.setActive(@intFromBool(active));
    return result;
}

fn configurePortSpinButton(spin: *gtk.SpinButton) *gtk.SpinButton {
    spin.setNumeric(1);
    spin.setDigits(0);
    return spin;
}

fn entry(allocator: std.mem.Allocator, value: []const u8) !*gtk.Entry {
    const result = gtk.Entry.new();
    const owned = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(owned);
    result.as(gtk.Editable).setText(owned);
    return result;
}

fn text(value: *gtk.Entry) []const u8 {
    return std.mem.span(value.as(gtk.Editable).getText());
}

fn label(value: [*:0]const u8, css_class: [*:0]const u8) *gtk.Label {
    const result = gtk.Label.new(value);
    result.setXalign(0);
    result.setWrap(1);
    result.as(gtk.Widget).addCssClass(css_class);
    return result;
}

fn setLabel(
    allocator: std.mem.Allocator,
    target: *gtk.Label,
    value: []const u8,
) !void {
    const owned = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(owned);
    target.setLabel(owned);
}

fn setMargins(widget: *gtk.Widget, value: c_int) void {
    widget.setMarginTop(value);
    widget.setMarginBottom(value);
    widget.setMarginStart(value);
    widget.setMarginEnd(value);
}

fn clearBox(box: *gtk.Box) void {
    while (box.as(gtk.Widget).getFirstChild()) |child| box.remove(child);
}

fn connect(
    button: *gtk.Button,
    comptime Context: type,
    callback: *const fn (*gtk.Button, *Context) callconv(.c) void,
    context: *Context,
) void {
    _ = gtk.Button.signals.clicked.connect(button, *Context, callback, context, .{});
}

fn expandHome(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    if (std.mem.eql(u8, path, "~")) {
        const home = global.environ().getPosix("HOME") orelse return error.HomeUnavailable;
        return allocator.dupe(u8, home);
    }
    if (std.mem.startsWith(u8, path, "~/")) {
        const home = global.environ().getPosix("HOME") orelse return error.HomeUnavailable;
        return std.fs.path.join(allocator, &.{ home, path[2..] });
    }
    return allocator.dupe(u8, path);
}
