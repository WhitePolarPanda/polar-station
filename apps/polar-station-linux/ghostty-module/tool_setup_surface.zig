//! Transient native PTY ownership and real Ghostty events. Rust owns workflow.
const std = @import("std");
const gtk = @import("gtk");
const glib = @import("glib");
const gobject = @import("gobject");
const Surface = @import("../class/surface.zig").Surface;
const c = @import("polar_station_c");
pub const Launch = struct { id: []const u8, execution_target_id: []const u8, title: []const u8, command: []const u8 };
pub const Source = struct { controller_id: u64, token: u64, kind: enum { editor, diagnostics, connections } };
pub const Material = struct { setup: Launch, source: Source, replace_setup_id: ?[]const u8 = null, restore_monitor: bool = false };
pub const Status = struct { setup_id: []const u8, close: bool, detail: []const u8, action: ?[]const u8 = null };
pub const Copy = struct { checking: []const u8, close: []const u8, restored_title: []const u8, restored_detail: []const u8, close_title: []const u8, close_detail: []const u8, keep: []const u8, stop: []const u8 };
pub fn loadCopy(allocator: std.mem.Allocator) !std.json.Parsed(Copy) {
    const bytes = c.polar_station_tool_setup_copy() orelse return error.SetupCopyUnavailable;
    defer c.polar_station_desktop_string_free(bytes);
    return std.json.parseFromSlice(Copy, allocator, std.mem.span(bytes), .{ .allocate = .alloc_always });
}
const key = "polar-station-setup-surface";
const Delivery = struct {
    source: Source,
    event: union(enum) { started: ?[]const u8, exited: ?u32 },
    fn send(source: Source, event: @FieldType(Delivery, "event")) void {
        const value = std.heap.c_allocator.create(Delivery) catch return;
        value.* = .{ .source = source, .event = event };
        _ = glib.idleAddOnce(deliver, value);
    }
    fn deliver(raw: ?*anyopaque) callconv(.c) void {
        const value: *Delivery = @ptrCast(@alignCast(raw orelse return));
        defer std.heap.c_allocator.destroy(value);
        switch (value.event) {
            .started => |failure| @import("main.zig").toolSetupStarted(value.source, failure),
            .exited => |code| @import("main.zig").toolSetupExited(value.source, code),
        }
    }
};
pub const SetupSurface = struct {
    allocator: std.mem.Allocator,
    surface: *Surface,
    source: Source,
    init_handler: c_ulong,
    initialized: bool = false,
    finished: bool = false,
    restore_monitor: bool = false,
    label: ?*gtk.Label = null,
    retry: ?*gtk.Button = null,
    retry_handler: c_ulong = 0,
    close_button: ?*gtk.Button = null,
    close_handler: c_ulong = 0,

    fn closeClicked(_: *gtk.Button, self: *SetupSurface) callconv(.c) void {
        schedule(self.surface, closeLater);
    }
    fn retryClicked(_: *gtk.Button, self: *SetupSurface) callconv(.c) void {
        schedule(self.surface, retryLater);
    }
    fn schedule(surface: *Surface, callback: *const fn (?*anyopaque) callconv(.c) void) void {
        _ = glib.idleAddOnce(callback, surface.ref());
    }
    fn closeLater(raw: ?*anyopaque) callconv(.c) void {
        const surface: *Surface = @ptrCast(@alignCast(raw orelse return));
        defer surface.unref();
        const self = from(surface) orelse return;
        if (self.finished) _ = @import("main.zig").requestNativeSurfaceClose(surface);
    }
    fn retryLater(raw: ?*anyopaque) callconv(.c) void {
        const surface: *Surface = @ptrCast(@alignCast(raw orelse return));
        defer surface.unref();
        const self = from(surface) orelse return;
        if (self.finished) @import("main.zig").retryToolSetup(self.source);
    }
    pub fn showResult(self: *SetupSurface, status: Status) void {
        const text = self.allocator.dupeSentinel(u8, status.detail, 0) catch return;
        defer self.allocator.free(text);
        if (self.label) |label| label.setText(text.ptr);
        if (self.retry) |button| {
            if (status.action) |action| {
                const title = self.allocator.dupeSentinel(u8, action, 0) catch return;
                defer self.allocator.free(title);
                button.setLabel(title.ptr);
            }
            button.as(gtk.Widget).setVisible(@intFromBool(status.action != null));
        }
    }
    fn installResult(self: *SetupSurface, overlay: *gtk.Overlay) void {
        var copy = loadCopy(self.allocator) catch return;
        defer copy.deinit();
        const text = self.allocator.dupeSentinel(u8, copy.value.checking, 0) catch return;
        defer self.allocator.free(text);
        const close = self.allocator.dupeSentinel(u8, copy.value.close, 0) catch return;
        defer self.allocator.free(close);
        const bar = gtk.Box.new(.horizontal, 8);
        const widget = bar.as(gtk.Widget);
        widget.setValign(.end);
        widget.addCssClass("toolbar");
        widget.addCssClass("background");
        const label = gtk.Label.new(text.ptr);
        label.setWrap(1);
        label.setXalign(0);
        label.as(gtk.Widget).setHexpand(1);
        self.label = label;
        bar.append(label.as(gtk.Widget));
        const retry = gtk.Button.new();
        retry.as(gtk.Widget).addCssClass("suggested-action");
        retry.as(gtk.Widget).setVisible(0);
        self.retry=retry;
        self.retry_handler=gtk.Button.signals.clicked.connect(retry,*SetupSurface,retryClicked,self,.{});
        bar.append(retry.as(gtk.Widget));
        const close_button = gtk.Button.newWithLabel(close.ptr);
        self.close_button = close_button;
        self.close_handler=gtk.Button.signals.clicked.connect(close_button,*SetupSurface,closeClicked,self,.{});
        bar.append(close_button.as(gtk.Widget));
        overlay.addOverlay(widget);
    }
    pub fn create(allocator: std.mem.Allocator, material: Material) !*SetupSurface {
        const self = try allocator.create(SetupSurface);
        errdefer allocator.destroy(self);
        const command = try allocator.dupeSentinel(u8, material.setup.command, 0);
        defer allocator.free(command);
        const title = try allocator.dupeSentinel(u8, material.setup.title, 0);
        defer allocator.free(title);
        const surface = Surface.new(.{ .command = .{ .shell = command }, .title = title, .station_wait_after_command = true });
        _ = surface.as(gobject.Object).refSink();
        self.* = .{ .allocator = allocator, .surface = surface, .source = material.source, .restore_monitor = material.restore_monitor, .init_handler = 0 };
        surface.as(gobject.Object).setData(key, self);
        self.init_handler = Surface.signals.init.connect(surface, *SetupSurface, ready, self, .{});
        return self;
    }
    fn ready(_: *Surface, self: *SetupSurface) callconv(.c) void {
        if (self.initialized or self.finished) return;
        self.initialized = true;
        Delivery.send(self.source, .{ .started = null });
    }
    pub fn retire(self: *SetupSurface) void {
        if (self.finished) return;
        self.finished = true;
        if (!self.initialized) Delivery.send(self.source, .{ .started = "The setup terminal closed before it initialized." });
        Delivery.send(self.source, .{ .exited = null });
    }
    pub fn destroy(self: *SetupSurface) void {
        self.retire();
        if (self.retry) |button| gobject.signalHandlerDisconnect(button.as(gobject.Object), self.retry_handler);
        if (self.close_button) |button| gobject.signalHandlerDisconnect(button.as(gobject.Object), self.close_handler);
        self.surface.as(gobject.Object).setData(key, null);
        gobject.signalHandlerDisconnect(self.surface.as(gobject.Object), self.init_handler);
        self.surface.unref();
        self.allocator.destroy(self);
    }
};
fn from(surface: *Surface) ?*SetupSurface {
    return @ptrCast(@alignCast(surface.as(gobject.Object).getData(key) orelse return null));
}
pub fn pasteCommitted(surface: *Surface) void {
    const setup = from(surface) orelse return;
    if (setup.finished) return;
    const root = surface.as(gtk.Widget).getRoot() orelse return;
    const window = gobject.ext.cast(@import("../class/window.zig").Window, root) orelse return;
    window.showSetupPasteReceipt();
}
pub fn childExited(surface: *Surface, overlay: *gtk.Overlay, code: u32) bool {
    const self = from(surface) orelse return false;
    if (!self.finished) {
        self.finished = true;
        self.installResult(overlay);
        Delivery.send(self.source, .{ .exited = code });
    }
    return true;
}
pub fn endedKey(surface: *Surface, keyval: c_uint, ctrl: bool, alt: bool) bool {
    const self = from(surface) orelse return false;
    if (!self.finished) return false;
    if (!ctrl and !alt and keyval == 0xff1b) SetupSurface.schedule(surface, SetupSurface.closeLater);
    return !ctrl and !alt;
}
pub fn initializationFailed(surface: *Surface) void {
    const self = from(surface) orelse return;
    if (self.finished) return;
    self.finished = true;
    Delivery.send(self.source, .{ .started = "The native setup terminal failed to initialize." });
}

const Decision = struct {
    context: ?*anyopaque,
    callback: *const fn (?*anyopaque, bool) void,
    fn responded(dialog: *@import("adw").MessageDialog, response: [*:0]const u8, self: *Decision) callconv(.c) void {
        const context = self.context;
        const callback = self.callback;
        const accepted = std.mem.eql(u8, std.mem.span(response), "stop");
        dialog.as(gtk.Window).destroy();
        std.heap.c_allocator.destroy(self);
        callback(context, accepted);
    }
};
pub fn confirmClose(parent: ?*gtk.Window, context: ?*anyopaque, callback: *const fn (?*anyopaque, bool) void) void {
    var copy = loadCopy(std.heap.c_allocator) catch {
        callback(context, false);
        return;
    };
    defer copy.deinit();
    const allocator = std.heap.c_allocator;
    const title = allocator.dupeSentinel(u8, copy.value.close_title, 0) catch {
        callback(context, false);
        return;
    };
    defer allocator.free(title);
    const detail = allocator.dupeSentinel(u8, copy.value.close_detail, 0) catch {
        callback(context, false);
        return;
    };
    defer allocator.free(detail);
    const keep = allocator.dupeSentinel(u8, copy.value.keep, 0) catch {
        callback(context, false);
        return;
    };
    defer allocator.free(keep);
    const stop = allocator.dupeSentinel(u8, copy.value.stop, 0) catch {
        callback(context, false);
        return;
    };
    defer allocator.free(stop);
    const decision = allocator.create(Decision) catch {
        callback(context, false);
        return;
    };
    decision.* = .{ .context = context, .callback = callback };
    const dialog = @import("adw").MessageDialog.new(parent, title, detail);
    dialog.addResponse("keep", keep);
    dialog.addResponse("stop", stop);
    dialog.setDefaultResponse("keep");
    dialog.setCloseResponse("keep");
    dialog.setResponseAppearance("stop", .destructive);
    _ = @import("adw").MessageDialog.signals.response.connect(dialog, *Decision, Decision.responded, decision, .{});
    dialog.as(gtk.Window).present();
}
