//! Native GPU host loader. One library/engine lives for the frontend process.

const global = @import("../../../global.zig");
const std = @import("std");
const gtk = @import("gtk");
const glib = @import("glib");
var library: ?std.DynLib = null;
const Create = *const fn ([*:0]const u8, [*:0]const u8, [*:0]const u8, *?*glib.Error) callconv(.c) ?*gtk.Widget;
var create_fn: ?Create = null;

fn loadProject(allocator: std.mem.Allocator) ![:0]u8 {
    const root = global.environ().getAlloc(allocator, "POLAR_STATION_GRAPHICS_RUNTIME") catch |err| switch (err) {
        error.EnvironmentVariableMissing => blk: {
            const exe = try std.process.executablePathAlloc(global.io(), allocator);
            defer allocator.free(exe);
            const dir = std.fs.path.dirname(exe) orelse return error.InvalidExecutablePath;
            break :blk try std.fs.path.join(allocator, &.{ dir, "graphics" });
        },
        else => return err,
    };
    defer allocator.free(root);
    if (library == null) {
        const path = try std.fs.path.join(allocator, &.{ root, "libpolar_graphics_gtk.so" });
        defer allocator.free(path);
        var loaded = try std.DynLib.open(path);
        errdefer loaded.close();
        create_fn = loaded.lookup(Create, "polar_graphics_gtk_create_pane") orelse return error.GraphicsEntryMissing;
        library = loaded;
    }
    return std.fs.path.joinZ(allocator, &.{ root, "project" });
}

// Only prime an already running engine. The first visible GLArea render or
// a prepared result page starts the shared engine through the GTK adapter.
pub fn prepareSearchPipelines() void {
    const lib = if (library) |*loaded| loaded else return;
    const prime = lib.lookup(*const fn () callconv(.c) void, "polar_graphics_gtk_prepare_search_pipelines") orelse return;
    prime();
}

pub fn create(allocator: std.mem.Allocator, view_id: []const u8) !*gtk.Widget {
    const project = try loadProject(allocator);
    defer allocator.free(project);
    var failure: ?*glib.Error = null;
    const identity = try allocator.dupeSentinel(u8, view_id, 0);
    defer allocator.free(identity);
    const widget = create_fn.?(project, "res://itree_workspace.tscn", identity, &failure);
    if (failure) |value| {
        std.log.err("Idea Tree graphics: {s}", .{value.f_message orelse "unavailable"});
        value.free();
    }
    return widget orelse error.GraphicsUnavailable;
}


pub fn shutdown() void {
    if (library) |*loaded| {
        const Shutdown = *const fn (*?*glib.Error) callconv(.c) c_int;
        const stop = loaded.lookup(Shutdown, "polar_graphics_gtk_shutdown") orelse return;
        var failure: ?*glib.Error = null;
        if (stop(&failure) == 0) {
            if (failure) |value| {
                std.log.err("Graphics shutdown: {s}", .{value.f_message orelse "unavailable"});
                value.free();
            }
        }
    }
}

pub fn retire(widget: *gtk.Widget) void {
    if (library) |*loaded| {
        const Retire = *const fn (*gtk.Widget) callconv(.c) void;
        const release = loaded.lookup(Retire, "polar_graphics_gtk_retire") orelse return;
        release(widget);
    }
}

pub const HostEvent = *const fn ([*:0]const u8, ?*anyopaque) callconv(.c) void;
pub fn subscribe(widget: *gtk.Widget, callback: ?HostEvent, context: ?*anyopaque) void {
    if (library) |*loaded| {
        const Subscribe = *const fn (*gtk.Widget, ?HostEvent, ?*anyopaque) callconv(.c) void;
        const call = loaded.lookup(Subscribe, "polar_graphics_gtk_subscribe") orelse return;
        call(widget, callback, context);
    }
}
pub fn preparePage(widget: *gtk.Widget, query: [:0]const u8, width: c_int, height: c_int, scale: c_int) void {
    const Prepare = *const fn (*gtk.Widget, [*:0]const u8, c_int, c_int, c_int) callconv(.c) void;
    if (library) |*loaded| if (loaded.lookup(Prepare, "polar_graphics_gtk_prepare_page")) |call| call(widget, query, width, height, scale);
}
pub fn finishPreparation(widget: *gtk.Widget) void {
    const Finish = *const fn (*gtk.Widget) callconv(.c) void;
    if (library) |*loaded| if (loaded.lookup(Finish, "polar_graphics_gtk_finish_preparation")) |call| call(widget);
}

pub fn command(widget: *gtk.Widget, action: [:0]const u8, query: [:0]const u8) void {
    if (library) |*loaded| {
        const Command = *const fn (*gtk.Widget, [*:0]const u8, [*:0]const u8) callconv(.c) void;
        const call = loaded.lookup(Command, "polar_graphics_gtk_command") orelse return;
        call(widget, action, query);
    }
}
