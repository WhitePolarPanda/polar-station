//! Thin native container for the shared Settings routes and directory.
const std = @import("std");
const gtk = @import("gtk");
const gobject = @import("gobject");
const c = @import("polar_station_c");
const auxiliary = @import("auxiliary_window.zig");
pub const Page = struct {
    allocator: std.mem.Allocator,
    root: *gtk.Box,
    title: *gtk.Label,
    header: *gtk.Box,
    back: *gtk.Button,
    body: *gtk.Box,
    content_scroll: *gtk.ScrolledWindow,
    handle: ?*c.SettingsNavigationHandle,
    open_context: ?*anyopaque = null,
    on_open: ?*const fn (?*anyopaque, *Page, std.json.Value) void = null,
    // Borrowed from the navigation projection for the synchronous mount only.
    service_adapters: std.json.Value = .null,
    lease: ?auxiliary.ContentLease = null,
    can_back: bool = false,
    is_local_diagnostics: bool = false,
    font: ?WorkspaceFontEditor = null,
    font_visible: bool = false,
    lifetime: ?@import("host_lifetime.zig").Editor = null,
    agent_directory: bool = false,
    remote_directory: bool = false,
    remote_host: bool = false,
    host_remove: ?*gtk.Button = null,
    host_actions: ?*gtk.Box = null,
    ssh_card: ?*gtk.Box = null,
    before_host_route: ?struct { context: ?*anyopaque, run: *const fn (?*anyopaque) bool } = null,
    remote_scroll: f64 = 0,
    restore_remote_scroll: bool = false,
    scroll_geometry_signal: c_ulong = 0,
    agent_directory_shape: ?u64 = null,
    agent_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    workspace_directory_visible: bool = false,
    workspace_archive: ?*gtk.Expander = null,
    workspace_archive_expanded: bool = false,
    workspace_selected_id: ?[]u8 = null,
    workspace_selected_button: ?*gtk.Button = null,
    embedded_host: auxiliary.EmbeddedHost = .{ .close = editorClosed },
    clicks: std.ArrayListUnmanaged(*Click) = .empty,
    const Click = struct {
        page: *Page,
        route: []u8,
        navigate: bool = false,
        subtitle: ?*gtk.Label = null,
        transport: ?Transport = null,
        entry_index: usize = 0,
    };
    pub fn create(allocator: std.mem.Allocator) !*Page {
        const self = try allocator.create(Page);
        const root = gtk.Box.new(.vertical, 0);
        const header = gtk.Box.new(.horizontal, 8);
        const back = gtk.Button.newWithLabel("‹");
        const title = gtk.Label.new("Settings");
        title.setXalign(0);
        title.setWrap(1);
        title.as(gtk.Widget).setHexpand(1);
        title.as(gtk.Widget).addCssClass("heading");
        header.append(back.as(gtk.Widget));
        back.as(gtk.Widget).setHalign(.start);
        const title_row = gtk.Box.new(.horizontal, 8);
        title_row.as(gtk.Widget).setHexpand(1);
        title_row.append(title.as(gtk.Widget));
        header.append(title_row.as(gtk.Widget));
        header.as(gtk.Widget).setMarginStart(12);
        header.as(gtk.Widget).setMarginEnd(12);
        header.as(gtk.Widget).setMarginTop(12);
        header.as(gtk.Widget).setMarginBottom(12);
        root.append(header.as(gtk.Widget));
        const body = gtk.Box.new(.vertical, 8);
        body.as(gtk.Widget).setVexpand(1);
        const content_scroll = gtk.ScrolledWindow.new();
        content_scroll.setPolicy(.never, .never);
        content_scroll.as(gtk.Widget).setVexpand(1);
        content_scroll.setChild(body.as(gtk.Widget));
        root.append(content_scroll.as(gtk.Widget));
        root.as(gtk.Widget).setVexpand(1);
        self.* = .{ .allocator = allocator, .root = root, .header = header, .back = back, .title = title, .body = body, .content_scroll = content_scroll, .handle = c.polar_station_settings_navigation_new() };
        self.embedded_host.context = self;
        _ = gtk.Button.signals.clicked.connect(back, *Page, goBack, self, .{});
        self.scroll_geometry_signal = gtk.Adjustment.signals.changed.connect(content_scroll.getVadjustment(), *Page, restoreRemoteScroll, self, .{});
        self.send(.{ .type = "show" });
        return self;
    }
    pub fn deinit(self: *Page) void {
        gobject.signalHandlerDisconnect(self.content_scroll.getVadjustment().as(gobject.Object), self.scroll_geometry_signal);
        self.clear();
        self.agent_inputs.deinit(self.allocator);
        if (self.font) |*font| {
            if (font.workspace_id) |id| self.allocator.free(id);
            font.root.as(gobject.Object).unref();
        }
        if (self.workspace_selected_id) |id| self.allocator.free(id);
        c.polar_station_settings_navigation_free(self.handle);
        self.allocator.destroy(self);
    }
    fn clear(self: *Page) void {
        self.agent_directory_shape = null;
        self.before_host_route = null;
        self.host_remove = null;
        self.host_actions = null;
        self.title.as(gtk.Widget).removeCssClass("title-2");
        self.font_visible = false;
        self.lifetime = null;
        if (self.workspace_archive) |expander| self.workspace_archive_expanded = expander.getExpanded() != 0;
        self.workspace_archive = null;

        if (self.lease) |lease| {
            (self.ssh_card orelse self.body).remove(lease.widget);
            lease.restore();
            self.lease = null;
        }
        self.ssh_card = null;
        while (self.body.as(gtk.Widget).getFirstChild()) |child| self.body.remove(child);
        for (self.clicks.items) |click| {
            self.allocator.free(click.route);
            self.allocator.destroy(click);
        }
        self.clicks.deinit(self.allocator);
        self.clicks = .empty;
    }
    fn restoreRemoteScroll(adjustment: *gtk.Adjustment, self: *Page) callconv(.c) void {
        if (!self.restore_remote_scroll or adjustment.getPageSize() == 0) return;
        self.restore_remote_scroll = false;
        adjustment.setValue(self.remote_scroll);
    }

    pub fn selectWorkspace(self: *Page, id: []const u8, button: *gtk.Button) void {
        const owned = self.allocator.dupe(u8, id) catch return;
        if (self.workspace_selected_id) |old| self.allocator.free(old);
        self.workspace_selected_id = owned;
        if (self.workspace_selected_button) |old| old.as(gtk.Widget).removeCssClass("suggested-action");
        self.workspace_selected_button = button;
        button.as(gtk.Widget).addCssClass("suggested-action");
    }

    pub fn mount(self: *Page, widget: *gtk.Widget) void {
        self.body.append(widget);
    }
    pub fn attach(self: *Page, lease: auxiliary.ContentLease) void {
        // A process-owned original form can have one physical parent. Relinquish
        // its former presentation before moving that same control tree.
        if(lease.widget.getParent()!=null) {
            if(lease.widget.as(gobject.Object).getData("polar-station-editor-host")) |raw| {
                const prior:*auxiliary.EmbeddedHost=@ptrCast(@alignCast(raw));
                if(prior!=&self.embedded_host) prior.close(prior.context);
            }
        }
        lease.bind(&self.embedded_host);
        self.lease = lease;
        (self.ssh_card orelse self.body).append(lease.widget);
    }
    pub const FontPreference = struct {
        workspace_id: []const u8,
        points: u8,
        min: u8,
        max: u8,
    };
    const SaveFont = *const fn (?*anyopaque, []const u8, i64) anyerror!bool;
    const WorkspaceFontEditor = struct {
        root: *gtk.Box,
        spin: *gtk.SpinButton,
        apply: *gtk.Button,
        cancel: *gtk.Button,
        status: *gtk.Label,
        workspace_id: ?[]u8 = null,
        saved: u8 = 0,
        pending: bool = false,
        save: SaveFont,
        context: ?*anyopaque,
    };

    pub fn mountWorkspaceFont(self: *Page, context: ?*anyopaque, save: SaveFont) void {
        if (self.font == null) {
            const root = gtk.Box.new(.vertical, 8);
            _ = root.as(gobject.Object).refSink();
            root.append(gtk.Label.new("Current Workspace Font").as(gtk.Widget));
            const spin = gtk.SpinButton.newWithRange(0, 1, 1);
            root.append(spin.as(gtk.Widget));
            const buttons = gtk.Box.new(.horizontal, 8);
            const apply = gtk.Button.newWithLabel("Apply");
            const cancel = gtk.Button.newWithLabel("Cancel");
            buttons.append(cancel.as(gtk.Widget));
            buttons.append(apply.as(gtk.Widget));
            root.append(buttons.as(gtk.Widget));
            const status = gtk.Label.new("");
            status.setWrap(1);
            root.append(status.as(gtk.Widget));
            self.font = .{ .root = root, .spin = spin, .apply = apply, .cancel = cancel,
                .status = status, .save = save, .context = context };
            _ = gtk.Button.signals.clicked.connect(apply, *Page, submitFont, self, .{});
            _ = gtk.Button.signals.clicked.connect(cancel, *Page, cancelFont, self, .{});
        }
        self.font_visible = true;
        self.mount(self.font.?.root.as(gtk.Widget));
    }

    pub fn refreshFont(self: *Page, preference: ?FontPreference) void {
        const font = if (self.font) |*editor| editor else return;
        if (preference) |value| {
            const same = if (font.workspace_id) |id| std.mem.eql(u8, id, value.workspace_id) else false;
            const replace = !same or font.spin.getValueAsInt() == font.saved;
            if (!same) {
                const id = self.allocator.dupe(u8, value.workspace_id) catch return;
                if (font.workspace_id) |old| self.allocator.free(old);
                font.workspace_id = id;
                font.status.setLabel("");
            }
            font.saved = value.points;
            font.spin.setRange(@floatFromInt(value.min), @floatFromInt(value.max));
            if (replace) font.spin.setValue(@floatFromInt(value.points));
        } else {
            if (font.workspace_id) |id| self.allocator.free(id);
            font.workspace_id = null;
            font.status.setLabel("Open a Workspace to edit its terminal font.");
        }
        const ready = preference != null and !font.pending;
        font.spin.as(gtk.Widget).setVisible(@intFromBool(preference != null));
        font.spin.as(gtk.Widget).setSensitive(@intFromBool(ready));
        font.apply.as(gtk.Widget).setSensitive(@intFromBool(ready));
        font.cancel.as(gtk.Widget).setSensitive(@intFromBool(ready));
    }

    fn submitFont(_: *gtk.Button, self: *Page) callconv(.c) void {
        const font = if (self.font) |*editor| editor else return;
        const id = font.workspace_id orelse return;
        if (font.pending) return;
        font.pending = font.save(font.context, id, font.spin.getValueAsInt()) catch |err| {
            self.finishFont(@errorName(err));
            return;
        };
        if (font.pending) {
            font.status.setLabel("Saving…");
            font.spin.as(gtk.Widget).setSensitive(0);
            font.apply.as(gtk.Widget).setSensitive(0);
            font.cancel.as(gtk.Widget).setSensitive(0);
        } else self.finishFont("Workspace font saved");
    }

    fn cancelFont(_: *gtk.Button, self: *Page) callconv(.c) void {
        const font = if (self.font) |*editor| editor else return;
        font.spin.setValue(@floatFromInt(font.saved));
        font.status.setLabel("");
    }

    pub fn finishFont(self: *Page, message: []const u8) void {
        const font = if (self.font) |*editor| editor else return;
        font.pending = false;
        const ready = @intFromBool(font.workspace_id != null);
        font.spin.as(gtk.Widget).setSensitive(ready);
        font.apply.as(gtk.Widget).setSensitive(ready);
        font.cancel.as(gtk.Widget).setSensitive(ready);
        const z = self.allocator.dupeSentinel(u8, message, 0) catch return;
        defer self.allocator.free(z);
        font.status.setLabel(z);
    }

    pub fn observeAgents(self:*Page, projection:anytype) void {
        const facts = .{ .type = "agent_catalog", .named_hosts=projection.connections.named_hosts, .machines = projection.connections.machines,
            .machine_statuses = projection.connections.machine_statuses, .polar_instances = projection.connections.polar_instances,
            .codex_endpoints = projection.codex_endpoints, .codex_endpoint_states = projection.codex_endpoint_states,
            .host_transfer_supported = projection.connections.host_transfer_supported };
        if (!self.agent_inputs.changed(self.allocator, facts)) return;
        self.dispatch(facts, self.agent_directory);
    }
    pub fn send(self: *Page, input:anytype) void { self.dispatch(input,true); }
    fn agentShape(self: *Page, route: std.json.Value, entries: []const std.json.Value) ?u64 {
        const field = @import("dictate.zig").string;
        var shape = std.hash.Wyhash.init(0);
        for (entries) |entry| {
            if (entry != .object) return null;
            const key = .{ .route = entry.object.get("route") orelse return null,
                .title = field(entry, "title"), .group = field(entry, "group") };
            const bytes = std.json.Stringify.valueAlloc(self.allocator, key, .{}) catch return null;
            defer self.allocator.free(bytes);
            shape.update(bytes);
        }
        const bytes = std.json.Stringify.valueAlloc(self.allocator, route, .{}) catch return null;
        defer self.allocator.free(bytes);
        shape.update(bytes);
        return shape.final();
    }

    fn updateAgentSubtitles(self: *Page, entries: []const std.json.Value) void {
        for (self.clicks.items) |click| {
            const label = click.subtitle orelse continue;
            if (click.entry_index >= entries.len) continue;
            const entry = entries[click.entry_index];
            if (click.transport) |transport| transport.update(self, entry);
            const subtitle = @import("dictate.zig").string(entry, "subtitle");
            if (std.mem.eql(u8, std.mem.span(label.getLabel()), subtitle)) continue;
            const text = self.allocator.dupeSentinel(u8, subtitle, 0) catch continue;
            defer self.allocator.free(text);
            label.setLabel(text);
            label.as(gtk.Widget).setVisible(@intFromBool(subtitle.len != 0));
        }
    }

    fn dispatch(self: *Page, input: anytype, render:bool) void {
        const bytes = std.json.Stringify.valueAlloc(self.allocator, input, .{}) catch return;
        defer self.allocator.free(bytes);
        const result = c.polar_station_settings_navigation_dispatch(self.handle, bytes.ptr, bytes.len) orelse return;
        defer c.polar_station_desktop_string_free(result);
        if (!render) return;
        const parsed = std.json.parseFromSlice(std.json.Value, self.allocator, std.mem.span(result), .{}) catch return;
        defer parsed.deinit();
        const value = parsed.value;
        if (value != .object) return;
        const route = value.object.get("route") orelse return;
        const local: std.json.Value = value.object.get("is_local_diagnostics") orelse .{ .bool = false };
        self.is_local_diagnostics = local == .bool and local.bool;
        if (route != .object) return;
        const field = @import("dictate.zig").string;
        const page_name = field(route, "page");
        const entries = value.object.get("entries") orelse return;
        if (entries != .array) return;
        const is_directory = if (value.object.get("is_directory")) |directory| directory == .bool and directory.bool else false;
        const remote_directory = is_directory and std.mem.eql(u8, page_name, "setup");
        self.remote_host = std.mem.eql(u8, page_name, "remote_host");
        const agent_directory = self.remote_host or remote_directory or std.mem.eql(u8, page_name, "agents") or std.mem.eql(u8, page_name, "agent_host") or std.mem.eql(u8, page_name, "host_services");
        const shape = if (agent_directory) self.agentShape(route, entries.array.items) else null;
        if (@hasField(@TypeOf(input), "machines")) {
            if (shape != null and self.agent_directory_shape == shape) {
                self.updateAgentSubtitles(entries.array.items);
                return;
            }
        }
        if (self.remote_directory and !self.restore_remote_scroll) {
            self.remote_scroll = self.content_scroll.getVadjustment().getValue();
        }
        self.restore_remote_scroll = false;
        self.remote_directory = remote_directory;
        self.clear();
        if (value.object.get("title")) |title| if (title == .string) {
            const label = self.allocator.dupeSentinel(u8, title.string, 0) catch return;
            defer self.allocator.free(label);
            self.title.setLabel(if (self.remote_host) "Setup & diagnostics" else label);
        };
        const can_back: std.json.Value = value.object.get("can_back") orelse .{ .bool = false };
        self.can_back = can_back == .bool and can_back.bool;
        self.back.as(gtk.Widget).setVisible(@intFromBool(self.can_back));
        if (route != .object) return;
        const page = route.object.get("page") orelse return;
        self.agent_directory = agent_directory;
        self.agent_directory_shape = shape;
        if (value.object.get("back_label")) |caption| if (caption == .string) {
            const label = self.allocator.dupeSentinel(u8, caption.string, 0) catch return;
            defer self.allocator.free(label);
            const separate_row = (self.agent_directory and !self.remote_host and !remote_directory) or std.mem.eql(u8, label, "Back to Agents & connections") or
                std.mem.eql(u8, label, "Back to host") or std.mem.eql(u8, label, "Back to Session intelligence");
            self.header.as(gtk.Orientable).setOrientation(if (separate_row) .vertical else .horizontal);
            const scope_header = self.remote_host or (std.mem.eql(u8,page_name,"setup") and std.mem.eql(u8,label,"Back to Settings"));
            self.back.setLabel(if (scope_header) "‹ Settings" else label);
            @import("form_controls.zig").wrapCaption(self.back.getChild());
            self.back.as(gtk.Widget).setTooltipText(if (scope_header) "Back to Settings" else label);
        };
        self.workspace_directory_visible = page == .string and std.mem.eql(u8, page.string, "workspaces");
        self.body.setSpacing(if (page == .string and std.mem.eql(u8,page.string,"voice")) 2 else 8);
        self.content_scroll.setPolicy(.never, if (if (value.object.get("is_directory")) |directory| directory == .bool and directory.bool else false) .automatic else .never);
        if (self.workspace_directory_visible) self.content_scroll.setPolicy(.never, .automatic);
        if (self.remote_host or (page == .string and std.mem.eql(u8, page.string, "setup"))) {
            if (value.object.get("scopes")) |scopes| if (scopes == .array) {
                const bar = gtk.Box.new(.horizontal, 4);
                bar.setHomogeneous(1);
                bar.as(gtk.Widget).setMarginStart(14);
                bar.as(gtk.Widget).setMarginEnd(14);
                for (scopes.array.items) |scope| {
                    if (scope != .object) continue;
                    const label = scope.object.get("title") orelse continue;
                    const destination = scope.object.get("route") orelse continue;
                    if (label != .string) continue;
                    const z = self.allocator.dupeSentinel(u8, label.string, 0) catch continue;
                    defer self.allocator.free(z);
                    const button = gtk.Button.newWithLabel(z);
                    const click = self.allocator.create(Click) catch continue;
                    const encoded = std.json.Stringify.valueAlloc(self.allocator, destination, .{}) catch {
                        self.allocator.destroy(click);
                        continue;
                    };
                    click.* = .{ .page = self, .route = encoded };
                    self.clicks.append(self.allocator, click) catch {
                        self.allocator.free(encoded);
                        self.allocator.destroy(click);
                        continue;
                    };
                    _ = gtk.Button.signals.clicked.connect(button, *Click, selected, click, .{});
                    if (destination == .object) {
                        const selected_remote: std.json.Value = destination.object.get("remote") orelse .{ .bool = false };
                        const current_remote: std.json.Value = route.object.get("remote") orelse .{ .bool = false };
                        if (selected_remote == .bool and current_remote == .bool and selected_remote.bool == (self.remote_host or current_remote.bool)) {
                            button.as(gtk.Widget).addCssClass("suggested-action");
                        }
                    }
                    button.as(gtk.Widget).setHexpand(1);
                    bar.append(button.as(gtk.Widget));
                }
                self.body.append(bar.as(gtk.Widget));
            };
        }
        if (is_directory) {
            const voice_directory = page == .string and std.mem.eql(u8, page.string, "voice");
            const grouped_rows = voice_directory or self.agent_directory or (page == .string and std.mem.eql(u8, page.string, "intelligence"));
            var previous_group: []const u8 = "";
            var card: ?*gtk.Box = null;
            var transfer_buttons: ?*gtk.Box = null;
            var remote_heading: ?*gtk.FlowBox = null;
            var remote_group: []const u8 = "";
            for (entries.array.items, 0..) |entry, entry_index| {
                if (entry != .object) continue;
                const label = entry.object.get("title") orelse continue;
                const destination = entry.object.get("route") orelse continue;
                if (label != .string) continue;
                const z = self.allocator.dupeSentinel(u8, label.string, 0) catch continue;
                defer self.allocator.free(z);
                const kind = @import("dictate.zig").string(destination,"page");
                const add = std.mem.eql(u8,kind,"add_host");
                const transfer = std.mem.eql(u8,kind,"host_transfer");
                const button = if (grouped_rows and !add and !transfer) gtk.Button.new() else gtk.Button.newWithLabel(z);
                var status_label: ?*gtk.Label = null;
                if (add) {
                    remote_group = field(entry, "group");
                    const group_name = self.allocator.dupeSentinel(u8, remote_group, 0) catch continue;
                    defer self.allocator.free(group_name);
                    const heading = gtk.Label.new(group_name);
                    heading.setXalign(0);
                    heading.as(gtk.Widget).addCssClass("heading");
                    const flow = gtk.FlowBox.new();
                    flow.setSelectionMode(.none);
                    flow.setMinChildrenPerLine(1);
                    flow.setMaxChildrenPerLine(2);
                    flow.setColumnSpacing(8);
                    flow.setRowSpacing(6);
                    flow.as(gtk.Widget).setMarginStart(10);
                    flow.as(gtk.Widget).setMarginEnd(10);
                    flow.insert(heading.as(gtk.Widget), -1);
                    self.body.append(flow.as(gtk.Widget));
                    remote_heading = flow;
                    const caption = std.fmt.allocPrintSentinel(self.allocator, "+ {s}", .{label.string}, 0) catch continue;
                    defer self.allocator.free(caption);
                    button.setLabel(caption);
                    button.as(gtk.Widget).addCssClass("suggested-action");
                    button.as(gtk.Widget).setHalign(.end);
                    button.as(gtk.Widget).setSizeRequest(-1, 36);
                } else if (transfer) {
                    if (transfer_buttons == null) transfer_buttons = gtk.Box.new(.horizontal, 6);
                } else if (grouped_rows) {
                    const group = @import("dictate.zig").string(entry, "group");
                    if (card == null or !std.mem.eql(u8, group, previous_group)) {
                        previous_group = group;
                        if (group.len != 0 and !std.mem.eql(u8, group, remote_group)) {
                            const group_z = self.allocator.dupeSentinel(u8, group, 0) catch continue;
                            defer self.allocator.free(group_z);
                            const heading = gtk.Label.new(group_z);
                            heading.setXalign(0);
                            heading.as(gtk.Widget).setMarginStart(12);
                            heading.as(gtk.Widget).setMarginTop(12);
                            heading.as(gtk.Widget).setMarginBottom(4);
                            heading.as(gtk.Widget).addCssClass("heading");
                            self.body.append(heading.as(gtk.Widget));
                        }
                        const rows = gtk.Box.new(.vertical, 0);
                        rows.as(gtk.Widget).addCssClass("card");
                        rows.as(gtk.Widget).setMarginStart(12);
                        rows.as(gtk.Widget).setMarginEnd(12);
                        self.body.append(rows.as(gtk.Widget));
                        card = rows;
                    } else {
                        const rule = gtk.Separator.new(.horizontal);
                        rule.as(gtk.Widget).setMarginStart(12);
                        rule.as(gtk.Widget).setMarginEnd(12);
                        card.?.append(rule.as(gtk.Widget));
                    }
                    button.as(gtk.Widget).setSizeRequest(-1, if (group.len == 0) 48 else 39);
                    const row = gtk.Box.new(.horizontal, 6);
                    row.as(gtk.Widget).setMarginStart(12);
                    row.as(gtk.Widget).setMarginEnd(12);
                    const name = gtk.Label.new(z);
                    name.setXalign(0);
                    name.as(gtk.Widget).setHexpand(1);
                    const summary = gtk.Label.new("");
                    summary.setEllipsize(.end);
                    summary.as(gtk.Widget).addCssClass("dim-label");
                    if (voice_directory) {
                        row.append(name.as(gtk.Widget));
                        row.append(summary.as(gtk.Widget));
                    } else {
                        const labels = gtk.Box.new(.vertical, 3);
                        labels.append(name.as(gtk.Widget));
                        const subtitle = @import("dictate.zig").string(entry,"subtitle");
                        const caption = self.allocator.dupeSentinel(u8,subtitle,0) catch continue;
                        defer self.allocator.free(caption);
                        summary.setLabel(caption); summary.setXalign(0);
                        status_label = summary;
                        summary.as(gtk.Widget).setVisible(@intFromBool(subtitle.len != 0));
                        labels.append(summary.as(gtk.Widget)); row.append(labels.as(gtk.Widget));
                    }
                    row.append(gtk.Image.newFromIconName("go-next-symbolic").as(gtk.Widget));
                    button.setChild(row.as(gtk.Widget));
                    button.as(gtk.Accessible).updateRelation(.labelled_by, name.as(gtk.Accessible), @as(?*anyopaque, null), @as(c_int, -1));
                    if (voice_directory) @import("main.zig").bindVoiceMenuSummary(@import("dictate.zig").string(destination,"section"), summary);
                }
                if (!add) button.as(gtk.Widget).addCssClass("flat");
                const click = self.allocator.create(Click) catch continue;
                const encoded = std.json.Stringify.valueAlloc(self.allocator, destination, .{}) catch {
                    self.allocator.destroy(click);
                    continue;
                };
                click.* = .{ .page = self, .route = encoded, .navigate = true, .subtitle = status_label, .entry_index = entry_index };
                self.clicks.append(self.allocator, click) catch {
                    self.allocator.free(encoded);
                    self.allocator.destroy(click);
                    continue;
                };
                _ = gtk.Button.signals.clicked.connect(button, *Click, selected, click, .{});
                if (add) {
                    remote_heading.?.insert(button.as(gtk.Widget), -1);
                } else {
                    const parent = if (transfer) transfer_buttons.? else card orelse self.body;
                    parent.append(button.as(gtk.Widget));
                }
            }
            if (value.object.get("empty_message")) |message| if (message == .string) {
                const label = self.allocator.dupeSentinel(u8, message.string, 0) catch return;
                defer self.allocator.free(label);
                self.body.append(gtk.Label.new(label).as(gtk.Widget));
            };
            if (transfer_buttons) |buttons| self.body.append(buttons.as(gtk.Widget));
            self.restore_remote_scroll = remote_directory and self.remote_scroll > 0;
        } else if (self.on_open) |open| {
            if (self.remote_host) for (entries.array.items) |entry| self.mountHostAction(entry, field(value, "title"));
            self.service_adapters = value.object.get("service_adapters") orelse .null;
            defer self.service_adapters = .null;
            open(self.open_context, self, route);
            if (self.host_remove) |button| self.mount(button.as(gtk.Widget));
        }
    }
    const Transport = struct {
        status: *gtk.Label,
        icon: *gtk.Image,
        expander: *gtk.Expander,
        details: *gtk.Label,

        fn update(self: Transport, page: *Page, entry: std.json.Value) void {
            const json = @import("dictate.zig");
            const ssh = json.field(entry,"ssh");
            const details = json.string(ssh,"details");
            const connected = details.len != 0;
            self.icon.setFromIconName(if (connected) "emblem-ok-symbolic" else "network-offline-symbolic");
            if (connected) self.icon.as(gtk.Widget).addCssClass("success")
            else self.icon.as(gtk.Widget).removeCssClass("success");
            setText(page, self.status, json.string(ssh,"status"));
            setText(page, self.details, details);
            self.expander.as(gtk.Widget).setVisible(@intFromBool(connected));
            if (!connected) self.expander.setExpanded(0);
        }

        fn setText(page: *Page, widget: *gtk.Label, text: []const u8) void {
            if (std.mem.eql(u8, std.mem.span(widget.getLabel()), text)) return;
            const z = page.allocator.dupeSentinel(u8, text, 0) catch return;
            defer page.allocator.free(z);
            widget.setLabel(z);
        }
    };

    fn mountHostAction(self: *Page, entry: std.json.Value, name: []const u8) void {
        const route = if (entry == .object) entry.object.get("route") orelse return else return;
        const label = self.allocator.dupeSentinel(u8, @import("dictate.zig").string(entry, "title"), 0) catch return;
        defer self.allocator.free(label);
        const encoded = std.json.Stringify.valueAlloc(self.allocator, route, .{}) catch return;
        const click = self.allocator.create(Click) catch { self.allocator.free(encoded); return; };
        click.* = .{ .page = self, .route = encoded, .navigate = true };
        self.clicks.append(self.allocator, click) catch {
            self.allocator.free(encoded);
            self.allocator.destroy(click);
            return;
        };
        const button = gtk.Button.newWithLabel(label);
        const actions = gtk.Box.new(.horizontal, 8);
        const back = gtk.Button.newFromIconName("go-previous-symbolic");
        @import("form_controls.zig").describeIconButton(back.as(gtk.Widget), "Back to Remote hosts");
        back.as(gtk.Widget).addCssClass("flat");
        _ = gtk.Button.signals.clicked.connect(back, *Page, hostBack, self, .{});
        actions.append(back.as(gtk.Widget));
        const host = gtk.Label.new(null);
        Transport.setText(self, host, name);
        host.setXalign(0);
        host.setWrap(1);
        host.setWrapMode(.word_char);
        host.as(gtk.Widget).addCssClass("title-2");
        host.as(gtk.Widget).setHexpand(1);
        actions.append(host.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(button, *Click, selected, click, .{});
        actions.append(button.as(gtk.Widget));
        actions.as(gtk.Widget).setMarginEnd(14);
        actions.as(gtk.Widget).setMarginStart(8);
        self.host_actions = actions;
        self.mount(actions.as(gtk.Widget));
        const summary = gtk.Label.new(null);
        summary.setWrap(1);
        summary.setWrapMode(.word_char);
        summary.setXalign(0);
        summary.setSelectable(1);
        const card = gtk.Box.new(.vertical, 0);
        self.ssh_card = card;
        card.as(gtk.Widget).setMarginStart(14);
        card.as(gtk.Widget).setMarginEnd(14);
        card.as(gtk.Widget).addCssClass("card");
        const body = gtk.Box.new(.vertical, 6);
        body.as(gtk.Widget).setMarginTop(10);
        body.as(gtk.Widget).setMarginBottom(10);
        body.as(gtk.Widget).setMarginStart(12);
        body.as(gtk.Widget).setMarginEnd(12);
        card.append(body.as(gtk.Widget));
        const heading = gtk.Box.new(.horizontal, 8);
        const icon = gtk.Image.newFromIconName("network-offline-symbolic");
        heading.append(icon.as(gtk.Widget));
        const ssh = gtk.Label.new("SSH");
        ssh.as(gtk.Widget).addCssClass("heading");
        heading.append(ssh.as(gtk.Widget));
        const status = gtk.Label.new(null);
        status.setWrap(1);
        status.setWrapMode(.word_char);
        status.setXalign(1);
        status.as(gtk.Widget).setHexpand(1);
        heading.append(status.as(gtk.Widget));
        const expander = gtk.Expander.new(null);
        @import("form_controls.zig").describeIconButton(expander.as(gtk.Widget), "SSH details");
        heading.append(expander.as(gtk.Widget));
        body.append(heading.as(gtk.Widget));
        summary.as(gtk.Widget).setMarginStart(24);
        summary.as(gtk.Widget).addCssClass("dim-label");
        body.append(summary.as(gtk.Widget));
        const details = gtk.Label.new(null);
        details.setWrap(1);
        details.setWrapMode(.word_char);
        details.setSelectable(1);
        details.setXalign(0);
        details.as(gtk.Widget).setMarginStart(24);
        body.append(details.as(gtk.Widget));
        _ = expander.as(gobject.Object).bindProperty("expanded", details.as(gobject.Object), "visible", .{ .sync_create = true });
        click.transport = .{ .icon=icon, .status=status, .expander=expander, .details=details };
        click.transport.?.update(self, entry);
        const subtitle = @import("dictate.zig").string(entry, "subtitle");
        Transport.setText(self, summary, subtitle);
        summary.as(gtk.Widget).setVisible(@intFromBool(subtitle.len != 0));
        click.subtitle = summary;
        self.mount(card.as(gtk.Widget));
    }

    fn editorClosed(context: ?*anyopaque) void {
        const self: *Page = @ptrCast(@alignCast(context orelse return));
        self.send(.{ .type = "back" });
    }
    pub fn requestBack(self: *Page) void {
        if (self.lease) |lease| {
            if(lease.close_policy) |policy| {policy.close(policy.context);return;}
            if(!lease.close_before_navigation or lease.window==null) {
                self.send(.{.type="back"});return;
            }
            // The editor is not a realized Window while embedded. Window.close()
            // does not emit close-request in that state; dispatch its existing
            // close policy directly, preserving the original dirty confirmation.
            var handled: c_int = 0;
            gobject.signalEmitByName(lease.window.?.as(gobject.Object), "close-request", &handled);
        } else self.send(.{ .type = "back" });
    }
    fn hostBack(_: *gtk.Button, self: *Page) callconv(.c) void {
        self.requestBack();
    }
    fn goBack(_: *gtk.Button, self: *Page) callconv(.c) void {
        if (self.remote_host) {
            if (self.before_host_route) |prepare| if (!prepare.run(prepare.context)) return;
            self.send(.{ .type="open", .route=.{.page="home"} });
        } else self.requestBack();
    }
    fn selected(button: *gtk.Button, click: *Click) callconv(.c) void {
        const self = click.page;
        const parsed = std.json.parseFromSlice(std.json.Value, self.allocator, click.route, .{}) catch return;
        defer parsed.deinit();
        if (std.mem.eql(u8, @import("dictate.zig").string(parsed.value,"section"), "history")
            and @import("main.zig").showVoiceHistory(button.as(gtk.Widget))) return;
        // send clears the clicked button; keep its route bytes alive for this call.
        if (self.before_host_route) |prepare| if (!prepare.run(prepare.context)) return;
        const input_type: []const u8 = if (click.navigate) "navigate" else "open";
        self.send(.{ .type = input_type, .route = parsed.value });
    }
};


/// Mount destinations using the existing forms supplied by the application.
pub fn mountDestination(page: *Page, route: std.json.Value, current: anytype, controller: anytype, ports: anytype) void {
    const field = @import("dictate.zig").string;
    const kind = field(route, "page");
    if (std.mem.eql(u8, kind, "workspace")) {
        page.mountWorkspaceFont(controller, ports.saveFont);
        ports.refreshFont(controller);
    } else if (std.mem.eql(u8, kind, "columbus_prompt")) {
        if (current.prompt_editor) |editor| editor.input(.{ .type="edit_in_pane", .field="columbus_review" });
        page.send(.{ .type="back" });
    } else if (std.mem.eql(u8, kind, "station_backend")) {
        ports.backend(current, controller, page);
    } else if (std.mem.eql(u8, kind, "workspace_layout")) {
        page.mount(gtk.Label.new("Open Layout from the Control Center toolbar.").as(gtk.Widget));
    } else if (std.mem.eql(u8, kind, "remote_host")) {
        page.content_scroll.setPolicy(.never, .automatic);
        const target = field(route, "target");
        if (controller.embedConnections(target, "remote_host", "")) |lease| {
            page.attach(lease);
            if (controller.connections) |panel| {
                page.before_host_route = .{ .context = panel, .run = @import("connections_window.zig").Panel.prepareHostNavigation };
                page.host_remove = panel.hostRemoveButton();
            }
        }
        if (controller.model.projection()) |projection| {
            for (projection.connections.machines) |machine| {
                if (!std.mem.eql(u8, machine.id, target)) continue;
                ports.diagnostics(current, controller, page, route);
                break;
            }
        }
    } else if (std.mem.eql(u8, kind, "edit_ssh")) {
        page.content_scroll.setPolicy(.never, .automatic);
        if (controller.embedConnections(field(route, "target"), "edit_ssh", "")) |lease| page.attach(lease);
    } else if (std.mem.eql(u8, kind, "setup")) {
        ports.diagnostics(current, controller, page, route);
    } else if (std.mem.eql(u8, kind, "resources")) {
        ports.requestResources(current);
        if (current.resources_panel.embed(current.resources_model.projection(), field(route, "resource"))) |lease| page.attach(lease);
    } else if (std.mem.eql(u8, kind, "connectors")) {
        page.attach(current.connector_window.embed());
    } else if (std.mem.eql(u8, kind, "connections") or std.mem.eql(u8,kind,"add_host") or std.mem.eql(u8,kind,"host_transfer") or std.mem.eql(u8,kind,"add_polar") or std.mem.eql(u8,kind,"add_endpoint")) {
        page.content_scroll.setPolicy(.never,.automatic);
        const section = if (std.mem.eql(u8,kind,"connections")) field(route,"section") else kind;
        if (controller.embedConnections(field(route, "target"), section, field(route, "object"))) |lease| {
            page.attach(lease);
            if (std.mem.eql(u8,kind,"host_transfer")) if (controller.connections) |connections| connections.openTransfer(field(route,"section"));
        }
    } else {
        if (std.mem.eql(u8, kind, "voice") or std.mem.eql(u8, kind, "ai_services")) {
            const section = if (std.mem.eql(u8, kind, "ai_services")) kind else field(route, "section");
            if (std.mem.eql(u8, section, "history")) {
                page.mount(gtk.Label.new("Recording history is unavailable in this window.").as(gtk.Widget));
            } else if (current.settings_panel.voicePanel()) |voice| {
                voice.selectSection(section, page.service_adapters);
                if (current.settings_panel.embed(current.settings_model.projection(), "voice")) |lease| page.attach(lease);
            }
            return;
        }
        for ([_][:0]const u8{ "notifications", "monitoring", "summaries", "codex_notify", "appearance", "tmux_status_bar" }) |name| {
            if (!std.mem.eql(u8, kind, name)) continue;
            if (std.mem.eql(u8, kind, "summaries")) {
                if (current.settings_panel.voicePanel()) |voice| voice.loadServices();
            }
            if (current.settings_panel.embed(current.settings_model.projection(), name)) |lease| page.attach(lease);
            return;
        }
        page.mount(gtk.Label.new("Setting unavailable").as(gtk.Widget));
    }
}
