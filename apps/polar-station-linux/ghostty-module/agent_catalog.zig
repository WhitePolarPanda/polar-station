//! JSON/C ABI only. Graph, search and family reference rules are shared Rust.
const std = @import("std");
const c = @import("polar_station_c");
pub const Row = struct { root: usize, parent: ?usize, key: []const u8, group: []const u8, matches: bool, rank: ?usize };
pub const SessionEntry = struct {
    title: []const u8,
    identity: []const u8,
    summary: ?[]const u8 = null,
    kind: []const u8,
    host: []const u8,
    project: ?[]const u8 = null,
    activity: ?i64 = null,
    pane_order: ?usize = null,
};

pub fn projectSessions(allocator: std.mem.Allocator, input: anytype) !std.json.Parsed([]const usize) {
    const bytes = try std.json.Stringify.valueAlloc(allocator, input, .{});
    defer allocator.free(bytes);
    const result = c.polar_station_session_list_project(bytes.ptr, bytes.len) orelse return error.InvalidSessionList;
    defer c.polar_station_desktop_string_free(result);
    return std.json.parseFromSlice([]const usize, allocator, std.mem.span(result), .{ .allocate = .alloc_always });
}
pub fn project(allocator: std.mem.Allocator, input: anytype) !std.json.Parsed([]const Row) {
    const bytes = try std.json.Stringify.valueAlloc(allocator, input, .{ .emit_null_optional_fields = false });
    defer allocator.free(bytes);
    const result = c.polar_station_agent_catalog_project(bytes.ptr, bytes.len) orelse return error.InvalidCatalogInput;
    defer c.polar_station_desktop_string_free(result);
    return try std.json.parseFromSlice([]const Row, allocator, std.mem.span(result), .{ .allocate = .alloc_always });
}
