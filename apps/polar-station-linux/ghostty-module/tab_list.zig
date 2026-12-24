//! The window owns the popover. Only an open menu projects Workspace rows.
const std = @import("std");
const gtk = @import("gtk");
const gdk = @import("gdk");
const gobject = @import("gobject");
const Window = @import("../class/window.zig").Window;
const station = @import("main.zig");
const Snapshot = @import("workspace_rendering.zig").Snapshot;
const controls = @import("form_controls.zig");
const key = "polar-station-tab-list";
const alloc = std.heap.c_allocator;

const Item = struct {
    id: []const u8,
    title: []const u8,
    folded: bool,
};
const Row = struct {
    id: []const u8,
    title: []const u8,
    folded: bool,
    selected: bool,
    can_toggle: bool,
    number: ?usize,
    up: ?usize,
    down: ?usize,
};
const Operation = enum { select, toggle, up, down };
const Click = struct { menu: *Menu, index: usize, operation: Operation };

pub fn sync(window: *Window, visible: bool) void {
    const owner = window.as(gobject.Object);
    const menu: *Menu = if (owner.getData(key)) |data| @ptrCast(@alignCast(data)) else blk: {
        if (!visible) return;
        const actions = window.stationTabBar().getEndActionWidget() orelse return;
        const trailing = gobject.ext.cast(gtk.Box, actions.as(gobject.Object)) orelse return;
        const created = alloc.create(Menu) catch return;
        created.init(window);
        trailing.append(created.button.as(gtk.Widget));
        owner.setDataFull(key, created, Menu.destroy);
        break :blk created;
    };
    menu.button.as(gtk.Widget).setVisible(@intFromBool(visible));
    if (!visible) return menu.popup.popdown();
    if (menu.popup.as(gtk.Widget).getVisible() == 0) return;
    const snapshot = station.tabListSnapshot(window) orelse return menu.popup.popdown();
    if (!std.mem.eql(u8, menu.workspace, snapshot.workspace_id)) return menu.popup.popdown();
    if (menu.revision != snapshot.workspace_revision) menu.render(snapshot, true);
}

const Menu = struct {
    window: *Window,
    button: *gtk.MenuButton,
    popup: *gtk.Popover,
    search: *gtk.Entry,
    scroll: *gtk.ScrolledWindow,
    list: *gtk.ListBox,
    arena: std.heap.ArenaAllocator = std.heap.ArenaAllocator.init(alloc),
    workspace: []const u8 = "",
    revision: u64 = 0,
    rows: []const Row = &.{},
    cursor: usize = 0,

    fn init(self: *Menu, window: *Window) void {
        self.* = .{ .window = window, .button = gtk.MenuButton.new(), .popup = gtk.Popover.new(), .search = gtk.Entry.new(), .scroll = gtk.ScrolledWindow.new(), .list = gtk.ListBox.new() };
        self.button.setIconName("view-list-symbolic");
        self.button.setHasFrame(0);
        controls.describeIconButton(self.button.as(gtk.Widget), "Tab List");
        const body = gtk.Box.new(.vertical, 7);
        self.search.setPlaceholderText("Search tabs");
        body.append(self.search.as(gtk.Widget));
        self.scroll.setPolicy(.never, .automatic);
        body.as(gtk.Widget).setSizeRequest(440, -1);
        self.scroll.setMaxContentHeight(390);
        self.scroll.setPropagateNaturalHeight(1);
        self.list.setSelectionMode(.single);
        self.list.setHeaderFunc(groupHeader, null, null);
        self.list.setPlaceholder(gtk.Label.new("No matching tabs").as(gtk.Widget));
        self.scroll.setChild(self.list.as(gtk.Widget));
        body.append(self.scroll.as(gtk.Widget));
        self.popup.setChild(body.as(gtk.Widget));
        self.button.setPopover(self.popup);
        _ = gtk.Widget.signals.show.connect(self.popup.as(gtk.Widget), *Menu, show, self, .{});
        _ = gtk.Widget.signals.map.connect(self.popup.as(gtk.Widget), *Menu, mapped, self, .{});
        _ = gtk.Editable.signals.changed.connect(self.search.as(gtk.Editable), *Menu, changed, self, .{});
        const keys = gtk.EventControllerKey.new();
        keys.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Menu, pressed, self, .{});
        self.search.as(gtk.Widget).addController(keys.as(gtk.EventController));
    }

    fn destroy(data: ?*anyopaque) callconv(.c) void {
        const self: *Menu = @ptrCast(@alignCast(data orelse return));
        self.arena.deinit();
        alloc.destroy(self);
    }

    fn show(_: *gtk.Widget, self: *Menu) callconv(.c) void {
        self.search.as(gtk.Editable).setText("");
        self.render(station.tabListSnapshot(self.window) orelse return, false);
    }

    fn mapped(_: *gtk.Widget, self: *Menu) callconv(.c) void {
        _ = self.search.as(gtk.Widget).grabFocus();
        self.selectCursor();
    }

    fn changed(_: *gtk.Editable, self: *Menu) callconv(.c) void {
        self.render(station.tabListSnapshot(self.window) orelse return, false);
    }

    fn pressed(_: *gtk.EventControllerKey, value: c_uint, _: c_uint, _: gdk.ModifierType, self: *Menu) callconv(.c) c_int {
        switch (value) {
            gdk.KEY_Escape => self.popup.popdown(),
            gdk.KEY_Return, gdk.KEY_KP_Enter => self.activate(self.cursor, .select),
            gdk.KEY_Up, gdk.KEY_Down => {
                if (value == gdk.KEY_Up) self.cursor -|= 1 else if (self.cursor + 1 < self.rows.len) {
                    self.cursor += 1;
                }
                self.selectCursor();
            },
            else => return 0,
        }
        return 1;
    }

    fn selectCursor(self: *Menu) void {
        const row = self.list.getRowAtIndex(@intCast(self.cursor)) orelse return;
        self.list.selectRow(row);
        const widget = row.as(gtk.Widget);
        var x: f64 = 0;
        var y: f64 = 0;
        if (widget.translateCoordinates(self.list.as(gtk.Widget), 0, 0, &x, &y) != 0)
            self.scroll.getVadjustment().clampPage(y, y + @as(f64, @floatFromInt(widget.getHeight())));
    }

    fn clicked(_: *gtk.Button, click: *Click) callconv(.c) void {
        click.menu.activate(click.index, click.operation);
    }

    fn activate(self: *Menu, index: usize, op: Operation) void {
        const snapshot = station.tabListSnapshot(self.window) orelse return;
        if (!std.mem.eql(u8, snapshot.workspace_id, self.workspace)) return self.popup.popdown();
        if (snapshot.workspace_revision != self.revision) return self.render(snapshot, true);
        if (index >= self.rows.len) return;
        self.cursor = index;
        const row = self.rows[index];
        const id = alloc.dupe(u8, row.id) catch return;
        defer alloc.free(id);
        const action: @import("controller_pane.zig").Action = switch (op) {
            .select => .{ .select_tab = .{ .tab_id = id } },
            .toggle => .{ .tab_group = .{ .operation = if (row.folded) .restore else .fold, .tab_id = id } },
            .up, .down => .{ .reorder_tab = .{ .tab_id = id, .to_index = (if (op == .up) row.up else row.down) orelse return } },
        };
        if (op == .select) self.popup.popdown();
        station.dispatchFoldedTabAction(self.window, action);
    }

    fn bind(self: *Menu, button: *gtk.Button, index: usize, op: Operation) void {
        const click = self.arena.allocator().create(Click) catch return;
        click.* = .{ .menu = self, .index = index, .operation = op };
        button.as(gtk.Widget).addCssClass("flat");
        button.as(gtk.Widget).setFocusOnClick(0);
        _ = gtk.Button.signals.clicked.connect(button, *Click, clicked, click, .{});
    }

    fn actionButton(self: *Menu, line: *gtk.Box, index: usize, op: Operation, icon: [:0]const u8, hint: [:0]const u8, enabled: bool) void {
        const button = gtk.Button.newFromIconName(icon);
        controls.describeIconButton(button.as(gtk.Widget), hint);
        button.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        self.bind(button, index, op);
        line.append(button.as(gtk.Widget));
    }

    fn render(self: *Menu, snapshot: Snapshot, preserve: bool) void {
        var next = std.heap.ArenaAllocator.init(alloc);
        var transferred = false;
        defer if (!transferred) next.deinit();
        const a = next.allocator();
        const items = a.alloc(Item, snapshot.tabs.len) catch return;
        for (snapshot.tabs, items) |tab, *item| item.* = .{ .id = tab.id, .title = tab.title, .folded = tab.folded };
        const rows = @import("workspace_lifecycle.zig").tabList(a, Row, items, snapshot, std.mem.span(self.search.as(gtk.Editable).getText())) catch return;
        const workspace = a.dupe(u8, snapshot.workspace_id) catch return;
        const previous = if (preserve and self.cursor < self.rows.len) self.rows[self.cursor].id else snapshot.selected_tab_id;
        self.cursor = for (rows, 0..) |r, k| {
            if (std.mem.eql(u8, r.id, previous)) break k;
        } else 0;
        while (self.list.getRowAtIndex(0)) |row| self.list.remove(row.as(gtk.Widget));
        self.arena.deinit();
        self.arena = next;
        transferred = true;
        self.workspace = workspace;
        self.revision = snapshot.workspace_revision;
        self.rows = rows;
        const pool = self.arena.allocator();
        for (rows, 0..) |row, index| {
            const native = gtk.ListBoxRow.new();
            native.setActivatable(0);
            const line = gtk.Box.new(.horizontal, 2);
            const button = gtk.Button.new();
            const content = gtk.Box.new(.horizontal, 8);
            const check = gtk.Image.newFromIconName("object-select-symbolic");
            check.as(gtk.Widget).setOpacity(if (row.selected) 1 else 0);
            content.append(check.as(gtk.Widget));
            if (row.number) |n| {
                content.append(gtk.Label.new(std.fmt.allocPrintSentinel(pool, "{d}", .{n}, 0) catch return).as(gtk.Widget));
            } else content.append(gtk.Label.new("▣").as(gtk.Widget));
            const title = pool.dupeSentinel(u8, row.title, 0) catch return;
            const label = gtk.Label.new(title);
            label.setXalign(0);
            label.setEllipsize(.middle);
            label.setMaxWidthChars(36);
            label.as(gtk.Widget).setHexpand(1);
            content.append(label.as(gtk.Widget));
            button.setChild(content.as(gtk.Widget));
            button.as(gtk.Widget).setTooltipText(title);
            button.as(gtk.Widget).setHexpand(1);
            self.bind(button, index, .select);
            line.append(button.as(gtk.Widget));
            self.actionButton(line, index, .toggle, if (row.folded) "go-top-symbolic" else "go-bottom-symbolic", if (row.folded) "Restore Tab" else "Fold Tab", row.can_toggle);
            self.actionButton(line, index, .up, "go-up-symbolic", "Move Up", row.up != null);
            self.actionButton(line, index, .down, "go-down-symbolic", "Move Down", row.down != null);
            native.setChild(line.as(gtk.Widget));
            if (index == 0 or row.folded != rows[index - 1].folded) {
                var count: usize = 0;
                for (rows) |r| if (r.folded == row.folded) {
                    count += 1;
                };
                const caption = std.fmt.allocPrintSentinel(pool, "{s}   {d}", .{ if (row.folded) "Folded" else "Tabs", count }, 0) catch return;
                native.as(gobject.Object).setData("station-tab-heading", caption.ptr);
            }
            self.list.append(native.as(gtk.Widget));
        }
        self.selectCursor();
    }

    fn groupHeader(row: *gtk.ListBoxRow, _: ?*gtk.ListBoxRow, _: ?*anyopaque) callconv(.c) void {
        const caption = row.as(gobject.Object).getData("station-tab-heading") orelse return row.setHeader(null);
        const label = gtk.Label.new(@ptrCast(caption));
        label.setXalign(0);
        const header = label.as(gtk.Widget);
        header.addCssClass("heading");
        header.setMarginStart(10);
        header.setMarginTop(6);
        header.setMarginBottom(4);
        row.setHeader(header);
    }
};
