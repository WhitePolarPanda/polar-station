//! Window-local editor for the Host's single-perspective search classification.
const std = @import("std");
const gtk = @import("gtk");
const gobject = @import("gobject");
const Controller = @import("controller_pane.zig").Controller;

pub const Revision = struct { id: []const u8, size_bytes: u64 };
pub const Entry = struct { tree: []const u8, title: []const u8, revision: Revision, height: usize };
const Topic = struct { id: []const u8, parent: ?[]const u8 = null, title: []const u8, explanation: []const u8 };
pub const ActiveTree = struct { tree: []const u8, title: []const u8, sequence: u64 };
const Member = struct {
    source: Controller.ColumbusSource,
    topic: ?[]const u8 = null,
    additional_topics: []const []const u8 = &.{},
    keywords: []const []const u8 = &.{},
    title: []const u8,
    fn contains(self: Member, id: []const u8) bool {
        if (self.topic) |first| if (std.mem.eql(u8, first, id)) return true;
        for (self.additional_topics) |other| if (std.mem.eql(u8, other, id)) return true;
        return false;
    }
    fn assign(self: *Member, a: std.mem.Allocator, id: []const u8, enabled: bool) !void {
        if (self.contains(id) == enabled) return;
        var ids: std.ArrayList([]const u8) = .empty;
        if (self.topic) |first| if (!std.mem.eql(u8,first,id)) { try ids.append(a,first); };
        for (self.additional_topics) |other| if (!std.mem.eql(u8,other,id)) { try ids.append(a,other); };
        if (enabled) try ids.append(a,id);
        self.topic = if (ids.items.len > 0) ids.items[0] else null;
        self.additional_topics = if (ids.items.len > 1) ids.items[1..] else &.{};
    }
};
pub const Draft = struct { result_name: ?[]const u8 = null, id: []const u8, title: []const u8, perspective: []const u8, topics: []Topic, members: []Member, sequence: u64 = 0, targets: []const ActiveTree = &.{} };

pub const Editor = struct {
    allocator: std.mem.Allocator,
    arena: std.heap.ArenaAllocator,
    render_arena: std.heap.ArenaAllocator,
    controller: *Controller,
    widget: *gtk.ScrolledWindow,
    body: *gtk.Box,
    result_name: ?*gtk.Entry = null,
    title: ?*gtk.Entry = null,
    perspective: ?*gtk.Entry = null,
    topic_name: ?*gtk.Entry = null,
    note: ?*gtk.Entry = null,
    parent: ?*gtk.ComboBoxText = null,
    assignments: []*gtk.CheckButton = &.{},
    active: ?usize = null,
    draft: ?Draft = null,
    base: ?Revision = null,
    view_id: []const u8 = "",
    question: []const u8 = "",
    entries: []Entry = &.{},
    active_trees: []const ActiveTree = &.{},
    retry_payload: []const u8 = "",
    retry_id: []const u8 = "",
    keyword_checks: std.ArrayList(struct {member:usize, word:[]const u8, check:*gtk.CheckButton}) = .empty,
    library_tree: ?[]const u8 = null,

    pub fn create(controller: *Controller) !*Editor {
        const self = try controller.allocator.create(Editor);
        const widget = gtk.ScrolledWindow.new();
        _ = widget.as(gobject.Object).refSink();
        widget.as(gtk.Widget).addCssClass("background");
        const body = gtk.Box.new(.vertical, 10);
        widget.setChild(body.as(gtk.Widget));
        widget.setPolicy(.never, .automatic);
        body.as(gtk.Widget).setMarginStart(16);
        body.as(gtk.Widget).setMarginEnd(16);
        body.as(gtk.Widget).setMarginTop(16);
        body.as(gtk.Widget).setMarginBottom(16);
        self.* = .{ .allocator = controller.allocator, .arena = std.heap.ArenaAllocator.init(controller.allocator), .render_arena = std.heap.ArenaAllocator.init(controller.allocator), .controller = controller, .widget = widget, .body = body };
        return self;
    }
    pub fn destroy(self: *Editor) void {
        self.widget.as(gobject.Object).unref();
        self.render_arena.deinit();
        self.arena.deinit();
        self.allocator.destroy(self);
    }
    fn owned(self: *Editor, s: []const u8) [:0]const u8 {
        return self.arena.allocator().dupeSentinel(u8, s, 0) catch "";
    }
    fn copy(self: *Editor, comptime T: type, data: anytype) !T {
        const a = self.arena.allocator();
        const bytes = try std.json.Stringify.valueAlloc(a, data, .{});
        return std.json.parseFromSliceLeaky(T, a, bytes, .{ .allocate = .alloc_always });
    }
    fn clear(self: *Editor) void {
        while (self.body.as(gtk.Widget).getFirstChild()) |child| self.body.remove(child);
        _ = self.render_arena.reset(.retain_capacity);
    }
    fn caption(self: *Editor, s: []const u8) [:0]const u8 {
        return self.render_arena.allocator().dupeSentinel(u8, s, 0) catch "";
    }
    fn text(self: *Editor, box: *gtk.Box, value: []const u8) void {
        const label = gtk.Label.new(self.caption(value));
        label.setXalign(0);
        label.setWrap(1);
        box.append(label.as(gtk.Widget));
    }
    fn entry(self: *Editor, box: *gtk.Box, field_label: []const u8, value: []const u8) *gtk.Entry {
        self.text(box, field_label);
        const input = gtk.Entry.new();
        input.as(gtk.Editable).setText(self.caption(value));
        box.append(input.as(gtk.Widget));
        return input;
    }
    fn button(self: *Editor, box: *gtk.Box, name: []const u8, position: usize, comptime cb: anytype) void {
        const b = gtk.Button.newWithLabel(self.caption(name));
        var buf: [32]u8 = undefined;
        b.as(gtk.Widget).setName(std.mem.printSentinel(&buf, "{d}", .{position}, 0) catch return);
        _ = gtk.Button.signals.clicked.connect(b, *Editor, cb, self, .{});
        box.append(b.as(gtk.Widget));
    }
    fn index(b: *gtk.Button) usize {
        return std.fmt.parseInt(usize, std.mem.span(b.as(gtk.Widget).getName()), 10) catch 0;
    }
    pub fn showDraft(self: *Editor, draft: Draft, question: []const u8, view: []const u8, base: ?Revision) !void {
        self.body.as(gtk.Widget).setSensitive(1);
        self.retry_payload = "";
        self.base = try self.copy(?Revision, base);
        const name = if (self.draft != null and self.result_name != null) self.typed(self.result_name.?) else null;
        self.draft = try self.copy(Draft, draft);
        if (name) |n| self.draft.?.result_name = n;
        self.view_id = self.owned(view);
        self.question = self.owned(question);
        self.active = if (draft.topics.len > 0) 0 else null;
        try self.render();
    }
    fn path(self: *Editor, i: usize) ![]const u8 {
        const topics = self.draft.?.topics;
        var parts: std.ArrayList([]const u8) = .empty;
        var at: ?usize = i;
        while (at) |j| {
            if (parts.items.len >= topics.len) break;
            try parts.append(self.render_arena.allocator(), topics[j].title);
            at = null;
            if (topics[j].parent) |p| for (topics, 0..) |t, k| {
                if (std.mem.eql(u8, t.id, p)) {
                    at = k;
                    break;
                }
            };
        }
        std.mem.reverse([]const u8, parts.items);
        return std.mem.join(self.render_arena.allocator(), " › ", parts.items);
    }
    fn picker(self: *Editor, box: *gtk.Box, value: ?[]const u8, skip: ?usize, empty: [:0]const u8) !*gtk.ComboBoxText {
        const combo = gtk.ComboBoxText.new();
        combo.append("root", empty);
        for (self.draft.?.topics, 0..) |topic, i| {
            if (skip == i) continue;
            combo.append(self.caption(topic.id), self.caption(try self.path(i)));
        }
        _ = combo.as(gtk.ComboBox).setActiveId(self.owned(value orelse "root"));
        box.append(combo.as(gtk.Widget));
        return combo;
    }
    fn choice(self: *Editor, combo: *gtk.ComboBoxText) ?[]const u8 {
        const value = std.mem.span(combo.as(gtk.ComboBox).getActiveId() orelse return null);
        return if (std.mem.eql(u8, value, "root")) null else self.owned(value);
    }
    fn typed(self: *Editor, field: *gtk.Entry) []const u8 {
        return self.owned(std.mem.span(field.as(gtk.Editable).getText()));
    }
    fn sync(self: *Editor) void {
        const draft = if (self.draft) |*d| d else return;
        draft.result_name = self.typed(self.result_name.?);
        draft.title = self.typed(self.title.?);
        draft.perspective = self.typed(self.perspective.?);
        if (self.active) |i| {
            draft.topics[i].title = self.typed(self.topic_name.?);
            draft.topics[i].explanation = self.typed(self.note.?);
            draft.topics[i].parent = self.choice(self.parent.?);
        }
        if (self.active) |i| {
            const id = draft.topics[i].id;
            for (draft.members, self.assignments) |*member, check| {
                member.assign(self.arena.allocator(),id,check.getActive() != 0) catch return;
            }
        }
        for (self.keyword_checks.items) |item| {
            if (item.check.getActive() != 0) continue;
            const member=&draft.members[item.member];
            var kept:std.ArrayList([]const u8)=.empty;
            for(member.keywords) |k| if (!std.mem.eql(u8,k,item.word)) {kept.append(self.arena.allocator(),k) catch return;};
            member.keywords=kept.items;
        }
    }
    fn render(self: *Editor) !void {
        self.clear();
        self.keyword_checks = .empty;
        const d = self.draft.?;
        const heading = gtk.Label.new("Save results");
        heading.setXalign(0);
        heading.as(gtk.Widget).addCssClass("title-2");
        self.body.append(heading.as(gtk.Widget));
        const scratch = self.render_arena.allocator();
        self.text(self.body, try std.fmt.allocPrint(scratch, "{s} · Selected sessions: {d}", .{ self.question, d.members.len }));
        if (d.targets.len > 0) {
            const selector = gtk.ComboBoxText.new();
            selector.append("new","New tree");
            for (d.targets) |t| selector.append(self.caption(t.tree),self.caption(t.title));
            _ = selector.as(gtk.ComboBox).setActiveId(self.caption(if(d.sequence==0) "new" else d.id));
            self.body.append(selector.as(gtk.Widget));
            _ = gtk.ComboBox.signals.changed.connect(selector.as(gtk.ComboBox), *Editor, chooseTree, self, .{});
        }
        self.result_name = self.entry(self.body, "Result name", d.result_name orelse d.title);
        self.title = self.entry(self.body, "Classification tree", d.title);
        self.perspective = self.entry(self.body, "Perspective", d.perspective);
        self.title.?.as(gtk.Widget).setSensitive(@intFromBool(d.sequence == 0));
        self.perspective.?.as(gtk.Widget).setSensitive(@intFromBool(d.sequence == 0));
        const columns = gtk.Box.new(.horizontal, 16);
        const left = gtk.Box.new(.vertical, 5);
        const right = gtk.Box.new(.vertical, 5);
        left.as(gtk.Widget).setHexpand(1);
        right.as(gtk.Widget).setHexpand(1);
        columns.append(left.as(gtk.Widget));
        columns.append(right.as(gtk.Widget));
        self.body.append(columns.as(gtk.Widget));
        self.text(left, "Topic tree");
        var counts: std.StringHashMapUnmanaged(usize) = .empty;
        for (d.members) |m| if (m.topic) |id| {
            const count = try counts.getOrPut(scratch, id);
            if (!count.found_existing) count.value_ptr.* = 0;
            count.value_ptr.* += 1;
        };
        for (d.members) |m| for (m.additional_topics) |id| {
            const count = try counts.getOrPut(scratch, id);
            if (!count.found_existing) count.value_ptr.* = 0;
            count.value_ptr.* += 1;
        };
        for (d.topics, 0..) |topic, i| {
            const text_value = try std.fmt.allocPrint(scratch, "{s}　·　{d}", .{ try self.path(i), counts.get(topic.id) orelse 0 });
            self.button(left, text_value, i, selected);
            if (self.active == i) left.as(gtk.Widget).getLastChild().?.addCssClass("suggested-action");
        }
        self.button(left, "+ Add topic", 0, addTopic);
        if (self.active) |i| {
            const t = d.topics[i];
            self.topic_name = self.entry(right, "Topic name", t.title);
            self.note = self.entry(right, "Description", t.explanation);
            self.text(right, "Parent topic");
            self.parent = try self.picker(right, t.parent, i, "Root");
        }
        self.text(right, if (self.active != null) "Sessions in this topic" else "Unassigned sessions");
        self.assignments = try self.render_arena.allocator().alloc(*gtk.CheckButton, d.members.len);
        for (d.members, 0..) |m, i| {
            const check = gtk.CheckButton.newWithLabel(self.caption(m.title));
            if (self.active) |selected_topic| {
                check.setActive(@intFromBool(m.contains(d.topics[selected_topic].id)));
            } else check.as(gtk.Widget).setSensitive(0);
            self.assignments[i] = check;
            right.append(check.as(gtk.Widget));
            for (m.keywords) |word| {
                const text_value=try std.fmt.allocPrint(scratch,"Keyword: {s}",.{word});
                const toggle=gtk.CheckButton.newWithLabel(self.caption(text_value));
                toggle.setActive(1);
                right.append(toggle.as(gtk.Widget));
                try self.keyword_checks.append(scratch,.{.member=i,.word=word,.check=toggle});
            }
        }
        const actions = gtk.Box.new(.horizontal, 6);
        self.body.append(actions.as(gtk.Widget));
        const summary = gtk.Label.new(try std.fmt.allocPrintSentinel(scratch, "Sessions: {d} · Topics: {d}", .{ d.members.len, d.topics.len }, 0));
        summary.as(gtk.Widget).setHexpand(1);
        summary.setXalign(0);
        actions.append(summary.as(gtk.Widget));
        self.button(actions, "Cancel", 0, cancel);
        self.button(actions, "Save", 0, save);
    }
    fn selected(b: *gtk.Button, self: *Editor) callconv(.c) void {
        self.sync();
        self.active = index(b);
        self.render() catch return;
    }
    fn addTopic(_: *gtk.Button, self: *Editor) callconv(.c) void {
        self.sync();
        const d = &self.draft.?;
        const a = self.arena.allocator();
        const topics = a.alloc(Topic, d.topics.len + 1) catch return;
        @memcpy(topics[0..d.topics.len], d.topics);
        topics[d.topics.len] = .{ .id = @import("native_workspace_state.zig").newNativeIdentifier(a) catch return, .title = "New topic", .explanation = "", .parent = if (self.active) |i| d.topics[i].id else null };
        self.active = d.topics.len;
        d.topics = topics;
        self.render() catch return;
    }
    fn cancel(_: *gtk.Button, self: *Editor) callconv(.c) void {
        self.controller.closeClassification();
    }
    fn chooseTree(combo: *gtk.ComboBox,self:*Editor) callconv(.c) void {
        const id=std.mem.span(combo.getActiveId() orelse return);
        const members=self.draft.?.members;
        const sources=self.render_arena.allocator().alloc(Controller.ColumbusSource,members.len) catch return;
        for(members,sources) |m,*source| source.*=m.source;
        const target:?[]const u8=if (std.mem.eql(u8,id,"new")) null else id;
        self.body.as(gtk.Widget).setSensitive(0);
        @import("main.zig").requestColumbusResult(self.controller.controller_id,.classification,.{.kind="tree_draft",.view_id=self.view_id,.sources=sources,.target=target});
    }
    fn save(_: *gtk.Button, self: *Editor) callconv(.c) void {
        self.sync();
        const bytes=std.json.Stringify.valueAlloc(self.render_arena.allocator(),self.draft.?,.{}) catch return;
        if (!std.mem.eql(u8,self.retry_payload,bytes)) {
            self.retry_id=@import("native_workspace_state.zig").newNativeIdentifier(self.arena.allocator()) catch return;
            self.retry_payload=self.owned(bytes);
        }
        self.body.as(gtk.Widget).setSensitive(0);
        @import("main.zig").requestColumbusResult(self.controller.controller_id, .classification, .{ .kind = "confirm_filing", .draft = self.draft.?, .view_id = self.view_id, .sequence = self.draft.?.sequence, .request=self.retry_id });
    }
    pub fn showEntries(self: *Editor, entries: []const Entry, active: []const ActiveTree, more: bool) !void {
        self.active_trees=try self.copy([]ActiveTree,active);
        const latest = try self.copy([]Entry, entries);
        const all = try self.arena.allocator().alloc(Entry, self.entries.len + latest.len);
        @memcpy(all[0..self.entries.len], self.entries);
        @memcpy(all[self.entries.len..], latest);
        self.entries = all;
        self.clear();
        self.text(self.body, if (self.library_tree != null) "Version history" else "Saved searches");
        for (self.active_trees,0..) |t,i| self.button(self.body,t.title,i,openActive);
        if (self.entries.len == 0 and self.active_trees.len == 0) self.text(self.body, "No saved searches yet");
        for (self.entries, 0..) |e, i| {
            const row = gtk.Box.new(.horizontal, 6);
            self.body.append(row.as(gtk.Widget));
            self.button(row, try std.fmt.allocPrint(self.arena.allocator(), "{s} · v{d}", .{ e.title, e.height + 1 }), i, open);
            if (self.library_tree == null) {
                for (self.active_trees) |t| {
                    if (std.mem.eql(u8,t.tree,e.tree)) break;
                } else self.button(row,"Use for filing",i,importTree);
                self.button(row, "Version history", i, history);
            }
        }
        if (more) self.button(self.body, "More versions", 0, next);
        self.button(self.body, "Close", 0, cancel);
    }
    fn openActive(b:*gtk.Button,self:*Editor) callconv(.c) void {
        self.controller.openActiveTree(self.active_trees[index(b)].tree);
    }
    fn open(b: *gtk.Button, self: *Editor) callconv(.c) void {
        self.controller.openSavedRevision(self.entries[index(b)].revision);
    }
    fn importTree(b: *gtk.Button, self: *Editor) callconv(.c) void {
        @import("main.zig").requestColumbusResult(self.controller.controller_id, .classification, .{ .kind = "import_saved_classification", .revision = self.entries[index(b)].revision });
    }
    fn history(b: *gtk.Button, self: *Editor) callconv(.c) void {
        self.library_tree = self.entries[index(b)].tree;
        self.entries = &.{};
        next(b, self);
    }
    fn next(_: *gtk.Button, self: *Editor) callconv(.c) void {
        @import("main.zig").requestColumbusResult(self.controller.controller_id, .classification, .{ .kind = "tree_versions", .tree = self.library_tree, .offset = self.entries.len });
    }
};
