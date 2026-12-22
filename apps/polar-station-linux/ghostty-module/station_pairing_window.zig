//! GTK presentation for the desktop-owned mobile invitation.
const std = @import("std");
const gtk = @import("gtk");
const adw = @import("adw");
const glib = @import("glib");
const gobject = @import("gobject");
const c = @import("polar_station_c");
const auxiliary = @import("auxiliary_window.zig");
const Application = @import("../class/application.zig").Application;
const a = std.heap.c_allocator;
const CairoContext = @typeInfo(@typeInfo(gtk.DrawingAreaDrawFunc).pointer.child).@"fn".param_types[1].?;

var window: ?*Panel = null;
var next_token: u64 = 0;

pub fn present(app: *Application, parent: ?*gtk.Window) void {
    const panel = window orelse (Panel.create(app) orelse return);
    window = panel;
    const native = panel.window.as(gtk.Window);
    if (panel.window.as(gtk.Widget).getVisible() == 0) panel.start();
    if (parent) |value| native.setTransientFor(value);
    native.present();
}

const Event = struct { token: u64, payload: []u8 };

fn receive(token: u64, raw: [*c]const u8) callconv(.c) void {
    if (raw == null) return;
    const update = a.create(Event) catch return;
    const payload = a.dupe(u8, std.mem.span(raw)) catch {
        a.destroy(update);
        return;
    };
    update.* = .{ .token = token, .payload = payload };
    _ = glib.idleAddOnce(applyEvent, update);
}

const Presentation = struct {
    phase: []const u8,
    message: []const u8,
    side: ?usize = null,
    cells: ?[]const u8 = null,
};

fn applyEvent(data: ?*anyopaque) callconv(.c) void {
    const update: *Event = @ptrCast(@alignCast(data orelse return));
    defer {
        @memset(update.payload, 0);
        a.free(update.payload);
        a.destroy(update);
    }
    const panel = window orelse return;
    if (panel.token != update.token) return;
    const decoded = std.json.parseFromSlice(Presentation, a, update.payload, .{}) catch return;
    defer decoded.deinit();
    panel.render(decoded.value);
}

const Panel = struct {
    window: *adw.Window,
    message: *gtk.Label,
    qr: *gtk.DrawingArea,
    approve: *gtk.Button,
    decline: *gtk.Button,
    retry: *gtk.Button,
    token: u64 = 0,
    side: usize = 0,
    cells: [177 * 177]u8 = undefined,

    fn create(app: *Application) ?*Panel {
        const self = a.create(Panel) catch return null;
        const panel = auxiliary.create(app);
        const native = panel.as(gtk.Window);
        native.setTitle("iPhone Companion");
        native.setDefaultSize(420, 500);
        native.setIconName("com.polarealm.PolarStation");

        const toolbar = adw.ToolbarView.new();
        toolbar.addTopBar(adw.HeaderBar.new().as(gtk.Widget));
        const content = gtk.Box.new(.vertical, 16);
        const widget = content.as(gtk.Widget);
        widget.setMarginTop(24);
        widget.setMarginBottom(24);
        widget.setMarginStart(24);
        widget.setMarginEnd(24);
        const title = gtk.Label.new("Pair iPhone");
        title.as(gtk.Widget).addCssClass("title-1");
        content.append(title.as(gtk.Widget));
        const message = gtk.Label.new("");
        message.setWrap(1);
        content.append(message.as(gtk.Widget));
        const qr = gtk.DrawingArea.new();
        qr.setContentWidth(280);
        qr.setContentHeight(280);
        qr.as(gtk.Widget).setHalign(.center);
        qr.as(gtk.Widget).setTooltipText("Polar Station iPhone pairing QR code");
        content.append(qr.as(gtk.Widget));
        const actions = gtk.Box.new(.horizontal, 8);
        actions.as(gtk.Widget).setHalign(.center);
        const done = gtk.Button.newWithLabel("Done");
        const decline = gtk.Button.newWithLabel("Decline");
        const approve = gtk.Button.newWithLabel("Approve");
        approve.as(gtk.Widget).addCssClass("suggested-action");
        const retry = gtk.Button.newWithLabel("Generate New QR");
        for ([_]*gtk.Button{ decline, approve, retry, done }) |button| actions.append(button.as(gtk.Widget));
        content.append(actions.as(gtk.Widget));
        toolbar.setContent(widget);
        panel.setContent(toolbar.as(gtk.Widget));
        self.* = .{ .window = panel, .message = message, .qr = qr, .approve = approve, .decline = decline, .retry = retry };
        qr.setDrawFunc(draw, self, null);
        _ = gtk.Button.signals.clicked.connect(done, *Panel, doneClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(approve, *Panel, approveClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(decline, *Panel, declineClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(retry, *Panel, retryClicked, self, .{});
        _ = gobject.Object.signals.notify.connect(panel.as(gobject.Object), *Panel, visibilityChanged, self, .{ .detail = "visible" });
        return self;
    }

    fn start(self: *Panel) void {
        self.cancel();
        next_token += 1;
        self.token = next_token;
        self.render(.{ .phase = "loading", .message = "Preparing a pairing QR…" });
        if (!c.polar_station_desktop_pairing_open(self.token, receive))
            self.render(.{ .phase = "failed", .message = "Unable to start pairing. Try again." });
    }

    fn cancel(self: *Panel) void {
        if (self.token != 0) c.polar_station_desktop_pairing_action(self.token, 3);
        self.token = 0;
        self.side = 0;
        @memset(&self.cells, 0);
        self.qr.as(gtk.Widget).setVisible(0);
    }

    fn render(self: *Panel, state: Presentation) void {
        const message = a.dupeSentinel(u8, state.message, 0) catch return;
        defer a.free(message);
        self.message.setText(message);
        self.side = 0;
        @memset(&self.cells, 0);
        if (std.mem.eql(u8, state.phase, "qr")) {
            const side = state.side orelse 0;
            const cells = state.cells orelse "";
            if (side >= 21 and side <= 177 and cells.len == side * side) {
                self.side = side;
                @memcpy(self.cells[0..cells.len], cells);
            }
        }
        self.qr.as(gtk.Widget).setVisible(@intFromBool(self.side != 0));
        self.qr.as(gtk.Widget).queueDraw();
        const confirmation = std.mem.eql(u8, state.phase, "approval");
        self.approve.as(gtk.Widget).setVisible(@intFromBool(confirmation));
        self.decline.as(gtk.Widget).setVisible(@intFromBool(confirmation));
        const paired = std.mem.eql(u8, state.phase, "paired");
        self.retry.setLabel(if (paired) "Pair Another iPhone" else "Generate New QR");
        self.retry.as(gtk.Widget).setVisible(@intFromBool(paired or std.mem.eql(u8, state.phase, "failed")));
    }

    fn visibilityChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Panel) callconv(.c) void {
        if (self.window.as(gtk.Widget).getVisible() == 0) self.cancel();
    }
    fn doneClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.window.as(gtk.Widget).setVisible(0);
    }
    fn approveClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        c.polar_station_desktop_pairing_action(self.token, 1);
    }
    fn declineClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        c.polar_station_desktop_pairing_action(self.token, 2);
    }
    fn retryClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.start();
    }
    fn draw(_: *gtk.DrawingArea, cr: CairoContext, width: c_int, height: c_int, data: ?*anyopaque) callconv(.c) void {
        const self: *Panel = @ptrCast(@alignCast(data orelse return));
        if (self.side == 0) return;
        const pixels: f64 = @floatFromInt(@min(width, height));
        const step = @floor(pixels / @as(f64, @floatFromInt(self.side + 8)));
        if (step < 1) return;
        const margin = @floor((pixels - @as(f64, @floatFromInt(self.side)) * step) / 2);
        cr.setSourceRgba(1, 1, 1, 1);
        cr.rectangle(0, 0, pixels, pixels);
        cr.fill();
        cr.setSourceRgba(0, 0, 0, 1);
        for (self.cells[0 .. self.side * self.side], 0..) |cell, index| {
            if (cell != '1') continue;
            const x = @as(f64, @floatFromInt(index % self.side)) * step;
            const y = @as(f64, @floatFromInt(index / self.side)) * step;
            cr.rectangle(margin + x, margin + y, step, step);
        }
        cr.fill();
    }
};
