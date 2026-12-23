//! Thin Zig wake-and-drain adapter over the shared Rust desktop client.
//!
//! Socket connection, registered-ack readiness, heartbeat, reconnect,
//! generation fencing, and bounded queues belong to Rust. This module owns no
//! control IPC state machine and never carries Pane Host terminal bytes.

const global = @import("../../../global.zig");

const std = @import("std");
const c = @import("polar_station_c");

pub fn trace(stage: u32, identity: []const u8, generation: u64) void {
    c.polar_station_trace_native(stage, identity.ptr, identity.len, generation);
}

pub fn tracePresentation(key: u64, frame_counter: i64, presentation_us: i64) void {
    c.polar_station_trace_presentation(key, frame_counter, presentation_us);
}

pub const WakeFn = *const fn (?*anyopaque) void;

pub const Event = @import("framing.zig").Event;

pub const Client = struct {
    allocator: std.mem.Allocator,
    socket_path: []u8,
    registration: []u8,
    wake_fn: WakeFn,
    wake_context: ?*anyopaque,
    handle: ?*c.DesktopClientHandle = null,
    workspace_source: ?*c.StationWorkspaceSource = null,

    pub fn init(
        allocator: std.mem.Allocator,
        socket_path: []const u8,
        registration: []const u8,
        wake_fn: WakeFn,
        wake_context: ?*anyopaque,
    ) !Client {
        return .{
            .allocator = allocator,
            .socket_path = try allocator.dupe(u8, socket_path),
            .registration = try allocator.dupe(u8, registration),
            .wake_fn = wake_fn,
            .wake_context = wake_context,
        };
    }

    pub fn start(self: *Client) !void {
        if (self.handle != null) return error.AlreadyStarted;
        var parsed = try std.json.parseFromSlice(
            std.json.Value,
            self.allocator,
            self.registration,
            .{},
        );
        defer parsed.deinit();
        const native_path=try @import("native_workspace_store.zig").statePath(self.allocator);defer self.allocator.free(native_path);
        const preferences=try std.fs.path.join(self.allocator,&.{std.fs.path.dirname(native_path).?,"client-preferences.json"});defer self.allocator.free(preferences);
        const config = try std.json.Stringify.valueAlloc(self.allocator, .{
            .socket_path = self.socket_path,
            .client_state_path = preferences,
            .registration = parsed.value,
            .event_capacity = 256,
        }, .{});
        defer self.allocator.free(config);
        const config_z = try self.allocator.dupeSentinel(u8, config, 0);
        defer self.allocator.free(config_z);
        const handle = c.polar_station_desktop_client_new(
            config_z.ptr,
            wakeBridge,
            self,
        ) orelse return error.InvalidClientConfiguration;
        errdefer c.polar_station_desktop_client_free(handle);
        if (!c.polar_station_desktop_client_start(handle)) {
            return error.ClientStartFailed;
        }
        self.handle = handle;
        self.workspace_source = c.polar_station_workspace_source(handle);
    }

    pub fn deinit(self: *Client) void {
        c.polar_station_workspace_source_free(self.workspace_source);
        if (self.handle) |handle| {
            c.polar_station_desktop_client_stop(handle);
            c.polar_station_desktop_client_free(handle);
        }
        self.allocator.free(self.registration);
        self.allocator.free(self.socket_path);
        self.* = undefined;
    }

    pub fn sendJson(self: *Client, payload: []const u8) !void {
        const handle = self.handle orelse return error.NotStarted;
        const payload_z = try self.allocator.dupeSentinel(u8, payload, 0);
        defer self.allocator.free(payload_z);
        switch (c.polar_station_desktop_client_send_json_status(handle, payload_z.ptr)) {
            0 => {},
            1 => return error.NotConnected,
            2 => return error.OutboundQueueFull,
            3 => return error.ExtensionUnsupported,
            4 => return error.InvalidRequest,
            else => return error.NotStarted,
        }
    }

    pub fn backend(self:*Client,bytes:[]const u8) !void {
        const json=try self.allocator.dupeSentinel(u8,bytes, 0);defer self.allocator.free(json);
        if(!c.polar_station_desktop_client_backend_json(self.handle,json.ptr))return error.BackendRequestBusy;
    }
    pub fn syncBackendSocket(self:*Client) !void {
        const raw=c.polar_station_desktop_client_backend_socket(self.handle) orelse return error.BackendUnavailable;
        defer c.polar_station_desktop_string_free(raw);
        const owned=try self.allocator.dupe(u8,std.mem.span(raw));self.allocator.free(self.socket_path);self.socket_path=owned;
    }
    pub fn currentGeneration(self: *Client) u64 { return c.polar_station_desktop_client_generation(self.handle); }

    pub fn cancelRequest(self: *Client, id: []const u8) void {
        const handle = self.handle orelse return;
        const id_z = self.allocator.dupeSentinel(u8, id, 0) catch return;
        defer self.allocator.free(id_z);
        c.polar_station_desktop_client_cancel_request(handle, c.polar_station_desktop_client_generation(handle), id_z.ptr);
    }
    pub fn retryNow(self: *Client) !void {
        const handle = self.handle orelse return error.NotStarted;
        if (!c.polar_station_desktop_client_retry_now(handle)) {
            return error.RetryUnavailable;
        }
    }

    pub fn sendSessionJson(self: *Client, request: []const u8) !void {
        const handle = self.handle orelse return error.NotStarted;
        const json = try self.allocator.dupeSentinel(u8, request, 0);
        defer self.allocator.free(json);
        if (!c.polar_station_desktop_client_session_json(handle,json.ptr)) return error.OutboundQueueFull;
    }

    pub fn nativeStateJson(self: *Client, request: []const u8) !void {
        const handle = self.handle orelse return error.NotStarted;
        const json = try self.allocator.dupeSentinel(u8, request, 0);
        defer self.allocator.free(json);
        if (!c.polar_station_desktop_client_layout_request_json(handle, json.ptr)) return error.OutboundUnavailable;
    }

    pub fn sendContentJson(self: *Client, socket_path: []const u8, request_json: []const u8) !void {
        const handle = self.handle orelse return error.NotStarted;
        var parsed = try std.json.parseFromSlice(std.json.Value, self.allocator, request_json, .{});
        defer parsed.deinit();
        const payload = try std.json.Stringify.valueAlloc(self.allocator, .{
            .socket_path = socket_path,
            .request = parsed.value,
        }, .{});
        defer self.allocator.free(payload);
        const payload_z = try self.allocator.dupeSentinel(u8, payload, 0);
        defer self.allocator.free(payload_z);
        if (!c.polar_station_desktop_client_send_content_json(handle, payload_z.ptr)) return error.ContentQueueBusy;
    }

    /// Ownership of the returned allocation passes to the caller.
    pub fn pop(self: *Client) ?Event {
        const handle = self.handle orelse return null;
        const raw = c.polar_station_desktop_client_pop_event_json(handle) orelse
            return null;
        defer c.polar_station_desktop_string_free(raw);
        return @import("framing.zig").decodeEvent(self.allocator, std.mem.span(raw));
    }

    pub fn hasPending(self: *Client) bool {
        const handle = self.handle orelse return false;
        return c.polar_station_desktop_client_has_pending(handle);
    }

    fn wakeBridge(context: ?*anyopaque) callconv(.c) void {
        const self: *Client = @ptrCast(@alignCast(context orelse return));
        self.wake_fn(self.wake_context);
    }
};

pub fn resolveSocketPath(allocator: std.mem.Allocator) ![]u8 {
    if (global.environ().getAlloc(allocator, "POLAR_TMUX_IPC_SOCKET")) |path| {
        if (path.len == 0) {
            allocator.free(path);
            return error.InvalidSocketPath;
        }
        return path;
    } else |error_value| switch (error_value) {
        error.EnvironmentVariableMissing => {},
        else => return error_value,
    }
    const runtime_dir = try global.environ().getAlloc(allocator, "XDG_RUNTIME_DIR");
    defer allocator.free(runtime_dir);
    if (runtime_dir.len == 0) return error.InvalidSocketPath;
    return std.fs.path.join(allocator, &.{ runtime_dir, "polar-tmux", "host.sock" });
}


