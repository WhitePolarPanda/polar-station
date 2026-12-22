//! Native presentation only. Readiness, copy and actions come from the Rust projection.
//! All methods are called on the GTK thread. The owner detaches widget() before deinit().
const std = @import("std");
const gtk = @import("gtk");
const gobject = @import("gobject");

pub const Kind = enum { local, remote };
pub const ActionFn = *const fn (?*anyopaque, []const u8, []const u8, []const u8) void;
pub const EditorCloseFn = *const fn (?*anyopaque, []const u8, []const u8) void;
pub const RefreshFn = *const fn (?*anyopaque) void;
const RowView = struct {
    id: []const u8,
    title: []const u8,
    state: []const u8,
    detail: []const u8,
    explanation: ?[]const u8 = null,
    action: ?std.json.Value = null,
    action_label: ?[]const u8 = null,
};
const GroupView = struct { id: []const u8, name: []const u8, rows: []const RowView };
const CapabilitySections = std.json.ArrayHashMap([]const u8);
const DictateCard = struct {
    verified: bool = false,
    status: []const u8,
    hidden_rows: []const []const u8,
    primary_row: ?[]const u8 = null,
    saved_trial_id: ?[]const u8 = null,
    account_checking: bool = false,
};
const Projection = struct {
    dictate_card: ?DictateCard = null,
    local_title: []const u8,
    remote_title: []const u8,
    refresh_label: []const u8,
    empty_remote_label: []const u8,
    local: []const RowView,
    remote_setup: []const RowView,
    remote: []const GroupView,
    remote_settings_hidden_rows: []const []const u8 = &.{},
    capability_sections: CapabilitySections = .{},
};

pub const Page = struct {
    allocator: std.mem.Allocator,
    kind: Kind,
    context: ?*anyopaque,
    on_action: ActionFn,
    on_refresh: RefreshFn,
    managed_hosts: *gtk.ComboBoxText,
    remote_choices_hash: ?u64 = null,
    pinned_host: ?[:0]u8 = null,
    has_host_header: bool = false,
    on_editor_close: ?EditorCloseFn = null,
    on_unmap: ?RefreshFn = null,
    on_return_to_editor: ?RefreshFn = null,
    root: *gtk.ScrolledWindow,
    body: *gtk.Box,
    title: *gtk.Label,
    refresh: *gtk.Button,
    return_to_editor: *gtk.Button,
    refresh_signal: c_ulong,
    empty: *gtk.Label,
    message: *gtk.Label,
    groups: std.ArrayListUnmanaged(*Group) = .empty,
    unmap_signal: c_ulong = 0,
    progress: *gtk.Spinner,

    pub fn create(allocator: std.mem.Allocator, kind: Kind, context: ?*anyopaque, on_action: ActionFn, on_refresh: RefreshFn) !*Page {
        const self = try allocator.create(Page);
        const root = gtk.ScrolledWindow.new();
        _ = root.as(gobject.Object).refSink();
        root.setPolicy(.never, .automatic);
        root.as(gtk.Widget).setHexpand(1);
        root.as(gtk.Widget).setVexpand(1);
        const body = gtk.Box.new(.vertical, 10);
        margins(body.as(gtk.Widget), 14);
        const header = gtk.Box.new(.horizontal, 12);
        const title = label("title-2");
        title.as(gtk.Widget).setHexpand(1);
        const refresh = gtk.Button.newFromIconName("view-refresh-symbolic");
        refresh.as(gtk.Widget).setValign(.start);
        const progress = gtk.Spinner.new();
        progress.as(gtk.Widget).setVisible(0);
        header.append(title.as(gtk.Widget));
        header.append(progress.as(gtk.Widget));
        header.append(refresh.as(gtk.Widget));
        body.append(header.as(gtk.Widget));
        const return_to_editor = gtk.Button.newWithLabel("Back to Add Session");
        return_to_editor.as(gtk.Widget).setHalign(.start);
        return_to_editor.as(gtk.Widget).setVisible(0);
        body.append(return_to_editor.as(gtk.Widget));
        const empty = label("dim-label");
        empty.as(gtk.Widget).setVisible(0);
        body.append(empty.as(gtk.Widget));
        const hosts = gtk.ComboBoxText.new();
        hosts.as(gtk.Widget).setVisible(0);
        body.append(hosts.as(gtk.Widget));
        const message = label("dim-label");
        body.append(message.as(gtk.Widget));
        root.setChild(body.as(gtk.Widget));
        self.* = .{ .allocator = allocator, .kind = kind, .context = context, .on_action = on_action, .on_refresh = on_refresh, .root = root, .body = body, .title = title, .refresh = refresh, .return_to_editor = return_to_editor, .refresh_signal = 0, .empty = empty, .message = message, .managed_hosts = hosts, .progress = progress };
        _ = gtk.Button.signals.clicked.connect(return_to_editor, *Page, returnToEditor, self, .{});
        self.refresh_signal = gtk.Button.signals.clicked.connect(refresh, *Page, refreshClicked, self, .{});
        _ = gtk.ComboBox.signals.changed.connect(hosts.as(gtk.ComboBox), *Page, remoteChanged, self, .{});
        self.unmap_signal = gtk.Widget.signals.unmap.connect(root.as(gtk.Widget), *Page, unmapped, self, .{});
        return self;
    }

    fn unmapped(_: *gtk.Widget, self: *Page) callconv(.c) void {
        if (self.on_unmap) |callback| callback(self.context);
    }

    pub fn setMessage(self: *Page, message: ?[]const u8) void {
        setLabel(self.allocator, self.message, message orelse "") catch {};
        self.message.as(gtk.Widget).setVisible(@intFromBool(message != null));
    }

    pub fn widget(self: *Page) *gtk.Widget {
        return self.root.as(gtk.Widget);
    }

    fn returnToEditor(_: *gtk.Button, self: *Page) callconv(.c) void {
        self.return_to_editor.as(gtk.Widget).setVisible(0);
        if (self.on_return_to_editor) |callback| callback(self.context);
    }

    pub fn setHostHeader(self: *Page, embedded: bool) void {
        self.has_host_header = embedded;
        self.refresh.as(gtk.Widget).setVisible(@intFromBool(!embedded));
        self.title.as(gtk.Widget).setVisible(@intFromBool(!embedded));
        self.body.as(gtk.Widget).setMarginTop(if (embedded) 0 else 12);
        self.root.setPolicy(.never, if (embedded) .never else .automatic);
        self.root.setPropagateNaturalHeight(@intFromBool(embedded));
        self.root.as(gtk.Widget).setVexpand(@intFromBool(!embedded));
    }

    pub fn inspectionTarget(self: *Page) ?[]const u8 {
        if (self.kind == .local) return "local";
        if (self.pinned_host) |host| return host;
        return std.mem.span(self.managed_hosts.as(gtk.ComboBox).getActiveId()) orelse null;
    }

    pub fn pinHost(self: *Page, id: []const u8) void {
        const next = if (id.len == 0) null else self.allocator.dupeSentinel(u8, id, 0) catch return;
        if (self.pinned_host) |old| self.allocator.free(old);
        self.pinned_host = next;
        self.remote_choices_hash = null;
    }

    pub fn reveal(self: *Page, group_id: []const u8, section: []const u8) void {
        if (self.kind == .remote and group_id.len != 0) {
            const target = self.allocator.dupeSentinel(u8, group_id, 0) catch return;
            defer self.allocator.free(target);
            _ = self.managed_hosts.as(gtk.ComboBox).setActiveId(target);
        }
        for (self.groups.items) |group| {
            if (!std.mem.eql(u8, group.id, group_id)) continue;
            for (group.rows.items) |row| {
                if (!std.mem.eql(u8, row.id, section)) continue;
                for (group.cards.items) |card| {
                    if (card.rows == row.parent) {
                        if (card.details) |button| if (button.as(gtk.Widget).getVisible() != 0) button.setActive(1);
                    }
                }
                row.title.as(gtk.Widget).setFocusable(1);
                _ = row.title.as(gtk.Widget).grabFocus();
                if (std.mem.eql(u8, section, "voice_input_device") or std.mem.eql(u8, section, "voice_account")) {
                    Row.clicked(row.button, row);
                }
                return;
            }
        }
    }

    pub fn deinit(self: *Page) void {
        gobject.signalHandlerDisconnect(self.refresh.as(gobject.Object), self.refresh_signal);
        gobject.signalHandlerDisconnect(self.root.as(gobject.Object), self.unmap_signal);
        for (self.groups.items) |group| group.deinit(self);
        self.groups.deinit(self.allocator);
        if (self.pinned_host) |id| self.allocator.free(id);
        self.root.as(gobject.Object).unref();
        self.allocator.destroy(self);
    }

    pub fn update(self: *Page, projection_json: []const u8, busy: bool) !void {
        const parsed = try std.json.parseFromSlice(Projection, self.allocator, projection_json, .{ .ignore_unknown_fields = true });
        defer parsed.deinit();
        const view = parsed.value;
        try setLabel(self.allocator, self.title, if (self.kind == .local) view.local_title else view.remote_title);
        const refresh_text = try self.allocator.dupeSentinel(u8, view.refresh_label, 0);
        defer self.allocator.free(refresh_text);
        @import("form_controls.zig").describeIconButton(self.refresh.as(gtk.Widget), refresh_text);
        self.progress.setSpinning(@intFromBool(busy));
        self.progress.as(gtk.Widget).setVisible(@intFromBool(busy and !self.has_host_header));
        try setLabel(self.allocator, self.empty, view.empty_remote_label);
        self.empty.as(gtk.Widget).setVisible(@intFromBool(self.kind == .remote and (if (self.pinned_host) |id| !includesHost(view.remote, id) else view.remote.len == 0)));
        for (self.groups.items) |group| group.seen = false;
        var previous: ?*gtk.Widget = self.empty.as(gtk.Widget);
        if (self.kind == .local) {
            const group = try self.groupFor("");
            try group.update(self, "", view.local, view.capability_sections, view.dictate_card);
            self.body.reorderChildAfter(group.root.as(gtk.Widget), previous);
        } else {
            const setup = try self.groupFor("remote_setup");
            try setup.update(self, "", view.remote_setup, .{}, null);
            self.body.reorderChildAfter(setup.root.as(gtk.Widget), previous);
            self.body.reorderChildAfter(self.managed_hosts.as(gtk.Widget), setup.root.as(gtk.Widget));
            previous = self.managed_hosts.as(gtk.Widget);
            for (view.remote) |host| {
                if (self.pinned_host) |id| if (!std.mem.eql(u8, id, host.id)) continue;
                const group = try self.groupFor(host.id);
                if (self.has_host_header) {
                    var rows: std.ArrayListUnmanaged(RowView) = .empty;
                    defer rows.deinit(self.allocator);
                    for (host.rows) |row| {
                        const hidden = for (view.remote_settings_hidden_rows) |id| {
                            if (std.mem.eql(u8, id, row.id)) break true;
                        } else false;
                        if (!hidden) try rows.append(self.allocator, row);
                    }
                    try group.update(self, "", rows.items, view.capability_sections, null);
                } else try group.update(self, host.name, host.rows, view.capability_sections, null);
                self.body.reorderChildAfter(group.root.as(gtk.Widget), previous);
                previous = group.root.as(gtk.Widget);
            }
        }
        var index: usize = 0;
        while (index < self.groups.items.len) {
            const group = self.groups.items[index];
            if (group.seen) {
                index += 1;
                continue;
            }
            // A transiently absent target must not destroy its unsaved editor.
            if (group.hasEditor()) {
                for (group.rows.items) |row| row.disableAction(self);
                index += 1;
            } else {
                _ = self.groups.orderedRemove(index);
                group.deinit(self);
            }
        }
        if (self.kind == .remote) try self.updateRemoteChoices(view);
    }

    fn includesHost(hosts: []const GroupView, id: []const u8) bool {
        for (hosts) |host| if (std.mem.eql(u8, host.id, id)) return true;
        return false;
    }

    fn updateRemoteChoices(self: *Page, view: Projection) !void {
        var hash = std.hash.Wyhash.init(0);
        for (view.remote) |host| {
            hash.update(host.id);
            hash.update(host.name);
        }
        const signature = hash.final();
        if (self.remote_choices_hash == signature) {
            self.applyRemoteSelection();
            return;
        }
        const previous_host = try self.activeChoice(self.managed_hosts);
        defer self.allocator.free(previous_host);
        self.managed_hosts.removeAll();
        for (view.remote) |host| try self.appendChoice(self.managed_hosts, host.id, host.name);
        const combo = self.managed_hosts.as(gtk.ComboBox);
        if (combo.setActiveId(previous_host) == 0) combo.setActive(0);
        self.managed_hosts.as(gtk.Widget).setVisible(@intFromBool(self.pinned_host == null and view.remote.len > 0));
        self.remote_choices_hash = signature;
        self.applyRemoteSelection();
    }

    fn activeChoice(self: *Page, combo: *gtk.ComboBoxText) ![:0]u8 {
        const active = combo.as(gtk.ComboBox).getActiveId();
        return self.allocator.dupeSentinel(u8, std.mem.span(active) orelse "", 0);
    }

    fn appendChoice(self: *Page, combo: *gtk.ComboBoxText, id: []const u8, title: []const u8) !void {
        const id_z = try self.allocator.dupeSentinel(u8, id, 0);
        defer self.allocator.free(id_z);
        const title_z = try self.allocator.dupeSentinel(u8, title, 0);
        defer self.allocator.free(title_z);
        combo.append(id_z, title_z);
    }

    fn applyRemoteSelection(self: *Page) void {
        const host = if (self.pinned_host) |id| id else std.mem.span(self.managed_hosts.as(gtk.ComboBox).getActiveId()) orelse "";
        for (self.groups.items) |group| {
            if (std.mem.eql(u8, group.id, "remote_setup")) {
                group.root.as(gtk.Widget).setVisible(@intFromBool(self.pinned_host == null));
            } else {
                const selected = std.mem.eql(u8, host, group.id);
                group.root.as(gtk.Widget).setVisible(@intFromBool(selected or (self.pinned_host == null and !group.seen and group.hasEditor())));
            }
        }
    }

    fn remoteChanged(_: *gtk.ComboBox, self: *Page) callconv(.c) void {
        self.applyRemoteSelection();
    }

    /// Local group_id is empty; remote group_id is the shared projection's host id.
    /// The caller owns editor semantics; this slot merely parents an existing widget.
    pub fn setEditor(self: *Page, group_id: []const u8, row_id: []const u8, editor: *gtk.Widget, close_label: ?[:0]const u8) !void {
        for (self.groups.items) |group| {
            if (!std.mem.eql(u8, group.id, group_id)) continue;
            for (group.rows.items) |row| {
                if (!std.mem.eql(u8, row.id, row_id)) continue;
                if (row.editor == editor) return;
                if (editor.getParent() != null) return error.EditorAlreadyParented;
                if (row.editor) |old| row.editor_box.remove(old);
                row.editor = editor;
                row.editor_box.append(editor);
                row.editor_box.as(gtk.Widget).setVisible(1);
                if (close_label) |title| row.editor_close.setLabel(title);
                row.editor_close.as(gtk.Widget).setVisible(@intFromBool(close_label != null));
                return;
            }
        }
        return error.DiagnosticRowNotFound;
    }

    pub fn detachEditor(self: *Page, child: *gtk.Widget) void {
        for (self.groups.items) |group| for (group.rows.items) |row| {
            if (row.editor == child) {
                row.editor_box.remove(child); row.editor = null;
                row.editor_box.as(gtk.Widget).setVisible(0); row.editor_close.as(gtk.Widget).setVisible(0);
            }
        };
    }

    fn groupFor(self: *Page, id: []const u8) !*Group {
        for (self.groups.items) |group| if (std.mem.eql(u8, group.id, id)) return group;
        try self.groups.ensureUnusedCapacity(self.allocator, 1);
        const group = try Group.create(self, id);
        self.groups.appendAssumeCapacity(group);
        self.body.append(group.root.as(gtk.Widget));
        return group;
    }

    fn refreshClicked(_: *gtk.Button, self: *Page) callconv(.c) void {
        self.on_refresh(self.context);
    }
};

const CapabilityCard = struct {
    header: *gtk.Box,
    status: ?*gtk.Label,
    divider: ?*gtk.Separator,
    details: ?*gtk.ToggleButton,
    details_status: ?*gtk.Label,
    title: []u8,
    root: *gtk.Box,
    rows: *gtk.Box,
    last_row: ?*gtk.Widget = null,
};

const Group = struct {
    id: []u8,
    root: *gtk.Box,
    title: *gtk.Label,
    rows_box: *gtk.Box,
    rows: std.ArrayListUnmanaged(*Row) = .empty,
    cards: std.ArrayListUnmanaged(CapabilityCard) = .empty,
    seen: bool = false,

    fn create(page: *Page, id: []const u8) !*Group {
        const owned = try page.allocator.dupe(u8, id);
        errdefer page.allocator.free(owned);
        const self = try page.allocator.create(Group);
        const root = gtk.Box.new(.vertical, 8);
        _ = root.as(gobject.Object).refSink();
        const title = label("heading");
        const rows_box = gtk.Box.new(.vertical, 10);
        root.append(title.as(gtk.Widget));
        root.append(rows_box.as(gtk.Widget));
        self.* = .{ .id = owned, .root = root, .title = title, .rows_box = rows_box };
        return self;
    }

    fn deinit(self: *Group, page: *Page) void {
        for (self.rows.items) |row| row.deinit(page);
        self.rows.deinit(page.allocator);
        for (self.cards.items) |card| page.allocator.free(card.title);
        self.cards.deinit(page.allocator);
        page.body.remove(self.root.as(gtk.Widget));
        self.root.as(gobject.Object).unref();
        page.allocator.free(self.id);
        page.allocator.destroy(self);
    }

    fn hasEditor(self: *Group) bool {
        for (self.rows.items) |row| if (row.editor != null) return true;
        return false;
    }

    fn findOrCreateCard(self: *Group, page: *Page, title: []const u8) !*CapabilityCard {
        for (self.cards.items) |*card| if (std.mem.eql(u8, card.title, title)) return card;
        try self.cards.ensureUnusedCapacity(page.allocator, 1);
        const owned_title = try page.allocator.dupe(u8, title);
        errdefer page.allocator.free(owned_title);
        const root = gtk.Box.new(.vertical, 4);
        root.as(gtk.Widget).addCssClass("card");
        const body = gtk.Box.new(.vertical, 4);
        const is_dictate = std.mem.eql(u8, title, "Dictate");
        if (!is_dictate) margins(body.as(gtk.Widget), 12);
        const heading = label("heading");
        try setLabel(page.allocator, heading, title);
        const rows = gtk.Box.new(.vertical, 8);
        var details: ?*gtk.ToggleButton = null;
        const plain_header = gtk.Box.new(.horizontal, 8);
        heading.as(gtk.Widget).setHexpand(1);
        plain_header.append(heading.as(gtk.Widget));
        body.append(plain_header.as(gtk.Widget));
        var plain_status: ?*gtk.Label = null;
        var divider: ?*gtk.Separator = null;
        var details_status: ?*gtk.Label = null;
        if (is_dictate) {
            root.as(gtk.Widget).addCssClass("station-dictate-setup-card");
            body.setSpacing(0);
            plain_header.as(gtk.Widget).setSizeRequest(-1, 48);
            plain_header.as(gtk.Widget).setMarginStart(16);
            plain_header.as(gtk.Widget).setMarginEnd(16);
            rows.as(gtk.Widget).setMarginStart(16);
            rows.as(gtk.Widget).setMarginEnd(16);
            rows.as(gtk.Widget).setMarginBottom(12);
            const trailing = label("dim-label");
            trailing.setXalign(1);
            plain_header.append(trailing.as(gtk.Widget));
            plain_status = trailing;
            const header = gtk.Box.new(.horizontal, 6);
            const name = label("heading");
            try setLabel(page.allocator, name, title);
            name.as(gtk.Widget).setHexpand(1);
            header.append(name.as(gtk.Widget));
            const check = gtk.Image.newFromIconName("emblem-ok-symbolic");
            check.as(gtk.Widget).setValign(.center);
            check.as(gtk.Widget).addCssClass("success");
            header.append(check.as(gtk.Widget));
            const status = label("success");
            status.setWrap(0);
            details_status = status;
            header.append(status.as(gtk.Widget));
            const chevron = gtk.Image.newFromIconName("pan-end-symbolic");
            header.append(chevron.as(gtk.Widget));
            const button = gtk.ToggleButton.new();
            details = button;
            button.as(gtk.Widget).addCssClass("station-dictate-disclosure");
            button.as(gtk.Widget).setSizeRequest(-1, 48);
            header.as(gtk.Widget).setMarginStart(16);
            header.as(gtk.Widget).setMarginEnd(16);
            button.as(gtk.Button).setChild(header.as(gtk.Widget));
            button.as(gtk.Widget).addCssClass("flat");
            button.as(gtk.Widget).setVisible(0);
            body.append(button.as(gtk.Widget));
            _ = gtk.ToggleButton.signals.toggled.connect(button, *gtk.Box, toggleDetails, rows, .{});
            _ = gtk.ToggleButton.signals.toggled.connect(button, *gtk.Image, updateChevron, chevron, .{});
        }
        if (plain_status != null) {
            divider = gtk.Separator.new(.horizontal);
            rows.prepend(divider.?.as(gtk.Widget));
        }
        body.append(rows.as(gtk.Widget));
        root.append(body.as(gtk.Widget));
        self.rows_box.append(root.as(gtk.Widget));
        self.cards.appendAssumeCapacity(.{ .title = owned_title, .header = plain_header, .status = plain_status, .divider = divider, .details = details, .details_status = details_status, .root = root, .rows = rows });
        return &self.cards.items[self.cards.items.len - 1];
    }

    fn updateChevron(button: *gtk.ToggleButton, chevron: *gtk.Image) callconv(.c) void {
        chevron.setFromIconName(if (button.getActive() != 0) "pan-down-symbolic" else "pan-end-symbolic");
    }

    fn toggleDetails(button: *gtk.ToggleButton, rows: *gtk.Box) callconv(.c) void {
        rows.as(gtk.Widget).setVisible(button.getActive());
    }

    fn update(self: *Group, page: *Page, name: []const u8, views: []const RowView, sections: CapabilitySections, dictate: ?DictateCard) !void {
        self.seen = true;
        try setLabel(page.allocator, self.title, name);
        self.title.as(gtk.Widget).setVisible(@intFromBool(name.len != 0));
        for (self.rows.items) |row| row.seen = false;
        for (self.cards.items) |*card| card.last_row = null;
        var previous: ?*gtk.Widget = null;
        for (views) |view| {
            const optional_card = if (sections.map.get(view.id)) |title| try self.findOrCreateCard(page, title) else null;
            const is_dictate = optional_card != null and std.mem.eql(u8, optional_card.?.title, "Dictate");
            const parent = if (optional_card) |card| card.rows else self.rows_box;
            // Keep the short CLI and tmux install buttons beside the check.
            // The running Pane action and longer repair labels use the next line.
            const inline_install = optional_card != null and !is_dictate and view.action_label != null and
                (std.mem.eql(u8, view.state, "not_enabled") or
                (std.mem.eql(u8, view.id, "tmux") and std.mem.eql(u8, view.state, "missing")));
            const existing: ?*Row = for (self.rows.items) |row| {
                if (row.inline_install == inline_install and std.mem.eql(u8, row.id, view.id)) break row;
            } else null;
            const row = existing orelse blk: {
                try self.rows.ensureUnusedCapacity(page.allocator, 1);
                const created = try Row.create(page, self.id, view.id, parent, optional_card == null, view.title.len == 0, inline_install);
                self.rows.appendAssumeCapacity(created);
                parent.append(created.root.as(gtk.Widget));
                break :blk created;
            };
            try row.update(page, view);
            if (is_dictate) if (dictate) |setup| {
                const card = optional_card.?;
                if (card.last_row == null) {
                    try setLabel(page.allocator, card.status.?, setup.status);
                    try setLabel(page.allocator, card.details_status.?, setup.status);
                    card.header.as(gtk.Widget).setVisible(@intFromBool(!setup.verified));
                    const details = card.details.?;
                    if ((details.as(gtk.Widget).getVisible() != 0) != setup.verified) {
                        details.setActive(0);
                        details.as(gtk.Widget).setVisible(@intFromBool(setup.verified));
                        card.rows.as(gtk.Widget).setVisible(@intFromBool(!setup.verified));
                    }
                }
                var visible = true;
                for (setup.hidden_rows) |id| if (std.mem.eql(u8, id, view.id)) {
                    visible = false;
                    break;
                };
                row.root.as(gtk.Widget).setVisible(@intFromBool(visible or row.editor != null));
                row.icon.as(gtk.Widget).setVisible(@intFromBool(std.mem.eql(u8, view.state, "ready")));
                if (row.summary) |summary| {
                    const inline_value = setup.verified and std.mem.eql(u8, view.state, "ready") and
                        (std.mem.eql(u8, view.id, "voice_microphone") or std.mem.eql(u8, view.id, "voice_service"));
                    summary.as(gtk.Orientable).setOrientation(if (inline_value) .horizontal else .vertical);
                    row.detail.setXalign(if (inline_value) 1 else 0);
                }
                if (std.mem.eql(u8, view.id, "voice_trial")) {
                    if (row.trial_divider) |divider| divider.as(gtk.Widget).setVisible(@intFromBool(setup.verified));
                    row.title.as(gtk.Widget).setVisible(@intFromBool(setup.verified));
                    row.summary.?.as(gtk.Widget).getParent().?.setVisible(@intFromBool(setup.verified or view.detail.len != 0));
                }
                if (row.listen) |listen| {
                    listen.as(gtk.Widget).setVisible(@intFromBool(setup.saved_trial_id != null));
                    if (row.listen_id) |old| page.allocator.free(old);
                    row.listen_id = null;
                    if (setup.saved_trial_id) |id| row.listen_id = try page.allocator.dupe(u8,id);
                }
                const has_listen = row.listen != null and setup.saved_trial_id != null;
                row.actions.as(gtk.Widget).setVisible(@intFromBool(view.action_label != null or has_listen));
                if (row.recheck) |button| {
                    button.setLabel(if (setup.account_checking) "Checking…" else "Recheck");
                    button.as(gtk.Widget).setSensitive(@intFromBool(!setup.account_checking));
                }
                if (std.mem.eql(u8, setup.primary_row orelse "", view.id))
                    row.button.as(gtk.Widget).addCssClass("suggested-action")
                else row.button.as(gtk.Widget).removeCssClass("suggested-action");
            };
            const widget = row.root.as(gtk.Widget);
            if (optional_card) |card| {
                if (card.last_row == null) {
                    if (card.root.as(gtk.Widget).getPrevSibling() != previous) self.rows_box.reorderChildAfter(card.root.as(gtk.Widget), previous);
                    previous = card.root.as(gtk.Widget);
                }
                const position = card.last_row orelse if (card.divider) |d| d.as(gtk.Widget) else null;
                if (widget.getPrevSibling() != position) card.rows.reorderChildAfter(widget, position);
                card.last_row = widget;
            } else {
                if (widget.getPrevSibling() != previous) self.rows_box.reorderChildAfter(widget, previous);
                previous = widget;
            }
        }
        var index: usize = 0;
        while (index < self.rows.items.len) {
            const row = self.rows.items[index];
            if (row.seen) {
                index += 1;
                continue;
            }
            if (row.editor != null) {
                row.disableAction(page);
                index += 1;
            } else {
                _ = self.rows.orderedRemove(index);
                row.deinit(page);
            }
        }
        for (self.cards.items) |card| {
            card.root.as(gtk.Widget).setVisible(@intFromBool(card.last_row != null));
        }
    }
};

const Row = struct {
    page: *Page,
    group_id: []const u8,
    id: []u8,
    root: *gtk.Box,
    parent: *gtk.Box,
    title: *gtk.Label,
    detail: *gtk.Label,
    explanation: *gtk.Label,
    icon: *gtk.Image,
    button: *gtk.Button,
    signal: c_ulong,
    action: ?[]u8 = null,
    summary: ?*gtk.Box,
    actions: *gtk.Box,
    inline_install: bool,
    editor_box: *gtk.Box,
    editor_close: *gtk.Button,
    trial_divider: ?*gtk.Separator = null,
    listen_id: ?[]u8 = null,
    listen: ?*gtk.Button = null,
    recheck: ?*gtk.Button = null,
    editor: ?*gtk.Widget = null,
    seen: bool = false,

    fn create(page: *Page, group_id: []const u8, id: []const u8, parent: *gtk.Box, standalone: bool, link: bool, inline_install: bool) !*Row {
        const owned = try page.allocator.dupe(u8, id);
        errdefer page.allocator.free(owned);
        const self = try page.allocator.create(Row);
        const root = gtk.Box.new(.vertical, 8);
        _ = root.as(gobject.Object).refSink();
        if (standalone) root.as(gtk.Widget).addCssClass("card");
        const content = gtk.Box.new(.vertical, 8);
        if (standalone) margins(content.as(gtk.Widget), 12);
        root.append(content.as(gtk.Widget));
        const heading = gtk.Box.new(.horizontal, if (inline_install) 4 else 8);
        const icon = gtk.Image.newFromIconName("dialog-question-symbolic");
        icon.as(gtk.Widget).setValign(.start);
        const title = label("heading");
        title.as(gtk.Widget).setHexpand(1);
        heading.append(icon.as(gtk.Widget));
        content.append(heading.as(gtk.Widget));
        const detail = label("dim-label");
        detail.setSelectable(1);
        const trailing_action = std.mem.eql(u8, id, "voice_input_device") or std.mem.eql(u8, id, "voice_account");
        if (trailing_action) content.setSpacing(2);
        var summary: ?*gtk.Box = null;
        const compact = (!standalone and !std.mem.startsWith(u8, id, "voice_")) or std.mem.eql(u8, id, "station_host");
        const explanation = label("dim-label");
        explanation.setSelectable(1);
        explanation.as(gtk.Widget).setVisible(0);
        explanation.as(gtk.Widget).setMarginStart(24);
        if (compact) {
            content.setSpacing(5);
            heading.as(gtk.Widget).setSizeRequest(-1, 24);
            icon.as(gtk.Widget).setValign(.center);
            if (!standalone) title.as(gtk.Widget).removeCssClass("heading");
            title.setWrap(0);
            heading.append(title.as(gtk.Widget));
            detail.setXalign(1);
            heading.append(detail.as(gtk.Widget));
        } else if (std.mem.startsWith(u8, id, "voice_") and !standalone) {
            const text = gtk.Box.new(.vertical, 2);
            text.as(gtk.Widget).setHexpand(1);
            text.append(title.as(gtk.Widget));
            if (trailing_action) {
                detail.as(gtk.Widget).setMarginStart(24);
                content.append(detail.as(gtk.Widget));
            } else text.append(detail.as(gtk.Widget));
            heading.append(text.as(gtk.Widget));
            summary = text;
        } else {
            heading.append(title.as(gtk.Widget));
            content.append(detail.as(gtk.Widget));
        }
        content.append(explanation.as(gtk.Widget));
        const button = gtk.Button.new();
        button.as(gtk.Widget).setHalign(.start);
        if (std.mem.eql(u8, id, "voice_input_device")) {
            button.as(gtk.Widget).addCssClass("flat");
            button.as(gtk.Widget).addCssClass("station-setup-link");
        }
        const actions = gtk.Box.new(.horizontal,6);
        if (compact and link) {
            button.as(gtk.Widget).addCssClass("flat");
            button.as(gtk.Widget).addCssClass("station-setup-link");
            actions.as(gtk.Widget).setHexpand(1);
            if (std.mem.eql(u8, id, "manage_endpoints")) content.prepend(gtk.Separator.new(.horizontal).as(gtk.Widget));
            heading.prepend(actions.as(gtk.Widget));
            heading.append(gtk.Image.newFromIconName("go-next-symbolic").as(gtk.Widget));
        } else if (inline_install or std.mem.eql(u8,id,"voice_input_device")) heading.append(actions.as(gtk.Widget))
        else {
            if (compact) actions.as(gtk.Widget).setMarginStart(24);
            content.append(actions.as(gtk.Widget));
        }
        actions.append(button.as(gtk.Widget));
        const editor_box = gtk.Box.new(.vertical, 8);
        editor_box.as(gtk.Widget).setVisible(0);
        content.append(editor_box.as(gtk.Widget));
        const editor_close = gtk.Button.newWithLabel("Close details");
        editor_close.as(gtk.Widget).setVisible(0);
        content.append(editor_close.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(editor_close, *Row, closeEditor, self, .{});
        self.* = .{ .page = page, .group_id = group_id, .id = owned, .root = root, .parent = parent, .title = title, .detail = detail, .explanation = explanation, .icon = icon, .button = button, .signal = 0, .actions = actions, .inline_install = inline_install, .summary = summary, .editor_box = editor_box, .editor_close = editor_close };
        if (std.mem.eql(u8,id,"voice_trial")) {
            const divider = gtk.Separator.new(.horizontal);
            divider.as(gtk.Widget).setVisible(0);
            content.prepend(divider.as(gtk.Widget));
            self.trial_divider = divider;
            const listen = gtk.Button.newWithLabel("Listen");
            listen.as(gtk.Widget).setVisible(0);
            actions.append(listen.as(gtk.Widget));
            _ = gtk.Button.signals.clicked.connect(listen, *Row, listenClicked, self, .{});
            self.listen = listen;
        }
        if (std.mem.eql(u8, id, "voice_account")) {
            const recheck = gtk.Button.newWithLabel("Recheck");
            recheck.as(gtk.Widget).setHalign(.start);
            recheck.as(gtk.Widget).addCssClass("flat");
            recheck.as(gtk.Widget).addCssClass("station-setup-link");
            heading.append(recheck.as(gtk.Widget));
            _ = gtk.Button.signals.clicked.connect(recheck, *Row, recheckAccount, self, .{});
            self.recheck = recheck;
        }
        self.signal = gtk.Button.signals.clicked.connect(button, *Row, clicked, self, .{});
        return self;
    }

    fn deinit(self: *Row, page: *Page) void {
        gobject.signalHandlerDisconnect(self.button.as(gobject.Object), self.signal);
        self.parent.remove(self.root.as(gtk.Widget));
        self.root.as(gobject.Object).unref();
        if (self.action) |action| page.allocator.free(action);
        if (self.listen_id) |id| page.allocator.free(id);
        page.allocator.free(self.id);
        page.allocator.destroy(self);
    }

    fn disableAction(self: *Row, page: *Page) void {
        self.button.as(gtk.Widget).setSensitive(0);
        if (self.action) |action| page.allocator.free(action);
        self.action = null;
    }

    fn update(self: *Row, page: *Page, view: RowView) !void {
        const action = if (view.action) |value| try std.json.Stringify.valueAlloc(page.allocator, value, .{}) else null;
        errdefer if (action) |bytes| page.allocator.free(bytes);
        try setLabel(page.allocator, self.title, view.title);
        try setLabel(page.allocator, self.detail, view.detail);
        const button_text = try page.allocator.dupeSentinel(u8, view.action_label orelse "", 0);
        defer page.allocator.free(button_text);
        const compact_label = self.inline_install and std.mem.eql(u8, view.state, "not_enabled");
        const caption: [:0]const u8 = if (compact_label) "Install…" else button_text;
        if (self.button.getLabel() == null or !std.mem.eql(u8, std.mem.span(self.button.getLabel().?), caption)) {
            self.button.setLabel(caption);
            if (compact_label) {
                // GTK's default child label takes precedence over the accessible name.
                self.button.as(gtk.Accessible).resetRelation(.labelled_by);
                @import("form_controls.zig").describeIconButton(self.button.as(gtk.Widget), button_text);
            }
        }
        self.icon.setFromIconName(stateIcon(view.state));
        for ([_][*:0]const u8{ "success", "warning", "error", "dim-label" }) |css| self.icon.as(gtk.Widget).removeCssClass(css);
        self.icon.as(gtk.Widget).addCssClass(if (std.mem.eql(u8, view.state, "ready")) "success" else if (std.mem.eql(u8, view.state, "missing") or std.mem.eql(u8, view.state, "needs_attention")) "warning" else "dim-label");
        self.button.as(gtk.Widget).setVisible(@intFromBool(button_text.len > 0));
        self.button.as(gtk.Widget).setSensitive(@intFromBool(action != null));
        if (!std.mem.startsWith(u8, view.id, "voice_")) {
            const link = view.title.len == 0;
            try setLabel(page.allocator, self.explanation, view.explanation orelse "");
            self.explanation.as(gtk.Widget).setVisible(@intFromBool(view.explanation != null));
            self.title.as(gtk.Widget).setVisible(@intFromBool(!link));
            self.icon.as(gtk.Widget).setVisible(@intFromBool(!link));
            self.detail.as(gtk.Widget).setVisible(@intFromBool(view.detail.len != 0));
            self.actions.as(gtk.Widget).setVisible(@intFromBool(button_text.len > 0));
            if (std.mem.eql(u8, view.state, "missing") or view.explanation != null) self.button.as(gtk.Widget).addCssClass("suggested-action")
            else self.button.as(gtk.Widget).removeCssClass("suggested-action");
        }
        if (self.action) |old| page.allocator.free(old);
        self.action = action;
        self.seen = true;
    }

    fn listenClicked(button: *gtk.Button,self: *Row) callconv(.c) void {
        _ = button;
        const id = self.listen_id orelse return;
        const allocator = self.page.allocator;
        const action = std.fmt.allocPrint(allocator,"listen:{s}",.{id}) catch return;
        defer allocator.free(action);
        self.page.on_action(self.page.context,self.group_id,self.id,action);
    }
    fn recheckAccount(_: *gtk.Button, self: *Row) callconv(.c) void {
        self.page.on_action(self.page.context, self.group_id, self.id, "recheck_voice_account");
    }

    fn closeEditor(_: *gtk.Button, self: *Row) callconv(.c) void {
        if (self.page.on_editor_close) |close| close(self.page.context, self.group_id, self.id);
    }
    fn clicked(_: *gtk.Button, self: *Row) callconv(.c) void {
        // The callback can replace this projection or close the entire page.
        const allocator = self.page.allocator;
        const action = allocator.dupe(u8, self.action orelse return) catch return;
        defer allocator.free(action);
        const callback = self.page.on_action;
        const context = self.page.context;
        callback(context, self.group_id, self.id, action);
    }
};

fn stateIcon(state: []const u8) [*:0]const u8 {
    if (std.mem.eql(u8, state, "ready")) return "emblem-ok-symbolic";
    if (std.mem.eql(u8, state, "busy")) return "content-loading-symbolic";
    if (std.mem.eql(u8, state, "offline")) return "network-offline-symbolic";
    if (std.mem.eql(u8, state, "missing") or std.mem.eql(u8, state, "needs_attention")) return "dialog-warning-symbolic";
    if (std.mem.eql(u8, state, "not_enabled")) return "list-add-symbolic";
    return "dialog-question-symbolic";
}
fn label(css: [*:0]const u8) *gtk.Label {
    const result = gtk.Label.new("");
    result.setXalign(0);
    result.setWrap(1);
    result.setWrapMode(.word_char);
    result.as(gtk.Widget).addCssClass(css);
    return result;
}
fn setLabel(allocator: std.mem.Allocator, target: *gtk.Label, value: []const u8) !void {
    if (std.mem.eql(u8, std.mem.span(target.getLabel()), value)) return;
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setLabel(text);
}
fn margins(widget: *gtk.Widget, value: c_int) void {
    widget.setMarginTop(value);
    widget.setMarginBottom(value);
    widget.setMarginStart(value);
    widget.setMarginEnd(value);
}
