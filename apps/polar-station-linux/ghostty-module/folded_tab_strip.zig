//! Positions the one Folded control in the native GTK strip.
const std = @import("std");
const adw = @import("adw");
const gdk = @import("gdk");
const gobject = @import("gobject");
const graphene = @import("graphene");
const gtk = @import("gtk");
const Window = @import("../class/window.zig").Window;

const padding = 5;
const state_key = "polar-station-folded-strip";

const Boundary = struct {
    ordinary: *gtk.Widget,
    folded: *gtk.Widget,
    cell: *gtk.Widget,
    scroll: *gtk.ScrolledWindow,
    original_end: c_int,
    original_start: c_int,
    original_width: c_int,
    original_height: c_int,
};

const Strip = struct {
    overlay: *gtk.Overlay,
    trailing: *gtk.Box,
    button: *gtk.Widget,
    count: c_int = 0,
    width: c_int = 0,
    boundary: ?Boundary = null,
    adjustment: ?*gtk.Adjustment = null,
    scroll_handler: c_ulong = 0,

    fn releaseBoundary(self: *Strip, restore: bool) void {
        if (self.adjustment) |adjustment| {
            gobject.signalHandlerDisconnect(adjustment.as(gobject.Object), self.scroll_handler);
            adjustment.as(gobject.Object).unref();
            self.adjustment = null;
        }
        const boundary = self.boundary orelse return;
        self.boundary = null;
        if (restore) {
            boundary.ordinary.setMarginEnd(boundary.original_end);
            boundary.folded.setMarginStart(boundary.original_start);
            boundary.cell.setSizeRequest(boundary.original_width, boundary.original_height);
        }
        boundary.ordinary.as(gobject.Object).unref();
        boundary.folded.as(gobject.Object).unref();
        boundary.cell.as(gobject.Object).unref();
        boundary.scroll.as(gobject.Object).unref();
    }

    fn destroy(data: ?*anyopaque) callconv(.c) void {
        const self: *Strip = @ptrCast(@alignCast(data orelse return));
        self.releaseBoundary(false);
        std.heap.page_allocator.destroy(self);
    }

    fn moveButton(self: *Strip, expanded: bool) void {
        const object = self.button.as(gobject.Object);
        _ = object.ref();
        defer object.unref();
        if (expanded) {
            self.trailing.remove(self.button);
            self.overlay.addOverlay(self.button);
            self.overlay.setClipOverlay(self.button, 1);
            self.overlay.setMeasureOverlay(self.button, 0);
        } else {
            self.overlay.removeOverlay(self.button);
            self.trailing.prepend(self.button);
        }
    }

    fn position(overlay: *gtk.Overlay, widget: *gtk.Widget, allocation: *gdk.Rectangle, self: *Strip) callconv(.c) c_int {
        if (widget != self.button) return 0;
        var height: c_int = 0;
        widget.measure(.vertical, self.width, null, &height, null, null);
        // A scrolled-out boundary has no visible hit target. Keep it clipped
        // while libadwaita scrolls it back into the viewport.
        allocation.* = .{ .f_x = -self.width - padding, .f_y = 0, .f_width = self.width, .f_height = height };
        const boundary = self.boundary orelse return 1;
        const root = overlay.as(gtk.Widget);
        var ordinary: graphene.Rect = undefined;
        var folded: graphene.Rect = undefined;
        var scroll: graphene.Rect = undefined;
        if (boundary.ordinary.computeBounds(root, &ordinary) == 0 or
            boundary.folded.computeBounds(root, &folded) == 0 or
            boundary.scroll.as(gtk.Widget).computeBounds(root, &scroll) == 0) return 1;
        const rtl = boundary.folded.getDirection() == .rtl;
        const left = if (rtl) folded else ordinary;
        const right = if (rtl) ordinary else folded;
        const low = left.f_origin.f_x + left.f_size.f_width;
        const high = right.f_origin.f_x;
        const width: f32 = @floatFromInt(self.width);
        if (high - low < width + 2) return 1;
        const x = (low + high - width) / 2;
        if (x < scroll.f_origin.f_x or x + width > scroll.f_origin.f_x + scroll.f_size.f_width) return 1;
        allocation.f_x = @intFromFloat(@round(x));
        allocation.f_y = @intFromFloat(@round(folded.f_origin.f_y + (folded.f_size.f_height - @as(f32, @floatFromInt(height))) / 2));
        return 1;
    }

    fn scrolled(_: *gtk.Adjustment, self: *Strip) callconv(.c) void {
        self.overlay.as(gtk.Widget).queueAllocate();
    }
};

fn nativeTab(widget: *gtk.Widget, page: *adw.TabPage) ?*gtk.Widget {
    const object = widget.as(gobject.Object);
    if (std.mem.eql(u8, std.mem.span(gobject.typeNameFromInstance(@ptrCast(object))), "AdwTab")) {
        var value = std.mem.zeroes(gobject.Value);
        _ = value.init(adw.TabPage.getGObjectType());
        defer value.unset();
        object.getProperty("page", &value);
        if (value.getObject() == page.as(gobject.Object)) return widget;
        return null;
    }
    var child = widget.getFirstChild();
    while (child) |current| : (child = current.getNextSibling()) {
        if (nativeTab(current, page)) |tab| return tab;
    }
    return null;
}

pub fn update(window: *Window, button: *gtk.Button, expanded: bool, folded_count: usize) void {
    const object = window.as(gobject.Object);
    const bar = window.stationTabBar();
    const widget = button.as(gtk.Widget);
    const strip: *Strip = if (object.getData(state_key)) |data| @ptrCast(@alignCast(data)) else blk: {
        if (!expanded) return;
        const trailing = gobject.ext.cast(gtk.Box, (bar.getEndActionWidget() orelse return).as(gobject.Object)) orelse return;
        const created = std.heap.page_allocator.create(Strip) catch return;
        created.* = .{ .overlay = window.stationTabOverlay(), .trailing = trailing, .button = widget };
        object.setDataFull(state_key, created, Strip.destroy);
        _ = gtk.Overlay.signals.get_child_position.connect(created.overlay, *Strip, Strip.position, created, .{});
        break :blk created;
    };

    const view = window.getTabView();
    const count = view.getNPages();
    const split: c_int = count - @as(c_int, @intCast(folded_count));
    const next: ?struct { ordinary: *gtk.Widget, folded: *gtk.Widget } = blk: {
        if (!expanded or split <= 0 or split >= count) break :blk null;
        const bar_widget = bar.as(gtk.Widget);
        const ordinary = nativeTab(bar_widget, view.getNthPage(split - 1)) orelse break :blk null;
        const folded = nativeTab(bar_widget, view.getNthPage(split)) orelse break :blk null;
        break :blk .{ .ordinary = ordinary, .folded = folded };
    };

    if (strip.boundary) |current| {
        if (next) |boundary| {
            if (boundary.ordinary == current.ordinary and boundary.folded == current.folded and strip.count == count) return;
        }
        strip.releaseBoundary(true);
    }
    const boundary = next orelse {
        if (widget.getParent() == strip.overlay.as(gtk.Widget)) strip.moveButton(false);
        return;
    };
    const cell = boundary.ordinary.getParent() orelse return;
    const scroll_widget = cell.getAncestor(gtk.ScrolledWindow.getGObjectType()) orelse return;
    const scroll: *gtk.ScrolledWindow = @ptrCast(@alignCast(scroll_widget));
    var layout = Boundary{
        .ordinary = boundary.ordinary,
        .folded = boundary.folded,
        .cell = cell,
        .scroll = scroll,
        .original_end = boundary.ordinary.getMarginEnd(),
        .original_start = boundary.folded.getMarginStart(),
        .original_width = -1,
        .original_height = -1,
    };
    cell.getSizeRequest(&layout.original_width, &layout.original_height);
    for ([_]*gtk.Widget{ layout.ordinary, layout.folded, layout.cell, scroll_widget }) |child| {
        _ = child.as(gobject.Object).ref();
    }
    strip.boundary = layout;
    strip.count = count;
    widget.measure(.horizontal, -1, null, &strip.width, null, null);
    const extra = @divTrunc(strip.width + 2 * padding + 1, 2);
    var body_width: c_int = 0;
    cell.measure(.horizontal, -1, null, &body_width, null, null);
    layout.ordinary.setMarginEnd(layout.original_end + extra);
    layout.folded.setMarginStart(layout.original_start + extra);
    // AdwTabBox distributes its scrollable natural width across the native
    // cells. Increase that extent so the two margins leave the native Tab
    // captions at least their original natural width.
    cell.setSizeRequest(body_width + (count - 1) * extra, layout.original_height);
    const adjustment = scroll.getHadjustment();
    _ = adjustment.as(gobject.Object).ref();
    strip.adjustment = adjustment;
    strip.scroll_handler = gtk.Adjustment.signals.value_changed.connect(adjustment, *Strip, Strip.scrolled, strip, .{});
    if (widget.getParent() != strip.overlay.as(gtk.Widget)) strip.moveButton(true);
    strip.overlay.as(gtk.Widget).queueAllocate();
}
