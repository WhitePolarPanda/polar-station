//! Raw terminal transport for Ghostty in the managed Station build.
const std = @import("std");
const global = @import("../global.zig");
const configpkg = @import("../config.zig");
const termio = @import("../termio.zig");
const renderer = @import("../renderer.zig");

const Self = @This();
const Preview = struct { id: []const u8, revision: u64 };
const ChannelConfig = struct {
    channel: ?struct { id: []const u8 } = null,
    preview_channel: ?Preview = null,
};

// Only physical terminals own a DesktopTerminal. Preview surfaces sample their
// already parsed screen, including when the source belongs to another window.
var registry_lock: std.Io.Mutex = .init;
var registered: ?*Self = null;
const Handle = opaque {};
const log = std.log.scoped(.station_terminal);

extern fn polar_station_desktop_terminal_open_selected(
    [*:0]const u8,
    [*:0]const u8,
    ?[*:0]const u8,
    ?*const fn (?*anyopaque) callconv(.c) void,
    ?*anyopaque,
) ?*Handle;
extern fn polar_station_desktop_terminal_read(*Handle, [*]u8, usize) usize;
extern fn polar_station_desktop_terminal_read_revision(*Handle) u64;
extern fn polar_station_desktop_terminal_write(*Handle, [*]const u8, usize) bool;
extern fn polar_station_desktop_terminal_viewport(*Handle, u16, u16, u16, u16, bool) bool;
const Reading = extern struct { footer: u16, prompt: u16, target: u16, delay_ms: u16 };
extern fn polar_station_desktop_terminal_is_codex(*Handle) bool;
extern fn polar_station_desktop_reading_row([*]const u32, u16) u8;
extern fn polar_station_desktop_reading(*const [17]u8, u16, u16, u16, bool, bool) Reading;
extern fn polar_station_desktop_terminal_close(*Handle) void;

allocator: std.mem.Allocator,
config: [:0]const u8,
channels: std.json.Parsed(ChannelConfig),
next: ?*Self = null,
source_io: ?*termio.Termio = null,
source_revision: std.atomic.Value(u64) = .init(1),
watchers: std.atomic.Value(usize) = .init(0),
terminal_type: [:0]const u8,
locale: ?[:0]const u8,
handle: ?*Handle = null,
handle_lock: std.Io.Mutex = .init,
event: std.Io.Event = .unset,
stopping: std.atomic.Value(bool) = .init(false),
reader: ?std.Thread = null,
grid: renderer.GridSize = .{ .columns = 80, .rows = 24 },
pixels: renderer.ScreenSize = .{ .width = 0, .height = 0 },
focused: bool = false,
reading: ReadingState = .{},
read_timeout: std.Io.Timeout = .none, // Reader thread only.

// Protected by handle_lock. The reader takes the renderer mutex before
// handle_lock, the same ordering as Termio.resize.
const ReadingState = struct {
    tail: [17]u8 = @splat(0),
    hidden: u16 = 0,
    prompt: u16 = 0,
    pending: ?u16 = null,
    deadline: std.Io.Timestamp = .zero,
    toward_bottom: bool = false,
    enabled: bool = false,
    inspect_all: bool = true,
};

pub fn init(
    alloc: std.mem.Allocator,
    json_config: [:0]const u8,
    config: *const configpkg.Config,
    env: *const std.process.Environ.Map,
) !Self {
    const json = try alloc.dupeSentinel(u8, json_config, 0);
    errdefer alloc.free(json);
    const terminal_type: []const u8 = if (config.env.map.get("TERM")) |value|
        value
    else if (global.resourcesDir().host() != null)
        config.term
    else
        "xterm-256color";
    const term = try alloc.dupeSentinel(u8, terminal_type, 0);
    errdefer alloc.free(term);
    const locale: ?[:0]const u8 = locale: {
        for ([_][:0]const u8{ "LC_ALL", "LANG" }) |name| {
            const value: []const u8 = if (config.env.map.get(name)) |override|
                override
            else
                env.get(name) orelse continue;
            if (value.len == 0 or value.len > 128 or !std.unicode.utf8ValidateSlice(value)) continue;
            if (std.mem.trim(u8, value, " \t\r\n").len != value.len) continue;
            for (value) |byte| {
                if (std.ascii.isControl(byte)) break;
            } else break :locale try alloc.dupeSentinel(u8, value, 0);
        }
        break :locale null;
    };
    errdefer if (locale) |value| alloc.free(value);
    return .{
        .allocator = alloc,
        .config = json,
        .channels = try std.json.parseFromSlice(ChannelConfig, alloc, json, .{ .ignore_unknown_fields = true }),
        .terminal_type = term,
        .locale = locale,
    };
}

pub fn threadEnter(self: *Self, io: *termio.Termio) !void {
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    if (self.stopping.load(.acquire)) return error.StationTerminalClosing;
    if (self.channels.value.preview_channel != null) {
        self.register(io);
        errdefer self.unregister();
        self.reader = try std.Thread.spawn(.{}, previewLoop, .{ self, io });
        return;
    }
    const handle = polar_station_desktop_terminal_open_selected(
        self.config.ptr,
        self.terminal_type.ptr,
        if (self.locale) |value| value.ptr else null,
        wake,
        self,
    ) orelse
        return error.StationTerminalUnavailable;
    errdefer polar_station_desktop_terminal_close(handle);
    self.handle = handle;
    errdefer self.handle = null;
    self.register(io);
    errdefer self.unregister();
    self.reader = try std.Thread.spawn(.{}, readLoop, .{ self, io });
    self.reader.?.setName(global.io(), "station-reader") catch {};
}

pub fn stop(self: *Self) void {
    self.stopping.store(true, .release);
    self.event.set(global.io());
    self.handle_lock.lockUncancelable(global.io());
    const thread = self.reader;
    self.reader = null;
    self.handle_lock.unlock(global.io());
    self.unregister();
    if (thread) |reader| reader.join();
}

pub fn deinit(self: *Self) void {
    self.stop();
    if (self.handle) |handle| polar_station_desktop_terminal_close(handle);
    if (self.locale) |value| self.allocator.free(value);
    self.allocator.free(self.terminal_type);
    self.channels.deinit();
    self.allocator.free(self.config);
}

fn register(self: *Self, io: *termio.Termio) void {
    registry_lock.lockUncancelable(global.io());
    defer registry_lock.unlock(global.io());
    self.source_io = io;
    self.next = registered;
    registered = self;
    updateWatchers();
}

fn unregister(self: *Self) void {
    registry_lock.lockUncancelable(global.io());
    defer registry_lock.unlock(global.io());
    if (self.source_io == null) return;
    var slot = &registered;
    while (slot.*) |entry| : (slot = &entry.next) {
        if (entry == self) {
            slot.* = self.next;
            break;
        }
    }
    self.source_io = null;
    self.next = null;
    updateWatchers();
}

// Called only when surfaces enter or leave the process.
fn updateWatchers() void {
    var iter = registered;
    while (iter) |entry| : (iter = entry.next) entry.watchers.store(0, .release);
    iter = registered;
    while (iter) |entry| : (iter = entry.next) {
        const preview = entry.channels.value.preview_channel orelse continue;
        if (findSource(preview)) |source| _ = source.watchers.fetchAdd(1, .release);
        entry.event.set(global.io());
    }
}

fn findSource(preview: Preview) ?*Self {
    var iter = registered;
    while (iter) |source| : (iter = source.next) {
        const channel = source.channels.value.channel orelse continue;
        if (std.mem.eql(u8, channel.id, preview.id)) return source;
    }
    return null;
}

fn notifyPreviews(self: *Self) void {
    if (self.watchers.load(.acquire) == 0) return;
    const channel = self.channels.value.channel orelse return;
    registry_lock.lockUncancelable(global.io());
    defer registry_lock.unlock(global.io());
    var iter = registered;
    while (iter) |entry| : (iter = entry.next) {
        const preview = entry.channels.value.preview_channel orelse continue;
        if (std.mem.eql(u8, channel.id, preview.id)) entry.event.set(global.io());
    }
}

fn previewFrame(self: *Self, writer: *std.Io.Writer) !void {
    const preview = self.channels.value.preview_channel.?;
    registry_lock.lockUncancelable(global.io());
    defer registry_lock.unlock(global.io());
    const source = findSource(preview) orelse return writer.writeAll("Terminal view unavailable");
    const state = source.source_io.?.renderer_state;
    state.mutex.lockUncancelable(global.io());
    defer state.mutex.unlock(global.io());
    if (source.source_revision.load(.acquire) != preview.revision) return writer.writeAll("Terminal view unavailable");
    const screen = state.terminal.screens.active;
    const term = @import("../terminal/main.zig");
    var formatter: term.formatter.ScreenFormatter = .init(screen, .vt);
    const end = screen.pages.getBottomRight(.active) orelse return;
    formatter.content = .{ .selection = .init(screen.pages.getTopLeft(.active), end, false) };
    try formatter.format(writer);
}

fn previewLoop(self: *Self, io: *termio.Termio) void {
    while (true) {
        self.event.waitUncancelable(global.io());
        self.event.reset();
        if (self.stopping.load(.acquire)) return;
        var frame: std.Io.Writer.Allocating = .init(self.allocator);
        defer frame.deinit();
        frame.writer.writeAll("\x1b[0m\x1b[H\x1b[2J\x1b[?25l") catch return;
        self.previewFrame(&frame.writer) catch return;
        io.processOutput(frame.written());
        // Coalesce bursts while preserving an event arriving during this frame.
        global.io().sleep(.fromMilliseconds(50), .awake) catch return;
    }
}

fn wake(context: ?*anyopaque) callconv(.c) void {
    const self: *Self = @ptrCast(@alignCast(context orelse return));
    self.event.set(global.io());
}

fn readLoop(self: *Self, io: *termio.Termio) void {
    var bytes: [16 * 1024]u8 = undefined;
    while (true) {
        if (self.read_timeout == .none) {
            self.event.waitUncancelable(global.io());
        } else {
            self.event.waitTimeout(global.io(), self.read_timeout) catch |err| switch (err) {
                error.Timeout => {},
                error.Canceled => return,
            };
        }
        self.event.reset();
        while (!self.stopping.load(.acquire)) {
            self.handle_lock.lockUncancelable(global.io());
            const count = polar_station_desktop_terminal_read(self.handle.?, &bytes, bytes.len);
            self.source_revision.store(polar_station_desktop_terminal_read_revision(self.handle.?), .release);
            self.handle_lock.unlock(global.io());
            if (count == 0) {
                io.renderer_state.mutex.lockUncancelable(global.io());
                self.read_timeout = self.updateReading(io, false);
                io.renderer_state.mutex.unlock(global.io());
                break;
            }
            // Keep native parsing, trace spans and shared renderer wakeups intact.
            io.processOutput(bytes[0..count]);
            self.notifyPreviews();
            io.renderer_state.yieldToDemand(global.io());
        }
        if (self.stopping.load(.acquire)) return;
    }
}

// Called by Termio under its renderer mutex before dirty rows are consumed.
pub fn parsed(self: *Self, io: *termio.Termio) void {
    self.read_timeout = self.updateReading(io, true);
}

pub fn revealInput(self: *Self) void {
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    if (!self.reading.enabled) return;
    self.reading.enabled = false;
    self.event.set(global.io());
}

fn updateReading(self: *Self, io: *termio.Termio, output: bool) std.Io.Timeout {
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    const r = &self.reading;
    const terminal = &io.terminal;
    const screen = terminal.screens.active;
    if (!r.enabled and r.hidden == 0) {
        r.pending = null;
        r.inspect_all = true;
        return .none;
    }
    const active = polar_station_desktop_terminal_is_codex(self.handle.?);
    if (!active or !r.enabled or terminal.cols > 512 or screen.pages.viewport != .active) {
        if (r.hidden != 0) self.applyReading(io, 0);
        r.pending = null;
        r.inspect_all = true;
        if (!active) r.enabled = false;
        return .none;
    }
    // Enlarging the parser moves the old footer relative to its new bottom.
    // Do not treat those stale cells as a second resize before the PTY replies.
    if (!output and r.hidden != 0 and r.inspect_all) return .none;
    if (output or r.inspect_all) {
        var line: [512]u32 = undefined;
        const limit = @min(r.tail.len, terminal.rows / 2 + terminal.rows % 2);
        for (r.tail[0..limit], 0..) |*fact, i| {
            const pin = screen.pages.pin(.{ .active = .{ .y = @intCast(terminal.rows - i - 1) } }) orelse continue;
            if (!r.inspect_all and !pin.node.page().dirty and !pin.rowAndCell().row.dirty) continue;
            const cells = pin.cells(.all);
            for (cells, 0..) |cell, x| line[x] = cell.codepoint();
            fact.* = polar_station_desktop_reading_row(&line, terminal.cols);
        }
        r.inspect_all = false;
    }
    const result = polar_station_desktop_reading(&r.tail, terminal.rows, r.hidden, r.prompt, r.toward_bottom, false);
    if (result.target == r.hidden or self.grid.rows > 300 - result.target) {
        r.pending = null;
        return .none;
    }
    const now = std.Io.Timestamp.now(global.io(), .awake);
    if (r.pending != result.target) {
        if (global.environ().getPosix("POLAR_STATION_TRACE_DIR") != null)
            log.info("reading grid candidate rows={} extra={}", .{ terminal.rows, result.target });
        r.pending = result.target;
        r.deadline = now.addDuration(.fromMilliseconds(result.delay_ms));
    }
    if (now.nanoseconds < r.deadline.nanoseconds) return .{ .deadline = .{ .raw = r.deadline, .clock = .awake } };
    r.pending = null;
    self.applyReading(io, result.target);
    r.prompt = result.prompt;
    if (result.target == 0) r.enabled = false;
    return .none;
}

// The renderer keeps its physical bounds and top origin. Only the shared
// parser and its one PTY gain rows. No second Surface or extra scroll input.
fn applyReading(self: *Self, io: *termio.Termio, hidden: u16) void {
    const r = &self.reading;
    io.terminal.resize(io.alloc, .{
        .cols = self.grid.columns,
        .rows = self.grid.rows + hidden,
        .cell_size_px = .{ .width = io.terminal.width_px / io.terminal.cols, .height = io.terminal.height_px / io.terminal.rows },
    }) catch {
        r.enabled = false;
        return;
    };
    r.hidden = hidden;
    r.inspect_all = true;
    if (!self.publishViewport() and hidden != 0) {
        r.enabled = false;
        self.applyReading(io, 0);
    }
    io.wakeRenderer() catch {};
}

pub fn resize(self: *Self, grid: renderer.GridSize, pixels: renderer.ScreenSize) void {
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    self.grid = grid;
    self.pixels = pixels;
    self.reading = .{ .enabled = self.reading.enabled };
    _ = self.publishViewport();
}

pub fn focus(self: *Self, focused: bool) void {
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    self.focused = focused;
    _ = self.publishViewport();
    self.event.set(global.io());
}

fn publishViewport(self: *Self) bool {
    const handle = self.handle orelse return false;
    return polar_station_desktop_terminal_viewport(
        handle,
        self.grid.columns,
        self.grid.rows + self.reading.hidden,
        @intCast(@min(self.pixels.width, std.math.maxInt(u16))),
        @intCast(@min(self.pixels.height, std.math.maxInt(u16))),
        self.focused,
    );
}

fn readingInput(self: *Self, bytes: []const u8) void {
    const r = &self.reading;
    if (bytes.len == 0) return;
    if (std.mem.startsWith(u8, bytes, "\x1b[<64;") or std.mem.eql(u8, bytes, "\x1b[5~")) {
        const active = polar_station_desktop_terminal_is_codex(self.handle.?);
        if (!active) return;
        r.enabled = true;
        r.toward_bottom = false;
    } else if (!r.enabled) {
        return;
    } else if (std.mem.startsWith(u8, bytes, "\x1b[<65;") or std.mem.eql(u8, bytes, "\x1b[6~") or
        std.mem.eql(u8, bytes, "\x1b[F") or std.mem.eql(u8, bytes, "\x1bOF") or
        std.mem.eql(u8, bytes, "\x1b") or std.mem.startsWith(u8, bytes, "\x1b[<0;"))
    {
        r.toward_bottom = true;
    } else if (bytes[0] != 0x1b or std.mem.startsWith(u8, bytes, "\x1b[200~")) {
        r.enabled = false;
    } else return;
    self.event.set(global.io());
}

pub fn write(self: *Self, bytes: []const u8, linefeed: bool) void {
    const handle = self.handle orelse return;
    self.handle_lock.lockUncancelable(global.io());
    defer self.handle_lock.unlock(global.io());
    self.readingInput(bytes);
    if (!linefeed) {
        if (!send(handle, bytes)) log.warn("Station terminal input unavailable", .{});
        return;
    }
    var buffer: [16 * 1024]u8 = undefined;
    var count: usize = 0;
    for (bytes) |byte| {
        if (count >= buffer.len - 1) {
            if (!send(handle, buffer[0..count])) {
                log.warn("Station terminal input unavailable", .{});
                return;
            }
            count = 0;
        }
        buffer[count] = byte;
        count += 1;
        if (byte == '\r') {
            buffer[count] = '\n';
            count += 1;
        }
    }
    if (count > 0) {
        if (!send(handle, buffer[0..count])) {
            log.warn("Station terminal input unavailable", .{});
        }
    }
}

fn send(handle: *Handle, bytes: []const u8) bool {
    var offset: usize = 0;
    while (offset < bytes.len) {
        const chunk = bytes[offset..][0..@min(bytes.len - offset, 16 * 1024)];
        if (!polar_station_desktop_terminal_write(handle, chunk.ptr, chunk.len)) return false;
        offset += chunk.len;
    }
    return true;
}
