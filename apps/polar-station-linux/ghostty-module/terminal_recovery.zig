//! Thin GTK rendering of the Rust terminal recovery projection.
const std = @import("std");
const gtk = @import("gtk");
const content = @import("content_lifecycle.zig");

pub const Controls = struct {
    owner: *anyopaque,
    on_close: *const fn (*anyopaque, *Controls) void,
    close: *gtk.Button,
    row: *gtk.Box,
    action: ?Action = null,
    can_close: bool = false,
    lifecycle: *content.Lifecycle,
    socket: []const u8,
    channel: []const u8,
    generation: u64,
    revision: u64 = 1,
    surface: *gtk.Widget,
    box: *gtk.Box,
    heading: *gtk.Label,
    message: *gtk.Label,
    detail: *gtk.Label,
    retry: *gtk.Button,
    details: *gtk.Button,
    spinner: *gtk.Spinner,
    retry_enabled: bool = false,
    expanded: bool = false,

    const Action = enum { @"resume", start_tmux, start_codex, confirm_thread };

    pub fn create(allocator: std.mem.Allocator, owner: *anyopaque, on_close: *const fn (*anyopaque, *Controls) void, lifecycle: *content.Lifecycle, overlay: *gtk.Overlay, surface: *gtk.Widget, socket: []const u8, channel: []const u8, generation: u64) !*Controls {
        const self = try allocator.create(Controls);
        const box = gtk.Box.new(.vertical, 6);
        const spinner = gtk.Spinner.new();
        const message = gtk.Label.new("");
        message.setWrap(1);
        message.setMaxWidthChars(34);
        message.setXalign(0);
        const detail = gtk.Label.new("");
        detail.setWrap(1);
        detail.setMaxWidthChars(34);
        detail.setXalign(0);
        detail.as(gtk.Widget).setVisible(0);
        const retry = gtk.Button.newWithLabel("");
        const details = gtk.Button.newWithLabel("");
        const row = gtk.Box.new(.horizontal, 6);
        const close = gtk.Button.newWithLabel("Close  Esc");
        retry.as(gtk.Widget).addCssClass("suggested-action");
        for ([_]*gtk.Button{retry, close, details}) |button| {
            button.as(gtk.Widget).setSizeRequest(-1, 32);
            row.append(button.as(gtk.Widget));
        }
        const heading = gtk.Label.new("");
        heading.setWrap(1);
        heading.setMaxWidthChars(30);
        heading.setXalign(0);
        heading.as(gtk.Widget).addCssClass("dim-label");
        heading.as(gtk.Widget).addCssClass("caption");
        box.append(heading.as(gtk.Widget));
        box.append(spinner.as(gtk.Widget));
        box.append(message.as(gtk.Widget));
        box.append(row.as(gtk.Widget)); box.append(detail.as(gtk.Widget));
        const widget = box.as(gtk.Widget);
        widget.addCssClass("card");
        widget.setHalign(.end); widget.setValign(.start);
        widget.setMarginTop(8); widget.setMarginEnd(8); widget.setMarginStart(8);
        overlay.addOverlay(widget);
        overlay.setMeasureOverlay(widget, 0);
        overlay.setClipOverlay(widget, 1);
        self.* = .{ .on_close = on_close, .owner = owner, .close = close, .row = row, .surface = surface, .lifecycle = lifecycle, .socket = socket, .channel = channel, .generation = generation,
            .box = box, .heading = heading, .message = message, .detail = detail, .retry = retry, .details = details, .spinner = spinner };
        _ = gtk.Button.signals.clicked.connect(close, *Controls, closeClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(retry, *Controls, retryClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(details, *Controls, detailsClicked, self, .{});
        return self;
    }

    pub fn render(self: *Controls, view: std.json.ObjectMap) !void {
        const allocator = self.lifecycle.allocator;
        const message = try allocator.dupeSentinel(u8, (view.get("message") orelse return error.InvalidRecovery).string, 0);
        defer allocator.free(message);
        self.message.setText(message);
        inline for (.{ .{ "retry_label", self.retry }, .{ "details_label", self.details } }) |field| {
            const label = try allocator.dupeSentinel(u8, (view.get(field[0]) orelse return error.InvalidRecovery).string, 0);
            defer allocator.free(label);
            field[1].setLabel(label);
        }
        const time_label = (view.get("probe_time_label") orelse return error.InvalidRecovery).string;
        const reason = (view.get("detail") orelse return error.InvalidRecovery).string;
        const stamp = view.get("last_probe_unix_ms");
        const detail = if (stamp != null and stamp.? == .integer)
            try std.fmt.allocPrintSentinel(allocator, "{s}\n{s}: {d:0>2}:{d:0>2}:{d:0>2}", .{ reason, time_label, @mod(@divTrunc(stamp.?.integer, 3600000), 24), @mod(@divTrunc(stamp.?.integer, 60000), 60), @mod(@divTrunc(stamp.?.integer, 1000), 60) }, 0)
        else try allocator.dupeSentinel(u8, reason, 0);
        defer allocator.free(detail);
        self.detail.setText(detail);
        self.retry_enabled = (view.get("retry_enabled") orelse return error.InvalidRecovery).bool;
        self.retry.as(gtk.Widget).setSensitive(@intFromBool(self.retry_enabled));
        const phase = (view.get("phase") orelse return error.InvalidRecovery).string;
        self.action = if (view.get("action")) |value| switch (value) {
            .string => std.meta.stringToEnum(Action, value.string),
            else => null,
        } else null;
        self.can_close = std.mem.eql(u8, phase, "paused");
        const heading = try allocator.dupeSentinel(u8, reason, 0);
        defer allocator.free(heading);
        self.heading.setText(heading);
        self.heading.as(gtk.Widget).setVisible(@intFromBool(self.can_close));
        self.close.as(gtk.Widget).setVisible(@intFromBool(self.can_close));
        if (self.action == .@"resume") {
            const label = try std.fmt.allocPrintSentinel(allocator, "{s}  ↵", .{view.get("retry_label").?.string}, 0);
            defer allocator.free(label);
            self.retry.setLabel(label);
        }
        self.row.as(gtk.Orientable).setOrientation(if (self.surface.getWidth() < 380) .vertical else .horizontal);
        const busy = std.mem.eql(u8, phase, "probing") or std.mem.eql(u8, phase, "attaching");
        self.spinner.setSpinning(@intFromBool(busy));
        self.spinner.as(gtk.Widget).setVisible(@intFromBool(busy));
        self.retry.as(gtk.Widget).setVisible(@intFromBool(!std.mem.eql(u8, phase, "hidden") and !std.mem.eql(u8, phase, "ended") and !std.mem.eql(u8, phase, "recovered")));
        self.box.as(gtk.Widget).setVisible(@intFromBool((view.get("visible") orelse return error.InvalidRecovery).bool and !std.mem.eql(u8, phase, "hidden")));
    }
    pub fn perform(self: *Controls, close: bool) void {
        if (close) {
            if (self.can_close) self.on_close(self.owner, self);
        } else self.probe();
    }
    fn closeClicked(_: *gtk.Button, self: *Controls) callconv(.c) void { self.perform(true); }
    fn probe(self: *Controls) void {
        if (!self.retry_enabled) return;
        if (self.action) |action| {
            self.lifecycle.submitCommand(self.socket, self.channel, self.generation, self.revision, .{ .operation = "recover", .action = @tagName(action) }) catch return;
        } else self.lifecycle.submitOperation(self.socket, self.channel, self.generation, "probe_recovery") catch return;
    }
    fn retryClicked(_: *gtk.Button, self: *Controls) callconv(.c) void { self.probe(); }
    fn detailsClicked(_: *gtk.Button, self: *Controls) callconv(.c) void {
        self.expanded = !self.expanded; self.detail.as(gtk.Widget).setVisible(@intFromBool(self.expanded));
    }

};
