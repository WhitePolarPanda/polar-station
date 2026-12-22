//! Render the shared local Host preference in the Settings column.
const std = @import("std");
const gdk = @import("gdk");
const gtk = @import("gtk");
const c = @import("polar_station_c");
const json = @import("dictate.zig");
const Page = @import("settings_navigation.zig").Page;

const adw = @import("adw");
const glib = @import("glib");
const gobject = @import("gobject");

// Retain just the service widgets while a confirmation or command is pending.
// The owning Settings page may be destroyed or replaced during either.
const Service = struct {
    box: *gtk.Box,
    status: *gtk.Label,
    detail: *gtk.Label,
    start: *gtk.Button,
    stop: *gtk.Button,
    restart: *gtk.Button,
    message: *gtk.Label,
    action: u8 = 0,
    raw: [*c]u8 = null,

    fn update(self: *Service, value: std.json.Value) void {
        const running = json.boolean(value, "running");
        self.start.as(gtk.Widget).setVisible(@intFromBool(!running));
        self.stop.as(gtk.Widget).setVisible(@intFromBool(running));
        self.restart.as(gtk.Widget).setVisible(@intFromBool(running));
        inline for (.{ "status", "detail", "error" }, .{ self.status, self.detail, self.message }) |key, item| {
            const t = std.heap.c_allocator.dupeSentinel(u8, json.string(value, key), 0) catch return;
            defer std.heap.c_allocator.free(t);
            item.setLabel(t);
            item.as(gtk.Widget).setVisible(@intFromBool(t.len != 0));
        }
        if (running) self.status.as(gtk.Widget).addCssClass("success") else self.status.as(gtk.Widget).removeCssClass("success");
    }

    fn clicked(button: *gtk.Button, self: *Service) callconv(.c) void {
        if (self.action != 0) return;
        const root = self.box.as(gtk.Widget).getRoot() orelse return;
        const window = gobject.ext.cast(gtk.Window, root.as(gobject.Object)) orelse return;
        _ = self.box.as(gobject.Object).ref();
        self.action = if (button == self.start) 3 else if (button == self.stop) 4 else 5;
        self.box.as(gtk.Widget).setSensitive(0);
        if (self.action == 3) return self.run();
        const raw = c.polar_station_host_lifetime(true, 0) orelse return self.release();
        defer c.polar_station_desktop_string_free(raw);
        var arena = std.heap.ArenaAllocator.init(std.heap.c_allocator);
        defer arena.deinit();
        const a = arena.allocator();
        const v = std.json.parseFromSliceLeaky(std.json.Value, a, std.mem.span(raw), .{}) catch return self.release();
        const stop = self.action == 4;
        const message = std.fmt.allocPrintSentinel(a, "{s} {s}", .{ json.string(v, "impact"), if (stop) "Select Start Host to resume service." else "The Host will start again automatically." }, 0) catch return self.release();
        const dialog = adw.MessageDialog.new(window, if (stop) "Stop Host?" else "Restart Host?", message);
        dialog.addResponse("cancel", "Cancel");
        dialog.addResponse("accept", if (stop) "Stop Host" else "Restart Host");
        if (stop) dialog.setResponseAppearance("accept", .destructive);
        dialog.setDefaultResponse("cancel");
        dialog.setCloseResponse("cancel");
        _ = adw.MessageDialog.signals.response.connect(dialog, *Service, respond, self, .{});
        dialog.as(gtk.Window).present();
    }

    fn respond(dialog: *adw.MessageDialog, response: [*:0]const u8, self: *Service) callconv(.c) void {
        const accepted = std.mem.eql(u8, std.mem.span(response), "accept");
        dialog.as(gtk.Window).destroy();
        if (accepted) self.run() else self.release();
    }
    fn release(self: *Service) void {
        self.action = 0;
        self.box.as(gtk.Widget).setSensitive(1);
        self.box.as(gobject.Object).unref();
    }
    fn run(self: *Service) void {
        self.status.setLabel(if (self.action == 3) "Starting…" else if (self.action == 4) "Stopping…" else "Restarting…");
        const thread = std.Thread.spawn(.{}, worker, .{self}) catch {
            self.status.setLabel("Could not run Host command");
            return self.release();
        };
        thread.detach();
    }
    fn worker(self: *Service) void {
        self.raw = c.polar_station_host_lifetime(true, self.action);
        _ = glib.idleAddOnce(finished, self);
    }
    fn finished(data: ?*anyopaque) callconv(.c) void {
        const self: *Service = @ptrCast(@alignCast(data orelse return));
        defer self.release();
        self.status.setLabel("Could not read Host status");
        if (self.raw == null) return;
        defer c.polar_station_desktop_string_free(self.raw);
        const parsed = std.json.parseFromSlice(std.json.Value, std.heap.c_allocator, std.mem.span(self.raw), .{}) catch return;
        defer parsed.deinit();
        self.update(parsed.value);
    }
    fn destroy(data: ?*anyopaque) callconv(.c) void {
        const self: *Service = @ptrCast(@alignCast(data orelse return));
        std.heap.c_allocator.destroy(self);
    }
    fn mountControls(parent: *gtk.Box, value: std.json.Value, scope: [:0]const u8) void {
        const self = std.heap.c_allocator.create(Service) catch return;
        const box = gtk.Box.new(.vertical, 8);
        parent.append(box.as(gtk.Widget));
        box.as(gobject.Object).setDataFull("station-service", self, destroy);
        const header = gtk.Box.new(.horizontal, 8);
        box.append(header.as(gtk.Widget));
        const status = label(header, "", "heading");
        const caption = label(header, scope, "dim-label");
        caption.as(gtk.Widget).setHexpand(1);
        caption.setXalign(1);
        self.* = .{ .box = box, .status = status, .detail = label(box, "", "dim-label"), .message = label(box, "", "error"), .start = gtk.Button.newWithLabel("Start Host"), .stop = gtk.Button.newWithLabel("Stop Host…"), .restart = gtk.Button.newWithLabel("Restart Host…") };
        const buttons = gtk.Box.new(.horizontal, 8);
        for ([_]*gtk.Button{ self.start, self.restart, self.stop }) |button| {
            _ = gtk.Button.signals.clicked.connect(button, *Service, clicked, self, .{});
            buttons.append(button.as(gtk.Widget));
        }
        self.start.as(gtk.Widget).addCssClass("suggested-action");
        self.stop.as(gtk.Widget).addCssClass("destructive-action");
        box.append(buttons.as(gtk.Widget));
        self.update(value);
    }
};

pub const Editor = struct {
    local: bool,
    background: *gtk.CheckButton,
    app: *gtk.CheckButton,
    current: *gtk.Label,
    warning: *gtk.Label,
    err: *gtk.Label,
    actions: *gtk.Box,
    saved: bool,

    fn update(self: *Editor) void {
        const follow = self.app.getActive() != 0;
        self.err.as(gtk.Widget).setVisible(@intFromBool(self.err.getLabel()[0] != 0));
        self.actions.as(gtk.Widget).setVisible(@intFromBool(follow != self.saved));
        self.current.as(gtk.Widget).setVisible(@intFromBool(follow != self.saved));
        self.warning.as(gtk.Widget).setVisible(@intFromBool(follow and !self.saved));
    }

    fn changed(_: *gtk.CheckButton, page: *Page) callconv(.c) void {
        if (page.lifetime) |*self| self.update();
    }
    fn cancel(_: *gtk.Button, page: *Page) callconv(.c) void {
        reset(page);
    }
    fn keyPressed(_: *gtk.EventControllerKey, key: c_uint, _: c_uint, _: gdk.ModifierType, page: *Page) callconv(.c) c_int {
        if (key != gdk.KEY_Escape) return 0;
        const self = page.lifetime orelse return 0;
        if ((self.app.getActive() != 0) == self.saved) return 0;
        reset(page);
        return 1;
    }
    fn reset(page: *Page) void {
        const self = page.lifetime orelse return;
        self.err.setLabel("");
        (if (self.saved) self.app else self.background).setActive(1);
    }
    fn apply(_: *gtk.Button, page: *Page) callconv(.c) void {
        if (page.lifetime) |*self| {
            const raw = c.polar_station_host_lifetime(self.local, if (self.app.getActive() != 0) 2 else 1) orelse return;
            defer c.polar_station_desktop_string_free(raw);
            const parsed = std.json.parseFromSlice(std.json.Value, page.allocator, std.mem.span(raw), .{}) catch return;
            defer parsed.deinit();
            const v = parsed.value;
            if (!json.boolean(v, "enabled")) {
                const msg = if (json.string(v, "error").len > 0) "error" else "status";
                const z = page.allocator.dupeSentinel(u8, json.string(v, msg), 0) catch return;
                defer page.allocator.free(z);
                self.err.setLabel(z);
                self.update();
                return;
            }
            self.err.setLabel("");
            self.saved = json.boolean(v, "follow");
            if (std.fmt.allocPrintSentinel(page.allocator, "Current: {s}", .{json.string(v, if (self.saved) "app" else "background")}, 0)) |title| {
                defer page.allocator.free(title);
                self.current.setLabel(title);
            } else |_| {}
            self.update();
        }
    }
};

fn label(box: *gtk.Box, text: [:0]const u8, class: ?[:0]const u8) *gtk.Label {
    const item = gtk.Label.new(text);
    item.setXalign(0);
    item.setWrap(1);
    if (class) |name| item.as(gtk.Widget).addCssClass(name);
    box.append(item.as(gtk.Widget));
    return item;
}
fn choice(box: *gtk.Box, title: [:0]const u8, detail: [:0]const u8, badge: ?[:0]const u8) *gtk.CheckButton {
    const check = gtk.CheckButton.new();
    const rows = gtk.Box.new(.vertical, 5);
    inline for (.{ "Top", "Bottom", "Start", "End" }) |side| @field(gtk.Widget, "setMargin" ++ side)(rows.as(gtk.Widget), 10);
    _ = label(rows, title, "heading");
    _ = label(rows, detail, "dim-label");
    if (badge) |text| _ = label(rows, text, "accent");
    check.setChild(rows.as(gtk.Widget));
    check.as(gtk.Widget).addCssClass("station-host-mode");
    box.append(check.as(gtk.Widget));
    return check;
}
pub fn mount(page: *Page, local: bool, controller: anytype, comptime advanced: anytype) void {
    const raw = c.polar_station_host_lifetime(local, 0) orelse return;
    defer c.polar_station_desktop_string_free(raw);
    var arena = std.heap.ArenaAllocator.init(page.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const v = std.json.parseFromSliceLeaky(std.json.Value, a, std.mem.span(raw), .{}) catch return;
    const str = struct {
        fn get(alloc: std.mem.Allocator, value: std.json.Value, key: []const u8) [:0]const u8 {
            return alloc.dupeSentinel(u8, json.string(value, key), 0) catch "";
        }
    }.get;
    const box = gtk.Box.new(.vertical, 14);
    inline for (.{ "Top", "Bottom", "Start", "End" }) |side| @field(gtk.Widget, "setMargin" ++ side)(box.as(gtk.Widget), 14);
    const enabled = json.boolean(v, "enabled");
    if (enabled) {
        Service.mountControls(box, v, str(a, v, "scope"));
    } else {
        _ = label(box, str(a, v, "status"), "dim-label");
    }
    _ = label(box, str(a, v, "heading"), "title-3");
    const bg = choice(box, str(a, v, "background"), str(a, v, "background_detail"), str(a, v, "default_label"));
    const app = choice(box, str(a, v, "app"), str(a, v, "app_detail"), null);
    app.setGroup(bg);
    const saved = json.boolean(v, "follow");
    (if (saved) app else bg).setActive(1);
    for ([_]*gtk.CheckButton{ bg, app }) |item| {
        item.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        _ = gtk.CheckButton.signals.toggled.connect(item, *Page, Editor.changed, page, .{});
    }
    _ = label(box, str(a, v, "note"), "dim-label");
    const current = label(box, std.fmt.allocPrintSentinel(a, "Current: {s}", .{str(a, v, if (saved) "app" else "background")}, 0) catch "", "dim-label");
    const warn = label(box, str(a, v, "warning"), "warning");
    const err = label(box, str(a, v, "error"), "error");
    const actions = gtk.Box.new(.horizontal, 8);
    actions.as(gtk.Widget).setHalign(.end);
    const cancel = gtk.Button.newWithLabel(str(a, v, "cancel"));
    const apply = gtk.Button.newWithLabel(str(a, v, "apply"));
    apply.as(gtk.Widget).addCssClass("suggested-action");
    _ = gtk.Button.signals.clicked.connect(cancel, *Page, Editor.cancel, page, .{});
    _ = gtk.Button.signals.clicked.connect(apply, *Page, Editor.apply, page, .{});
    actions.append(cancel.as(gtk.Widget));
    actions.append(apply.as(gtk.Widget));
    box.append(actions.as(gtk.Widget));
    _ = label(box, str(a, v, "advanced"), "dim-label");
    const more = gtk.Button.newWithLabel(str(a, v, "switch"));
    _ = gtk.Button.signals.clicked.connect(more, @TypeOf(controller), advanced, controller, .{});
    box.append(more.as(gtk.Widget));
    page.lifetime = .{ .local = local, .app = app, .background = bg, .actions = actions, .err = err, .current = current, .warning = warn, .saved = saved };
    page.lifetime.?.update();
    const keys = gtk.EventControllerKey.new();
    keys.as(gtk.EventController).setPropagationPhase(.capture);
    _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Page, Editor.keyPressed, page, .{});
    box.as(gtk.Widget).addController(keys.as(gtk.EventController));
    page.mount(box.as(gtk.Widget));
}
