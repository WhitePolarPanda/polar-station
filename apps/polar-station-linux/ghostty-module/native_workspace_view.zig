//! Read-only join of one accepted native Workspace and Host Session facts.
const std = @import("std");
const controller_model = @import("control_center/model.zig");
const renderpkg = @import("workspace_rendering.zig");
const session_runtime = @import("session_runtime.zig");

const ffi = @import("polar_station_c");
pub const Source = ?*ffi.StationWorkspaceSource;

fn slice(t: ffi.StationRowText) []const u8 {
    return if (t.len == 0) "" else t.data[0..t.len];
}

fn optional(a: std.mem.Allocator, t: ffi.StationRowText) !?[]const u8 {
    return if (t.data == null) null else try a.dupe(u8, slice(t));
}

fn copyRow(a: std.mem.Allocator, r: ffi.StationPaneRow) !controller_model.PaneChoice {
    return .{
        .id = try a.dupe(u8, slice(r.id)),
        .title = try a.dupe(u8, slice(r.title)),
        .label = try a.dupe(u8, slice(r.label)),
        .icon_path = try a.dupeSentinel(u8, slice(r.icon_path), 0),
        .kind = try a.dupe(u8, slice(r.kind)),
        .visibility_label = try a.dupeSentinel(u8, slice(r.visibility_label), 0),
        .hidden = r.hidden,
        .can_toggle = r.can_toggle,
        .file = r.file,
        .number = r.number,
        .up = if (r.up == std.math.maxInt(u32)) null else r.up,
        .down = if (r.down == std.math.maxInt(u32)) null else r.down,
        .replacement = try optional(a, r.replacement),
        .host = try optional(a, r.host),
        .cwd = try optional(a, r.cwd),
        .preview = try optional(a, r.preview),
        .project = try optional(a, r.project),
        .updated_at = if (r.updated_at > 0) r.updated_at else null,
        .session_name = try optional(a, r.session_name),
        .remote = r.remote,
        .transport = switch (r.transport) {
            1 => .online,
            2 => .offline,
            3 => .recovering,
            else => null,
        },
    };
}

const Input = struct {
    arena: std.mem.Allocator,
    bytes: std.ArrayList(u8) = .empty,
    records: std.ArrayList(ffi.StationRowBinding) = .empty,

    fn span(self: *Input, value: ?[]const u8) !ffi.StationRowSpan {
        const s = value orelse return .{ .offset = 0, .length = 0 };
        const offset = self.bytes.items.len;
        try self.bytes.appendSlice(self.arena, s);
        return .{ .offset = @intCast(offset), .length = @intCast(s.len) };
    }

    fn add(self: *Input, tab: renderpkg.Tab) !void {
        const name = try self.span(tab.id);
        for (tab.panes) |pane| {
            var item = std.mem.zeroes(ffi.StationRowBinding);
            item.id = try self.span(pane.id);
            item.tab = name;
            item.hidden = pane.hidden;
            if (pane.content) |content| {
                item.kind = try self.span(@tagName(content.kind));
                if (content.location) |location| {
                    item.host = try self.span(location.target_id);
                    item.cwd = try self.span(location.path);
                } else item.host = try self.span(content.target_id);
            } else {
                item.target = try self.span(pane.execution_target_id);
                item.session = try self.span(pane.tmux_session_id);
                if (pane.source) |src| item.thread = try self.span(src.original_agent_id);
            }
            try self.records.append(self.arena, item);
        }
    }
};

// A switcher is a one-tab, short-lived consumer. Its scratch arena outlives the batch.
pub fn paneChoices(arena: std.mem.Allocator, tab: renderpkg.Tab, source: Source) ![]const controller_model.PaneChoice {
    if (tab.panes.len == 0) return &.{};
    var input = Input{ .arena = arena };
    try input.add(tab);
    const handle = ffi.polar_station_workspace_view_new(source) orelse return error.InvalidPane;
    defer ffi.polar_station_workspace_view_free(handle);
    var changes: ffi.StationRowChanges = undefined;
    const batch = ffi.polar_station_workspace_read(handle, 0, true, input.records.items.ptr, input.records.items.len, input.bytes.items.ptr, input.bytes.items.len, &changes) orelse return error.InvalidPane;
    defer ffi.polar_station_workspace_batch_free(batch);
    if (changes.count != tab.panes.len) return error.InvalidPane;
    const rows = try arena.alloc(controller_model.PaneChoice, changes.count);
    for (changes.rows[0..changes.count], rows) |r, *row| row.* = try copyRow(arena, r);
    return rows;
}

const Slot = struct {
    storage: std.heap.ArenaAllocator,
    value: controller_model.PaneChoice,
};

const TabRows = struct {
    card_fingerprint: ?u64 = null,
    changed_at: u64 = 0,
    slots: [9]?Slot = @splat(null),
    fn release(self: *TabRows) void {
        for (&self.slots) |*slot| if (slot.*) |*s| s.storage.deinit();
        self.* = .{};
    }
};

// Persistent storage is bounded by the visible tab set. Each row has an independent
// lifetime so refreshing one terminal never retains its previous text or its batch.
pub const View = struct {
    handle: ?*ffi.StationWorkspaceView = null,
    source: Source = null,
    generation: u64 = 0,
    sequence: u64 = 0,
    revision: u64 = 0,
    expanded: bool = false,
    selected_slot: ?usize = null,
    workspace_id: []const u8 = "",
    fingerprint: []const u8 = "",
    tabs: std.StringHashMapUnmanaged(TabRows) = .empty,
    const owner = std.heap.c_allocator;

    pub fn close(self: *View) void {
        ffi.polar_station_workspace_view_free(self.handle);
        var it = self.tabs.iterator();
        while (it.next()) |entry| {
            entry.value_ptr.release();
            owner.free(entry.key_ptr.*);
        }
        self.tabs.deinit(owner);
        owner.free(self.workspace_id);
        owner.free(self.fingerprint);
        self.* = .{};
    }

    pub fn refresh(self: *View, arena: std.mem.Allocator, snapshot: renderpkg.Snapshot, source: Source, expanded: bool) !void {
        if (self.source != source) self.close();
        errdefer self.close();
        if (self.handle == null) {
            self.handle = ffi.polar_station_workspace_view_new(source) orelse return error.InvalidPane;
            self.source = source;
        }
        const replace = self.sequence == 0 or self.revision != snapshot.workspace_revision or self.expanded != expanded or self.selected_slot != snapshot.selectedSlot() or
            !std.mem.eql(u8, self.workspace_id, snapshot.workspace_id) or snapshot.snapshot_fingerprint.len == 0 or
            !std.mem.eql(u8, self.fingerprint, snapshot.snapshot_fingerprint);
        var input = Input{ .arena = arena };
        if (replace) {
            var wanted: std.StringHashMapUnmanaged(usize) = .empty;
            for (snapshot.tabs) |tab| {
                if (tab.folded and !expanded and !std.mem.eql(u8, tab.id, snapshot.selected_tab_id)) continue;
                try input.add(tab);
                try wanted.put(arena, tab.id, tab.panes.len);
            }
            var remove: std.ArrayList([]const u8) = .empty;
            var it = self.tabs.iterator();
            while (it.next()) |entry| {
                entry.value_ptr.card_fingerprint = null;
                if (wanted.get(entry.key_ptr.*)) |n| {
                    if (n > 9) return error.InvalidPane;
                    for (entry.value_ptr.slots[n..]) |*slot| {
                        if (slot.*) |*s| s.storage.deinit();
                        slot.* = null;
                    }
                } else try remove.append(arena, entry.key_ptr.*);
            }
            for (remove.items) |id| {
                self.tabs.getPtr(id).?.release();
                _ = self.tabs.remove(id);
                owner.free(id);
            }
            const name = try owner.dupe(u8, snapshot.workspace_id);
            owner.free(self.workspace_id);
            self.workspace_id = name;
            const fingerprint = try owner.dupe(u8, snapshot.snapshot_fingerprint);
            owner.free(self.fingerprint);
            self.fingerprint = fingerprint;
            self.expanded = expanded;
            self.selected_slot = snapshot.selectedSlot();
            self.revision = snapshot.workspace_revision;
        }
        var changes: ffi.StationRowChanges = undefined;
        const batch = ffi.polar_station_workspace_read(self.handle, self.sequence, replace, input.records.items.ptr, input.records.items.len, input.bytes.items.ptr, input.bytes.items.len, &changes) orelse return error.InvalidPane;
        defer ffi.polar_station_workspace_batch_free(batch);
        if ((self.generation != 0 and self.generation != changes.generation) or
            (!changes.reset and (changes.start != self.sequence or changes.end < self.sequence))) return error.InvalidPane;
        for (changes.rows[0..changes.count]) |row| {
            if (row.number == 0 or row.number > 9) return error.InvalidPane;
            const tab = slice(row.tab);
            if (!self.tabs.contains(tab)) {
                const key = try owner.dupe(u8, tab);
                errdefer owner.free(key);
                try self.tabs.put(owner, key, .{});
            }
            const group = self.tabs.getPtr(tab).?;
            group.changed_at = changes.end;
            group.card_fingerprint = null;
            const slot = &group.slots[row.number - 1];
            if (slot.*) |*old| old.storage.deinit();
            slot.* = .{ .storage = std.heap.ArenaAllocator.init(owner), .value = undefined };
            slot.*.?.value = try copyRow(slot.*.?.storage.allocator(), row);
        }
        self.sequence = changes.end;
        self.generation = changes.generation;
    }
};

pub fn workspace(
    allocator: std.mem.Allocator,
    snapshot: renderpkg.Snapshot,
) !controller_model.WorkspaceMap {
    return build(allocator, snapshot, null, null, null);
}

pub fn build(
    allocator: std.mem.Allocator,
    snapshot: renderpkg.Snapshot,
    source: Source,
    cache: ?*const session_runtime.Cache,
    observed_pane_id: ?[]const u8,
) !controller_model.WorkspaceMap {
    return buildView(allocator, snapshot, null, source, cache, observed_pane_id, true);
}

pub fn buildView(
    allocator: std.mem.Allocator,
    snapshot: renderpkg.Snapshot,
    rows: ?*View,
    source: Source,
    cache: ?*const session_runtime.Cache,
    observed_pane_id: ?[]const u8,
    expanded: bool,
) !controller_model.WorkspaceMap {
    if (rows) |view| try view.refresh(allocator, snapshot, source, expanded);
    return assemble(allocator, snapshot, rows, source, cache, observed_pane_id, expanded);
}

pub fn assemble(
    allocator: std.mem.Allocator,
    snapshot: renderpkg.Snapshot,
    rows: ?*View,
    source: Source,
    cache: ?*const session_runtime.Cache,
    observed_pane_id: ?[]const u8,
    expanded: bool,
) !controller_model.WorkspaceMap {
    const tabs = try allocator.alloc(controller_model.Tab, snapshot.tabs.len);
    var selected_pane_id: ?[]const u8 = null;
    for (snapshot.tabs, 0..) |source_tab, tab_index| {
        const panes = try allocator.alloc(
            controller_model.Pane,
            source_tab.panes.len,
        );
        const visible = !source_tab.folded or expanded or std.mem.eql(u8, source_tab.id, snapshot.selected_tab_id);
        const choices = if (rows == null) try paneChoices(allocator, source_tab, source) else &.{};
        const saved = if (rows) |view| view.tabs.getPtr(source_tab.id) else null;
        for (source_tab.panes, 0..) |source_pane, pane_index| {
            const selected_id = if (source_tab.display_mode == .focus) source_tab.focused_pane_id else observed_pane_id;
            const selected = if (selected_id) |id| std.mem.eql(u8, id, source_pane.id) else false;
            if (selected and std.mem.eql(
                u8,
                source_tab.id,
                snapshot.selected_tab_id,
            )) selected_pane_id = source_pane.id;
            panes[pane_index] = .{
                .id = source_pane.id,
                .choice = if (!visible) null else if (saved) |group| blk: {
                    if (pane_index >= group.slots.len) return error.InvalidPane;
                    const slot = &(group.slots[pane_index] orelse return error.InvalidPane);
                    if (!std.mem.eql(u8, slot.value.id, source_pane.id)) return error.InvalidPane;
                    break :blk slot.value;
                } else if (pane_index < choices.len) choices[pane_index] else return error.InvalidPane,
                .content = source_pane.content,
                .execution_target_id = source_pane.execution_target_id,
                .tmux_session_id = source_pane.tmux_session_id,
                .target_label = if (source_pane.content) |content| (if (content.kind == .idea_tree) "Local" else content.target_id) else source_pane.execution_target_id,
                .session_name = if (source_pane.content) |content| (if (content.kind == .idea_tree) "Idea Tree" else content.thread) else source_pane.tmux_session_id,
                .transport_status = switch (source_pane.transport_status) {
                    .online => .online,
                    .offline => .offline,
                    .recovering => .recovering,
                },
                .selected = selected,
            };
        }
        for (panes) |*pane| {
            if (pane.content != null) continue;
            if (pane.choice) |choice| {
                pane.session_name = choice.session_name orelse pane.session_name;
                pane.target_label = choice.host orelse pane.target_label;
                pane.target_kind = if (choice.remote) .ssh else .local;
                pane.transport_status = choice.transport orelse pane.transport_status;
            }
        }
        if (cache) |runtime| for (panes) |*pane| {
            if (pane.content != null) continue;
            if (runtime.displayName(pane.execution_target_id, pane.tmux_session_id)) |name| pane.session_name = name;
            if (runtime.lifecycle(pane.execution_target_id, pane.tmux_session_id)) |lifecycle| {
                pane.transport_status = controller_model.transportStatus(lifecycle);
                pane.session_presence = switch (lifecycle) {
                    .ready => .present,
                    .ended => .ended,
                    else => .unknown,
                };
            }
            if (runtime.attention(pane.execution_target_id, pane.tmux_session_id)) |attention| pane.attention = .{
                .execution_target_id = pane.execution_target_id,
                .tmux_session_id = pane.tmux_session_id,
                .summary_revision = attention.summary_revision,
                .summary_sections = attention.summary_sections,
                .state = std.meta.stringToEnum(controller_model.AttentionState, @tagName(attention.state)).?,
                .freshness = std.meta.stringToEnum(controller_model.SummaryFreshness, @tagName(attention.freshness)).?,
                .attention_since_ms = attention.attention_since_ms,
                .unread = attention.unread,
                .notification_pending = attention.notification_pending,
            };
        };
        tabs[tab_index] = .{
            .id = source_tab.id,
            .folded = source_tab.folded,
            .title = source_tab.title,
            .selected = std.mem.eql(
                u8,
                source_tab.id,
                snapshot.selected_tab_id,
            ),
            .display_mode = switch (source_tab.display_mode) {
                .monitor => .monitor,
                .focus => .focus,
            },
            .focused_pane_id = source_tab.focused_pane_id,
            .visual_pane_ids = source_tab.visual_pane_ids,
            .rename_action = nativeRenameTabAction(),
            .delete_action = nativeDeleteTabAction(),
            .panes = panes,
        };
    }
    return .{
        .workspace_id = snapshot.workspace_id,
        .folded_tabs_expanded = snapshot.showsFoldedTabs(),
        .workspace_name = snapshot.workspace_name,
        .desired_revision = snapshot.workspace_revision,
        .structure_revision = snapshot.workspace_revision,
        .structure_fingerprint = snapshot.snapshot_fingerprint,
        .selected_tab_id = snapshot.selected_tab_id,
        .selected_pane_id = selected_pane_id,
        .tabs = tabs,
    };
}

fn nativeRenameTabAction() controller_model.Action {
    return .{
        .id = "workspace.tab.rename",
        .label = "Rename Tab",
        .role = .secondary,
        .enabled = true,
        .selected = false,
        .disabled_reason = null,
        .confirmation = null,
        .accessibility_label = "Rename Tab",
    };
}

fn nativeDeleteTabAction() controller_model.Action {
    return .{
        .id = "workspace.tab.delete",
        .label = "Delete Tab",
        .role = .destructive,
        .enabled = true,
        .selected = false,
        .disabled_reason = null,
        .confirmation = .{
            .id = "native-delete-tab",
            .title = "Delete Tab?",
            .message = "The tmux Sessions remain available.",
            .confirm_label = "Delete Tab",
            .destructive = true,
        },
        .accessibility_label = "Delete Tab",
    };
}

fn inertAction() controller_model.Action {
    return .{
        .id = "native-owned",
        .label = "Native",
        .role = .secondary,
        .enabled = false,
        .selected = false,
        .disabled_reason = null,
        .confirmation = null,
        .accessibility_label = "Native Workspace action",
    };
}
