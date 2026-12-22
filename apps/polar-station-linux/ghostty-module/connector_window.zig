//! Native connector drafts. Rust owns configuration revisions and routing policy.
const auxiliary = @import("auxiliary_window.zig");
const std = @import("std");
const gtk = @import("gtk");
const gobject = @import("gobject");
const Application = @import("../class/application.zig").Application;
const codex = @import("codex.zig");
const Connector = struct { id: []const u8 = "", host_id: []const u8 = "", provider: []const u8 = "telegram", connection_ref: ?[]const u8 = null, enabled: bool = false, allowed_source_hosts: []const []const u8 = &.{} };
const Route = struct { endpoint_id: []const u8 = "", thread_id: ?[]const u8 = null, connector_id: []const u8 = "", destination_ref: []const u8 = "current", enabled: bool = false };
const Settings = struct { revision: u64 = 0, connectors: []const Connector = &.{}, routes: []const Route = &.{}, disabled_monitors: []const []const u8 = &.{} };
const Stream = struct { id: []const u8, connector_id: []const u8, thread_id: []const u8, title: []const u8, return_host_id: []const u8, return_endpoint_id: []const u8, status: []const u8, error_code: ?[]const u8 = null };
const Frame = struct { type: []const u8, response: struct { api: []const u8, request_id: []const u8, result: struct { kind: []const u8, code: ?[]const u8 = null, result: ?struct { kind: []const u8, host_id: ?[]const u8 = null, settings: ?Settings = null, streams: ?[]const Stream = null, code: ?[]const u8 = null } = null } } };
const ConnectorFields = struct { id: *gtk.Entry, host: *gtk.ComboBoxText, provider: *gtk.ComboBoxText, enabled: *gtk.CheckButton, sources: *gtk.Entry, remove: *gtk.CheckButton };
const RouteFields = struct { endpoint: *gtk.Entry, thread: *gtk.Entry, connector: *gtk.Entry, destination: *gtk.Entry, enabled: *gtk.CheckButton, remove: *gtk.CheckButton };
const Monitor = struct { id: []const u8, enabled: *gtk.CheckButton, selected: ?*gtk.CheckButton = null };
const Phase = enum { settings, sources, save, streams, return_route };
pub const Send = *const fn (?*anyopaque, []const u8) anyerror!void;
pub const Panel = struct {
    allocator: std.mem.Allocator,
    app: *Application,
    send: Send,
    context: ?*anyopaque,
    content: ?*gtk.Box = null,
    body: ?*gtk.Box = null,
    connector_box: ?*gtk.Box = null,
    batch_connector: ?*gtk.Entry = null,
    batch_destination: ?*gtk.Entry = null,
    batch_enabled: ?*gtk.CheckButton = null,
    route_box: ?*gtk.Box = null,
    status: ?*gtk.Label = null,
    save: ?*gtk.Button = null,
    frame: ?std.json.Parsed(Frame) = null,
    stream_frame: ?std.json.Parsed(Frame) = null,
    stream_connector: ?*gtk.Entry = null,
    stream_selector: ?*gtk.ComboBoxText = null,
    stream_status: ?*gtk.Label = null,
    return_host: ?*gtk.Entry = null,
    return_endpoint: ?*gtk.Entry = null,
    source_frame: ?std.json.Parsed(codex.Frame) = null,
    connectors: std.ArrayList(ConnectorFields) = .empty,
    routes: std.ArrayList(RouteFields) = .empty,
    monitors: std.ArrayList(Monitor) = .empty,
    strings: std.heap.ArenaAllocator,
    pending: ?[]u8 = null,
    phase: Phase = .settings,
    available: bool = false,
    codex_available: bool = false,
    host: ?[]u8 = null,
    sequence: u64 = 0,
    nonce: u64,
    pub fn init(a: std.mem.Allocator, app: *Application, send: Send, context: ?*anyopaque) Panel {
        return .{ .allocator = a, .app = app, .send = send, .context = context, .strings = std.heap.ArenaAllocator.init(a), .nonce = @import("station_random.zig").int(u64) };
    }
    pub fn deinit(self: *Panel) void {
        self.clearPending();
        if (self.content) |root| root.as(gobject.Object).unref();
        if (self.frame) |*f| f.deinit();
        if (self.stream_frame) |*f| f.deinit();
        if (self.source_frame) |*f| f.deinit();
        if (self.host) |h| self.allocator.free(h);
        self.connectors.deinit(self.allocator);
        self.routes.deinit(self.allocator);
        self.monitors.deinit(self.allocator);
        self.strings.deinit();
    }
    pub fn connected(self: *Panel, host: []const u8, supported: bool, has_codex: bool) void {
        if (self.host) |h| self.allocator.free(h);
        self.host = self.allocator.dupe(u8, host) catch null;
        self.available = supported;
        self.codex_available = has_codex;
        self.sensitivity();
    }
    pub fn disconnected(self: *Panel) void {
        self.available = false;
        self.clearPending();
        self.message("Host disconnected; your draft is preserved.");
        self.sensitivity();
    }
    pub fn changed(self: *Panel) void {
        if (self.frame != null and self.pending == null) self.message("Host state changed. Save checks your configuration revision; Reload discards this draft.");
    }
    pub fn embed(self: *Panel) auxiliary.ContentLease {
        self.ensure();
        if (self.frame == null) self.request(.settings, .{ .kind = "get_settings" });
        return auxiliary.ContentLease.borrow(self.content.?.as(gtk.Widget));
    }
    fn z(self: *Panel, s: []const u8) [:0]const u8 {
        return self.strings.allocator().dupeSentinel(u8, s, 0) catch "";
    }
    fn message(self: *Panel, s: []const u8) void {
        if (self.status) |l| l.setLabel(self.z(s));
    }
    fn settings(self: *Panel) Settings {
        return if (self.frame) |f| if (f.value.response.result.result) |r| r.settings orelse .{} else .{} else .{};
    }
    fn sources(self: *Panel) codex.Settings {
        return if (self.source_frame) |f| f.value.response.result.settings orelse .{} else .{};
    }
    fn clearPending(self: *Panel) void {
        if (self.pending) |id| self.allocator.free(id);
        self.pending = null;
    }
    fn sensitivity(self: *Panel) void {
        if (self.body) |b| b.as(gtk.Widget).setSensitive(@intFromBool(self.available and self.pending == null and self.frame != null));
        if (self.save) |b| b.as(gtk.Widget).setSensitive(@intFromBool(self.available and self.pending == null and self.frame != null));
    }
    fn request(self: *Panel, phase: Phase, command: anytype) void {
        if (!self.available or self.pending != null) return;
        self.sequence +%= 1;
        const id = std.fmt.allocPrint(self.allocator, "connector-{x}-{d}", .{ self.nonce, self.sequence }) catch return;
        const bytes = if (phase == .sources) codex.encode(self.allocator, id, self.host orelse "", command) catch {
            self.allocator.free(id);
            return;
        } else std.json.Stringify.valueAlloc(self.allocator, .{ .type = "application_request", .request = .{ .protocol_version = 1, .api = "notification_v1", .request_id = id, .command = .{ .kind = "connector", .command = command } } }, .{}) catch {
            self.allocator.free(id);
            return;
        };
        defer self.allocator.free(bytes);
        self.pending = id;
        self.phase = phase;
        self.sensitivity();
        self.send(self.context, bytes) catch {
            self.clearPending();
            self.message("Request failed; your draft is preserved.");
            self.sensitivity();
        };
    }
    pub fn requestFailed(self: *Panel, id: []const u8, failure_message: []const u8) bool {
        const pending = self.pending orelse return false;
        if (!std.mem.eql(u8, pending, id)) return false;
        self.clearPending();
        self.message(failure_message);
        self.sensitivity();
        return true;
    }
    pub fn receive(self: *Panel, payload: []const u8) void {
        const id = self.pending orelse return;
        if (self.phase == .sources) {
            var parsed = codex.decode(self.allocator, payload) catch return;
            if (!std.mem.eql(u8, parsed.value.response.request_id, id)) {
                parsed.deinit();
                return;
            }
            self.clearPending();
            if (self.source_frame) |*f| f.deinit();
            self.source_frame = parsed;
            self.render();
            return;
        }
        var parsed = std.json.parseFromSlice(Frame, self.allocator, payload, .{ .ignore_unknown_fields = true, .allocate = .alloc_always }) catch return;
        if (!std.mem.eql(u8, parsed.value.response.request_id, id) or !std.mem.eql(u8, parsed.value.response.api, "notification_v1")) {
            parsed.deinit();
            return;
        }
        const phase = self.phase;
        self.clearPending();
        const result = parsed.value.response.result.result orelse {
            self.message(parsed.value.response.result.code orelse "Connector unavailable");
            parsed.deinit();
            self.sensitivity();
            return;
        };
        if (phase == .streams) {
            if (result.streams) |streams| {
                if (self.stream_selector) |selector| {
                    selector.removeAll();
                    for (streams) |stream| selector.append(self.z(stream.id), self.z(stream.title));
                }
                if (self.stream_frame) |*f| f.deinit();
                self.stream_frame = parsed;
                if (streams.len > 0) _ = self.stream_selector.?.as(gtk.ComboBox).setActiveId(self.z(streams[0].id));
                self.message(if (streams.len == 0) "No message streams." else "Message streams loaded.");
            } else {
                self.message(result.code orelse "Streams unavailable");
                parsed.deinit();
            }
            self.sensitivity();
            return;
        }
        if (phase == .return_route) {
            self.message(if (std.mem.eql(u8, result.kind, "acknowledged")) "Reply destination updated. Reload streams before another change." else result.code orelse "Reply destination update failed");
            parsed.deinit();
            self.sensitivity();
            return;
        }
        if (result.settings == null) {
            self.message(result.code orelse "Unexpected connector response");
            parsed.deinit();
            self.sensitivity();
            return;
        }
        if (self.frame) |*f| f.deinit();
        self.frame = parsed;
        if (phase == .settings and self.codex_available) {
            self.request(.sources, .{ .kind = "get_settings" });
        } else {
            self.render();
        }
    }
    fn ensure(self: *Panel) void {
        if (self.content != null) return;
        const root = gtk.Box.new(.vertical, 10);
        _ = root.as(gobject.Object).refSink();
        inline for (.{ "setMarginTop", "setMarginBottom", "setMarginStart", "setMarginEnd" }) |method| {
            @field(gtk.Widget, method)(root.as(gtk.Widget), 16);
        }
        self.status = gtk.Label.new("Select monitoring sources and message senders independently.");
        self.status.?.setWrap(1);
        self.status.?.setSelectable(1);
        root.append(self.status.?.as(gtk.Widget));
        const scroll = gtk.ScrolledWindow.new();
        scroll.as(gtk.Widget).setVexpand(1);
        self.body = gtk.Box.new(.vertical, 10);
        scroll.setChild(self.body.?.as(gtk.Widget));
        root.append(scroll.as(gtk.Widget));
        const footer = gtk.Box.new(.horizontal, 8);
        const reload = gtk.Button.newWithLabel("Reload and discard draft");
        if (reload.getChild()) |child| if (gobject.ext.cast(gtk.Label,child.as(gobject.Object))) |caption| caption.setWrap(1);
        connect(reload, reloadClicked, self);
        footer.append(reload.as(gtk.Widget));
        self.save = gtk.Button.newWithLabel("Save");
        connect(self.save.?, saveClicked, self);
        footer.append(self.save.?.as(gtk.Widget));
        root.append(footer.as(gtk.Widget));
        self.content = root;
        self.sensitivity();
    }
    fn label(self: *Panel, box: *gtk.Box, value: []const u8) void {
        const l = gtk.Label.new(self.z(value));
        l.setWrap(1);
        l.setXalign(0);
        box.append(l.as(gtk.Widget));
    }
    fn entry(self: *Panel, box: *gtk.Box, title: []const u8, value: []const u8) *gtk.Entry {
        self.label(box, title);
        const e = gtk.Entry.new();
        e.as(gtk.Editable).setText(self.z(value));
        box.append(e.as(gtk.Widget));
        return e;
    }
    fn check(self: *Panel, box: *gtk.Box, title: []const u8, enabled: bool) *gtk.CheckButton {
        const c = gtk.CheckButton.newWithLabel(self.z(title));
        c.setActive(@intFromBool(enabled));
        box.append(c.as(gtk.Widget));
        return c;
    }
    fn render(self: *Panel) void {
        const body = self.body orelse return;
        while (body.as(gtk.Widget).getFirstChild()) |child| body.remove(child);
        self.connectors.clearRetainingCapacity();
        self.routes.clearRetainingCapacity();
        self.monitors.clearRetainingCapacity();
        _ = self.strings.reset(.retain_capacity);
        self.message("Edit this Host’s routing. Save validates the configuration; a conflict preserves your draft.");
        const cfg = self.settings();
        self.label(body, "App-server monitoring");
        for (self.sources().endpoints) |e| {
            var enabled = true;
            for (cfg.disabled_monitors) |id| {
                if (std.mem.eql(u8, id, e.id)) {
                    enabled = false;
                    break;
                }
            }
            self.monitors.append(self.allocator, .{ .id = e.id, .enabled = self.check(body, e.id, enabled) }) catch return;
        }
        self.label(body, "Message connectors");
        self.connector_box = gtk.Box.new(.vertical, 12);
        body.append(self.connector_box.?.as(gtk.Widget));
        for (cfg.connectors) |c| self.addConnector(c);
        const add = gtk.Button.newWithLabel("Add connector");
        connect(add, addConnectorClicked, self);
        body.append(add.as(gtk.Widget));
        self.label(body, "Apply to selected endpoints");
        self.label(body, "Direct Telegram replies use the original message for 24 hours. Topic replies return to the linked session. Unknown deliveries are never retried automatically.");
        if (!self.sources().telegram.enabled) self.label(body, "Telegram is off on this Host. Check Telegram setup for the sender and allowed accounts.");
        for (self.monitors.items) |*monitor| monitor.selected = self.check(body, monitor.id, false);
        self.batch_connector = self.entry(body, "Connector name", "");
        self.batch_destination = self.entry(body, "Destination name", "");
        self.batch_enabled = self.check(body, "Send completions", false);
        const apply = gtk.Button.newWithLabel("Apply to draft");
        connect(apply, applyBatchClicked, self);
        body.append(apply.as(gtk.Widget));
        self.label(body, "Only endpoint defaults change. Session overrides stay in place. Save to apply the draft.");
        self.label(body, "Routes — leave session ID empty for all sessions");
        self.route_box = gtk.Box.new(.vertical, 12);
        body.append(self.route_box.?.as(gtk.Widget));
        for (cfg.routes) |r| self.addRoute(r);
        const add_route = gtk.Button.newWithLabel("Add route");
        connect(add_route, addRouteClicked, self);
        body.append(add_route.as(gtk.Widget));
        self.label(body, "Message streams on this Host");
        self.stream_connector = self.entry(body, "Saved local connector name", "");
        const streams_button = gtk.Button.newWithLabel("Load message streams");
        connect(streams_button, streamsClicked, self);
        body.append(streams_button.as(gtk.Widget));
        self.stream_selector = gtk.ComboBoxText.new();
        _ = gtk.ComboBox.signals.changed.connect(self.stream_selector.?.as(gtk.ComboBox), *Panel, streamChanged, self, .{});
        body.append(self.stream_selector.?.as(gtk.Widget));
        self.stream_status = gtk.Label.new("");
        self.stream_status.?.setWrap(1);
        self.stream_status.?.setSelectable(1);
        body.append(self.stream_status.?.as(gtk.Widget));
        self.return_host = self.entry(body, "Reply Host ID", "");
        self.return_endpoint = self.entry(body, "App-server source ID on the reply Host", "");
        self.label(body, "Pending or uncertain replies must be resolved before changing destination.");
        const return_button = gtk.Button.newWithLabel("Apply reply destination");
        connect(return_button, returnClicked, self);
        body.append(return_button.as(gtk.Widget));
        self.sensitivity();
    }
    fn selectedStream(self: *Panel) ?Stream {
        const selected = combo(self.stream_selector orelse return null);
        const frame = self.stream_frame orelse return null;
        const result = frame.value.response.result.result orelse return null;
        for (result.streams orelse return null) |stream| {
            if (std.mem.eql(u8, selected, stream.id)) return stream;
        }
        return null;
    }
    fn addConnector(self: *Panel, c: Connector) void {
        const box = gtk.Box.new(.vertical, 5);
        self.connector_box.?.append(box.as(gtk.Widget));
        const id = self.entry(box, "Connector name", c.id);
        const provider = gtk.ComboBoxText.new();
        provider.append("telegram", "Telegram");
        provider.append("imessage", "iMessage");
        _ = provider.as(gtk.ComboBox).setActiveId(self.z(c.provider));
        box.append(provider.as(gtk.Widget));
        self.label(box, "Host");
        const host = gtk.ComboBoxText.new();
        host.append("", "This Host");
        for (self.sources().host_connections) |h| host.append(self.z(h.id), self.z(h.id));
        if (c.connection_ref) |ref| {
            var found = false;
            for (self.sources().host_connections) |h| {
                if (std.mem.eql(u8, h.id, ref)) {
                    found = true;
                    break;
                }
            }
            if (!found) host.append(self.z(ref), self.z(ref));
        }
        _ = host.as(gtk.ComboBox).setActiveId(self.z(c.connection_ref orelse ""));
        box.append(host.as(gtk.Widget));
        const joined = std.mem.join(self.strings.allocator(), ",", c.allowed_source_hosts) catch "";
        const sources_field = self.entry(box, "Allowed source Host IDs (comma separated)", joined);
        self.label(box, "Telegram needs private Topics enabled. Native iMessage threads remain unavailable pending Messages integration verification.");
        self.connectors.append(self.allocator, .{ .id = id, .host = host, .provider = provider, .sources = sources_field, .enabled = self.check(box, "Enabled", c.enabled), .remove = self.check(box, "Remove on save", false) }) catch {};
    }
    fn addRoute(self: *Panel, r: Route) void {
        const box = gtk.Box.new(.vertical, 5);
        self.route_box.?.append(box.as(gtk.Widget));
        self.routes.append(self.allocator, .{ .endpoint = self.entry(box, "Monitoring source", r.endpoint_id), .thread = self.entry(box, "Session ID (optional)", r.thread_id orelse ""), .connector = self.entry(box, "Connector name", r.connector_id), .destination = self.entry(box, "Destination name", r.destination_ref), .enabled = self.check(box, "Send completions", r.enabled), .remove = self.check(box, "Remove on save", false) }) catch {};
    }
    fn saveDraft(self: *Panel) void {
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        var connectors: std.ArrayList(Connector) = .empty;
        var routes: std.ArrayList(Route) = .empty;
        var disabled: std.ArrayList([]const u8) = .empty;
        for (self.connectors.items, 0..) |c, i| {
            if (c.remove.getActive() != 0) continue;
            const ref = combo(c.host);
            var host = self.host orelse "";
            if (ref.len > 0) {
                var found = false;
                for (self.sources().host_connections) |h| {
                    if (std.mem.eql(u8, ref, h.id)) {
                        host = h.host_id;
                        found = true;
                        break;
                    }
                }
                if (!found and i < self.settings().connectors.len) host = self.settings().connectors[i].host_id;
            }
            var allowed: std.ArrayList([]const u8) = .empty;
            var parts = std.mem.splitScalar(u8, text(c.sources), ',');
            while (parts.next()) |part| {
                const item = std.mem.trim(u8, part, " \t\r\n");
                if (item.len > 0) allowed.append(a, item) catch return;
            }
            connectors.append(a, .{ .id = text(c.id), .host_id = host, .provider = combo(c.provider), .connection_ref = if (ref.len == 0) null else ref, .enabled = c.enabled.getActive() != 0, .allowed_source_hosts = allowed.items }) catch return;
        }
        for (self.routes.items) |r| {
            if (r.remove.getActive() != 0) continue;
            const thread = text(r.thread);
            routes.append(a, .{ .endpoint_id = text(r.endpoint), .thread_id = if (thread.len == 0) null else thread, .connector_id = text(r.connector), .destination_ref = text(r.destination), .enabled = r.enabled.getActive() != 0 }) catch return;
        }
        // Preserve disabled IDs for sources not visible in this snapshot.
        for (self.settings().disabled_monitors) |id| {
            var visible = false;
            for (self.monitors.items) |m| {
                if (std.mem.eql(u8, id, m.id)) {
                    visible = true;
                    break;
                }
            }
            if (!visible) disabled.append(a, id) catch return;
        }
        for (self.monitors.items) |m| {
            if (m.enabled.getActive() == 0) disabled.append(a, m.id) catch return;
        }
        const cfg = Settings{ .revision = self.settings().revision, .connectors = connectors.items, .routes = routes.items, .disabled_monitors = disabled.items };
        self.request(.save, .{ .kind = "update_settings", .expected_revision = cfg.revision, .settings = cfg });
    }
};
fn text(e: *gtk.Entry) []const u8 {
    return std.mem.span(e.as(gtk.Editable).getText());
}
fn combo(c: *gtk.ComboBoxText) []const u8 {
    return if (c.as(gtk.ComboBox).getActiveId()) |id| std.mem.span(id) else "";
}
fn connect(b: *gtk.Button, cb: *const fn (*gtk.Button, *Panel) callconv(.c) void, w: *Panel) void {
    _ = gtk.Button.signals.clicked.connect(b, *Panel, cb, w, .{});
}
fn reloadClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    w.request(.settings, .{ .kind = "get_settings" });
}
fn saveClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    w.saveDraft();
}
fn addConnectorClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    w.addConnector(.{});
}
fn applyBatchClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    const connector = text(w.batch_connector.?);
    const destination = text(w.batch_destination.?);
    const enabled = w.batch_enabled.?.getActive() != 0;
    if (connector.len == 0 or destination.len == 0) return w.message("Choose a connector and destination first.");
    for (w.connectors.items) |c| {
        if (c.remove.getActive() == 0 and std.mem.eql(u8, text(c.id), connector)) break;
    } else return w.message("Choose an existing connector.");
    var applied = false;
    for (w.monitors.items) |monitor| {
        const selected = monitor.selected orelse continue;
        if (selected.getActive() == 0) continue;
        for (w.routes.items) |r| {
            if (text(r.thread).len != 0 or !std.mem.eql(u8, text(r.endpoint), monitor.id) or
                !std.mem.eql(u8, text(r.connector), connector) or !std.mem.eql(u8, text(r.destination), destination)) continue;
            r.enabled.setActive(@intFromBool(enabled));
            r.remove.setActive(0);
            break;
        } else w.addRoute(.{ .endpoint_id = monitor.id, .connector_id = connector, .destination_ref = destination, .enabled = enabled });
        selected.setActive(0);
        applied = true;
    }
    if (!applied) return w.message("Select at least one endpoint.");
    w.batch_enabled.?.setActive(0);
    w.message("Endpoint defaults updated in draft. Save to apply.");
}
fn addRouteClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    w.addRoute(.{});
}

fn streamsClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    w.request(.streams, .{ .kind = "get_streams", .connector_id = text(w.stream_connector orelse return) });
}
fn streamChanged(_: *gtk.ComboBox, w: *Panel) callconv(.c) void {
    const stream = w.selectedStream() orelse return;
    w.return_host.?.as(gtk.Editable).setText(w.z(stream.return_host_id));
    w.return_endpoint.?.as(gtk.Editable).setText(w.z(stream.return_endpoint_id));
    const status = std.fmt.allocPrint(w.strings.allocator(), "{s} · {s}\nID: {s}\n{s}", .{ stream.title, stream.status, stream.thread_id, stream.error_code orelse "" }) catch return;
    w.stream_status.?.setLabel(w.z(status));
}
fn returnClicked(_: *gtk.Button, w: *Panel) callconv(.c) void {
    const stream = w.selectedStream() orelse return;
    w.request(.return_route, .{ .kind = "set_return_route", .stream_id = stream.id, .expected_host_id = stream.return_host_id, .host_id = text(w.return_host.?), .endpoint_id = text(w.return_endpoint.?) });
}
