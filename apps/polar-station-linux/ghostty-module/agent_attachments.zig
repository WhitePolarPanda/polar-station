//! GTK adapter. Host owns source checks, snapshot review, publication and receipt.
const std = @import("std");
const gtk = @import("gtk");
const adw = @import("adw");
const gio = @import("gio");
const glib = @import("glib");
const gobject = @import("gobject");
const gdk = @import("gdk");
const main = @import("main.zig");
const browser = @import("file_browser_pane.zig");
const Bar = @import("input_bar.zig").InputBar;
const Value = std.json.Value;
const str = browser.str;
const field = browser.field;
const eq = struct {
    fn same(a: []const u8, b: []const u8) bool {
        return std.mem.eql(u8, a, b);
    }
}.same;

const File = struct {
    path: [:0]u8,
    capture: bool,
    fn free(self: File, a: std.mem.Allocator) void {
        if (self.capture) _ = glib.unlink(self.path);
        a.free(self.path);
    }
};
const Item = struct { id: []const u8, filename: []const u8 };
const Choice = struct { host: []const u8, key: []const u8, title: [:0]const u8 };
const Paste = struct { owner: ?*Draft };

pub const Draft = struct {
    bar: *Bar,
    key: []const u8,
    files: std.ArrayList(File) = .empty,
    folder: ?[:0]u8 = null,
    request: ?[]u8 = null,
    dialog: ?*adw.MessageDialog = null,
    chooser: ?*gtk.NativeDialog = null,
    paste: ?*Paste = null,
    arena: std.heap.ArenaAllocator,
    picker: ?*gtk.DropDown = null,
    entry: ?*gtk.Entry = null,
    remove: []*gtk.CheckButton = &.{},
    choices: []Choice = &.{},
    prompt: ?[:0]const u8 = null,
    labels: [][]const u8 = &.{},
    lease: Value = .null,
    quoting: bool = false,
    captures: std.ArrayList(File) = .empty,
    names: []*gtk.Entry = &.{},
    items: []Item = &.{},
    title: [:0]const u8 = "",
    fn allocator(self: *Draft) std.mem.Allocator {
        return self.bar.owner.allocator;
    }
    fn clearTarget(self: *Draft) void {
        const a = self.allocator();
        if (self.folder) |f| a.free(f);
        self.folder = null;
    }
    fn clear(self: *Draft) void {
        for (self.files.items) |file| file.free(self.allocator());
        self.files.clearRetainingCapacity();
        self.clearTarget();
    }
    pub fn destroy(self: *Draft) void {
        for (self.captures.items) |file| file.free(self.allocator());
        self.captures.deinit(self.allocator());
        const a = self.allocator();
        if (self.paste) |p| p.owner = null;
        if (self.chooser) |d| {
            self.chooser = null;
            d.destroy();
            d.unref();
        }
        if (self.dialog) |d| {
            self.dialog = null;
            d.as(gtk.Window).destroy();
        }
        if (self.request) |id| a.free(id);
        self.clear();
        self.files.deinit(a);
        self.arena.deinit();
        a.free(self.key);
        a.destroy(self);
    }
    pub fn get(bar: *Bar, key: []const u8) !*Draft {
        if (bar.attachmentDrafts.get(key)) |old| return old;
        const a = bar.owner.allocator;
        const draft = try a.create(Draft);
        errdefer a.destroy(draft);
        const copy = try a.dupe(u8, key);
        errdefer a.free(copy);
        draft.* = .{ .key = copy, .bar = bar, .arena = std.heap.ArenaAllocator.init(a) };
        try bar.attachmentDrafts.put(a, copy, draft);
        return draft;
    }
    fn count(self: *Draft) usize {
        return self.files.items.len;
    }
    fn message(self: *Draft, reason: []const u8) void {
        const text = self.allocator().dupeSentinel(u8, reason, 0) catch return;
        defer self.allocator().free(text);
        const d = adw.MessageDialog.new(self.bar.host.as(gtk.Window), "Attachments", text);
        d.addResponse("close", "Close");
        d.setCloseResponse("close");
        d.as(gtk.Window).present();
    }
    fn policy(self: *Draft) Value {
        if (self.bar.attachments != self) return .null;
        return field((self.bar.metadata orelse return .null).value, "bar");
    }
    fn can(self: *Draft, name: []const u8) bool {
        const value = field(self.policy(),name);
        return value == .bool and value.bool;
    }
    pub fn paint(self: *Draft) void {
        if (self.bar.attachments != self) return;
        const bar = self.bar;
        const n = self.count();
        var buf: [40]u8 = undefined;
        bar.attachmentButton.setLabel(std.fmt.bufPrintSentinel(&buf, "📎 {d}", .{n}, 0) catch return);
        const ready = self.request == null and self.dialog == null;
        const policyValue = self.policy();
        const bound = str(policyValue,"recipient").len != 0;
        bar.attachmentButton.as(gtk.Widget).setSensitive(@intFromBool(ready and (self.can("attach") or n>0)));
        bar.target.as(gtk.Widget).setSensitive(@intFromBool(ready and self.can("choose")));
        {
            const name = str(policyValue,"title");
            const title = self.allocator().dupeSentinel(u8, if (name.len==0) "Choose recipient…" else name,0) catch return;
            defer self.allocator().free(title);
            bar.target.setLabel(title);
            bar.target.as(gtk.Widget).setTooltipText(title);
        }
        const text = if (bar.metadata) |m| field(m.value, "can_send") else .null;
        bar.send_button.as(gtk.Widget).setSensitive(@intFromBool(ready and ((n > 0 and bound) or (n==0 and text == .bool and text.bool))));
    }
    fn add(self: *Draft, path: []const u8, capture: bool) !void {
        for (self.files.items) |f| if (eq(f.path, path)) return;
        const copy = try self.allocator().dupeSentinel(u8, path, 0);
        errdefer self.allocator().free(copy);
        try self.files.append(self.allocator(), .{ .path = copy, .capture = capture });
        self.paint();
    }
    fn addFile(self: *Draft, file: *gio.File) void {
        const path = file.getPath() orelse return;
        defer glib.free(path);
        self.add(std.mem.span(path), false) catch self.message("Could not add file.");
    }
    pub fn install(bar: *Bar) void {
        const drop = gtk.DropTarget.new(gdk.FileList.getGObjectType(), gdk.DragAction.flags_copy);
        _ = gtk.DropTarget.signals.drop.connect(drop, *Bar, dropped, bar, .{});
        bar.text.as(gtk.Widget).addController(drop.as(gtk.EventController));
        _ = gtk.TextView.signals.paste_clipboard.connect(bar.text, *Bar, pasted, bar, .{});
    }
    fn dropped(_: *gtk.DropTarget, value: *gobject.Value, _: f64, _: f64, bar: *Bar) callconv(.c) c_int {
        const self = bar.attachments orelse return 0;
        if (!self.can("attach") or self.dialog != null or self.request != null) return 0;
        const list: *gdk.FileList = @ptrCast(@alignCast(value.getBoxed() orelse return 0));
        var cursor: ?*glib.SList = list.getFiles();
        while (cursor) |node| : (cursor = node.f_next) {
            const file: *gio.File = @ptrCast(@alignCast(node.f_data orelse continue));
            self.addFile(file);
        }
        self.quoteAdded();
        return 1;
    }
    fn pasted(text: *gtk.TextView, bar: *Bar) callconv(.c) void {
        const self = bar.attachments orelse return;
        if (!self.can("attach") or self.paste != null or self.dialog != null or self.request != null) return;
        const clipboard = text.as(gtk.Widget).getClipboard();
        const types = clipboard.getFormats();
        if (types.containGtype(gdk.Texture.getGObjectType()) == 0 and types.containMimeType("image/png") == 0) return;
        const token = std.heap.page_allocator.create(Paste) catch return;
        token.* = .{ .owner = self };
        self.paste = token;
        gobject.signalStopEmissionByName(text.as(gobject.Object), "paste-clipboard");
        clipboard.readTextureAsync(null, received, token);
    }
    fn received(obj: ?*gobject.Object, result: *gio.AsyncResult, data: ?*anyopaque) callconv(.c) void {
        const token: *Paste = @ptrCast(@alignCast(data orelse return));
        defer std.heap.page_allocator.destroy(token);
        const self = token.owner orelse return;
        self.paste = null;
        const clipboard = gobject.ext.cast(gdk.Clipboard, obj orelse return) orelse return;
        const texture = clipboard.readTextureFinish(result, null) orelse return self.message("Could not paste this image.");
        defer texture.as(gobject.Object).unref();
        if (!self.can("attach") or self.dialog != null or self.request != null) return;
        var path: [*:0]u8 = undefined;
        const fd = glib.fileOpenTmp("Screenshot-XXXXXX.png", &path, null);
        if (fd < 0) return self.message("Cannot save a temporary screenshot.");
        _ = glib.close(fd, null);
        defer glib.free(path);
        if (texture.saveToPng(path) == 0) {
            _ = glib.unlink(path);
            return self.message("Could not save this image.");
        }
        self.add(std.mem.span(path), true) catch {
            _ = glib.unlink(path);
            self.message("Could not attach this image.");
        };
        self.quoteAdded();
    }
    pub fn edit(_: *gtk.Button, bar: *Bar) callconv(.c) void {
        const self = bar.attachments orelse return;
        if (!self.can("attach")) return;
        self.openEditor() catch self.message("Could not display files.");
    }
    fn openEditor(self: *Draft) !void {
        if (self.request != null or self.dialog != null or self.chooser != null) return;
        self.reset();
        const box = gtk.Box.new(.vertical, 6);
        const d = adw.MessageDialog.new(self.bar.host.as(gtk.Window), "Attachments", "Check files to remove. No upload until you confirm.");
        self.remove = try self.arena.allocator().alloc(*gtk.CheckButton, self.files.items.len);
        for (self.files.items, self.remove) |f, *button| {
            button.* = gtk.CheckButton.newWithLabel(f.path);
            box.append(button.*.as(gtk.Widget));
        }
        const entry = gtk.Entry.new();
        entry.setPlaceholderText("Upload folder on target · blank for default");
        entry.as(gtk.Editable).setText(self.folder orelse "");
        self.entry = entry;
        box.append(entry.as(gtk.Widget));
        d.setExtraChild(browser.Pane.scrollReview(box));
        d.addResponse("add", "Add files…");
        d.addResponse("done", "Done");
        d.addResponse("cancel", "Cancel");
        self.show(d);
    }
    fn chosen(d: *gtk.NativeDialog, response: c_int, self: *Draft) callconv(.c) void {
        if (self.chooser != d) return;
        self.chooser = null;
        defer {
            d.destroy();
            d.unref();
        }
        if (!self.can("attach") or response != @backingInt(gtk.ResponseType.accept)) return;
        const chooser = gobject.ext.cast(gtk.FileChooser, d) orelse return;
        const files = chooser.getFiles();
        defer files.as(gobject.Object).unref();
        for (0..files.getNItems()) |i| {
            const obj = files.getObject(@intCast(i)) orelse continue;
            defer obj.unref();
            self.addFile(gobject.ext.cast(gio.File, obj) orelse continue);
        }
        self.quoteAdded();
    }
    fn show(self: *Draft, d: *adw.MessageDialog) void {
        self.dialog = d;
        d.setCloseResponse("cancel");
        _ = adw.MessageDialog.signals.response.connect(d, *Draft, respond, self, .{});
        d.as(gtk.Window).present();
        self.paint();
    }
    fn respond(d: *adw.MessageDialog, id: [*:0]const u8, self: *Draft) callconv(.c) void {
        if (self.dialog != d) return;
        self.dialog = null;
        defer self.paint();
        const action = std.mem.span(id);
        if (eq(action, "cancel") or self.bar.attachments != self) return self.discard();
        if (eq(action, "review")) {
            for (self.items, self.names) |*item, name| item.filename = std.mem.span(name.as(gtk.Editable).getText());
            if (self.quoting) return self.emit(.{ .kind = "confirm_file_quote", .items = self.items });
            self.emit(.{ .kind = "confirm_history_send", .items = self.items, .prompt = self.prompt orelse "" });
            return;
        }
        if (eq(action, "choose")) {
            const index = self.picker.?.getSelected();
            if (index >= self.choices.len) return;
            const selected = self.choices[index];
            if (!self.can("choose")) return;
            self.pick(selected.key, selected.title, selected.host);
            return;
        }
        const dir = std.mem.span(self.entry.?.as(gtk.Editable).getText());
        if (self.folder) |old| self.allocator().free(old);
        self.folder = if (dir.len == 0) null else self.allocator().dupeSentinel(u8, dir, 0) catch null;
        var i = self.remove.len;
        while (i > 0) {
            i -= 1;
            if (self.remove[i].getActive() != 0) self.files.orderedRemove(i).free(self.allocator());
        }
        if (eq(action, "add")) {
            const chooser = gtk.FileChooserNative.new("Add files", self.bar.host.as(gtk.Window), .open, "Add", "Cancel");
            chooser.as(gtk.FileChooser).setSelectMultiple(1);
            self.chooser = chooser.as(gtk.NativeDialog);
            _ = gtk.NativeDialog.signals.response.connect(self.chooser.?, *Draft, chosen, self, .{});
            self.chooser.?.show();
        }
    }
    fn reset(self: *Draft) void {
        _ = self.arena.reset(.free_all);
        self.prompt = null;
        self.labels = &.{};
        self.lease = .null;
        self.quoting = false;
        self.items = &.{};
        self.title = "";
    }
    fn requestID(self: *Draft, command: anytype) ?[]u8 {
        const bytes = std.json.Stringify.valueAlloc(self.allocator(), command, .{}) catch return null;
        defer self.allocator().free(bytes);
        return main.sendAttachmentRequest(bytes);
    }
    fn emit(self: *Draft, command: anytype) void {
        self.request = self.requestID(command);
        if (self.request == null) self.message("Station Host is unavailable.");
        self.paint();
    }
    pub fn choose(self: *Draft, prompt: ?[]const u8) void {
        if (!self.can(if (prompt==null) "choose" else "attach") or self.request != null or self.dialog != null or self.chooser != null) return;
        self.reset();
        if (prompt) |p| self.prompt = self.arena.allocator().dupeSentinel(u8, p, 0) catch return;
        self.emit(.{ .kind = "agent_recipients" });
    }
    pub fn submit(self: *Draft, text: []const u8) ?bool {
        if (self.request != null or self.dialog != null) return false;
        if (self.can("choose")) {
            if (!self.can("attach") or text.len == 0) return false;
            self.bar.commitDraft();
            self.reset();
            const a = self.arena.allocator();
            const lease = field((self.bar.metadata orelse return false).value, "generic_lease");
            const bytes = std.json.Stringify.valueAlloc(a, lease, .{}) catch return false;
            self.lease = std.json.parseFromSliceLeaky(Value, a, bytes, .{}) catch return false;
            self.emit(.{ .kind = "file_target", .target_id = str(self.policy(), "host"), .recipient = str(self.policy(), "recipient") });
            return true;
        }
        if (self.count() == 0) return null;
        if (str(self.policy(),"recipient").len==0) return false;
        self.choose(text);
        return true;
    }
    fn prepare(self: *Draft, selected: Choice) !void {
        const paths = try self.arena.allocator().alloc([]const u8, self.files.items.len);
        for (paths, self.files.items) |*p, f| p.* = f.path;
        self.title = selected.title;
        self.emit(.{ .kind = "prepare_agent_send", .target_id = str(self.policy(), "host"), .recipient = selected.key, .paths = paths, .download_ids = @as([]const []const u8, &.{}), .directory = self.folder });
    }
    fn catalog(self: *Draft, rows: Value) !void {
        if (rows != .array) return error.MissingCatalog;
        const a = self.arena.allocator();
        var options: std.ArrayList(Choice) = .empty;
        var default: ?Choice = null;
        var matches_count: usize = 0;
        const policyValue=self.policy();
        for (rows.array.items) |row| {
            const available = field(row, "available");
            if (available != .bool or !available.bool or (self.prompt != null and !eq(str(row, "target_id"), str(policyValue, "host")))) continue;
            const key = str(row, "key");
            const choice = Choice{ .host = try a.dupe(u8, str(row,"target_id")), .key = try a.dupe(u8, key), .title = try std.fmt.allocPrintSentinel(a, "{s} · {s}", .{ str(row, "host_name"), str(row, "session_name") }, 0) };
            if (eq(key,str(policyValue,"recipient"))) {
                default = choice;
                matches_count += 1;
            }
            try options.append(a, choice);
        }
        if (self.prompt != null and matches_count == 1) return self.prepare(default.?);
        if (self.prompt != null or !self.can("choose")) return self.message("The bound session is unavailable or ambiguous. Attachments retained.");
        if (options.items.len == 0) return self.message("No available sessions. Attachments have been kept.");
        self.choices = options.items;
        const names = gtk.StringList.new(null);
        for (self.choices) |r| names.append(try std.fmt.allocPrintSentinel(a, "{s}   {s}", .{ r.title, r.key[0..@min(8, r.key.len)] }, 0));
        const picker = gtk.DropDown.new(names.as(gio.ListModel), null);
        picker.setEnableSearch(1);
        self.picker = picker;
        const d = adw.MessageDialog.new(self.bar.host.as(gtk.Window), "Attachment recipient", "Search by Host or session. Other sessions receive a copy in their attachment folder.");
        d.setExtraChild(picker.as(gtk.Widget));
        d.addResponse("cancel", "Cancel");
        d.addResponse("choose", "Choose");
        self.show(d);
    }
    fn discard(self: *Draft) void {
        for (self.items) |item| if (self.requestID(.{ .kind = "cancel_upload", .id = item.id })) |id| self.allocator().free(id);
        self.reset();
    }
    fn stillSelected(self: *Draft) bool {
        return self.bar.attachments == self;
    }
    pub fn pick(self: *Draft, key: []const u8, title: []const u8, target: []const u8) void {
        if (!self.can("choose")) return;
        const pane = self.bar.pane_id orelse return;
        const file = main.filePane(self.bar.host, pane) orelse return;
        self.bar.commitDraft();
        self.bar.owner.input(.{ .type = "select_file", .mode = file.barMode(), .window_id = self.bar.id, .pane_id = pane, .host = file.hostID(), .origin = file.origin(), .target = target, .recipient = key, .title = title });
    }
    fn quoteAdded(self: *Draft) void {
        if (!self.can("choose") or self.count() == 0) return;
        const a = self.allocator();
        const paths = a.alloc([]const u8, self.count()) catch return;
        defer a.free(paths);
        for (paths, self.files.items) |*path, file| path.* = file.path;
        self.captures.ensureUnusedCapacity(a, self.count()) catch return;
        self.fileAction(paths, &.{}, "local", !eq(str(self.policy(), "host"), "local"));
        for (self.files.items) |file| {
            if (file.capture) self.captures.appendAssumeCapacity(file) else file.free(a);
        }
        self.files.clearRetainingCapacity();
        self.paint();
    }
    pub fn fileAction(self: *Draft, paths: []const []const u8, ids: []const []const u8, source: []const u8, upload: bool) void {
        if (!self.can("choose") or !self.can("attach") or self.request != null or self.dialog != null or paths.len == 0) return;
        self.bar.commitDraft();
        self.reset();
        self.quoting = true;
        const a = self.arena.allocator();
        self.labels = a.alloc([]const u8, paths.len) catch return;
        for (paths, self.labels) |p, *label| label.* = a.dupe(u8, p) catch return;
        self.title = a.dupeSentinel(u8, str(self.policy(), "title"), 0) catch return;
        const target = str(self.policy(), "host");
        const key = str(self.policy(), "recipient");
        const raw = if (ids.len == 0) paths else paths[0..0];
        if (upload) {
            self.emit(.{ .kind = "prepare_agent_send", .target_id = target, .recipient = key, .paths = raw, .download_ids = ids, .directory = self.folder });
        } else self.emit(.{ .kind = "quote_files", .target_id = target, .recipient = key, .paths = raw, .download_ids = ids, .host = source });
    }
    pub fn accept(self: *Draft, id: []const u8, response: Value) bool {
        const pending = self.request orelse return false;
        if (!eq(id, pending)) return false;
        self.allocator().free(pending);
        self.request = null;
        defer self.paint();
        self.handle(field(response, "result")) catch self.message("Invalid Host reply. Check History before retrying.");
        return true;
    }
    fn handle(self: *Draft, result: Value) !void {
        if (eq(str(result, "type"), "error")) {
            self.message(str(field(result, "error"), "message"));
            return self.discard();
        }
        const payload = field(result, "result");
        const kind = str(payload, "kind");
        if (eq(kind, "file_target")) {
            if (self.stillSelected()) self.bar.owner.input(.{ .type = "submit_file", .lease = self.lease, .route = field(payload, "route") });
            self.reset();
            return;
        }
        if (eq(kind, "file_paths")) {
            if (self.stillSelected()) self.bar.commitDraft();
            self.bar.owner.input(.{ .type = "file_paths", .draft_key = self.key, .paths = field(payload, "paths") });
            self.reset();
            return;
        }
        if (eq(kind, "agent_recipients")) {
            if (self.stillSelected()) try self.catalog(field(payload, "recipients"));
            return;
        }
        if (eq(kind, "upload_status")) {
            const upload = field(payload, "upload");
            if (!eq(str(upload, "phase"), "published")) return error.Unconfirmed;
            if (self.stillSelected()) {
                self.bar.clearHistoryPrompt(self.prompt orelse "");
            }
            self.clear();
            self.reset();
            self.message(browser.Pane.uploadDetail(upload));
            return;
        }
        const reviews = field(payload, "reviews");
        const a = self.arena.allocator();
        if (reviews != .array or reviews.array.items.len != (if (self.quoting) self.labels.len else self.files.items.len)) return error.Incomplete;
        self.items = try a.alloc(Item, reviews.array.items.len);
        for (self.items, reviews.array.items) |*item, r| item.* = .{ .id = try a.dupe(u8, str(r, "id")), .filename = "" };
        if (!self.stillSelected()) return self.discard();
        self.names = try a.alloc(*gtk.Entry, self.items.len);
        const box = gtk.Box.new(.vertical, 6);
        for (reviews.array.items, self.names, 0..) |r, *name, i| {
            const path = if (self.quoting) self.labels[i] else self.files.items[i].path;
            const label = gtk.Label.new(try std.fmt.allocPrintSentinel(a, "{s}\n→ {s}", .{ path, str(field(r, "directory"), "path") }, 0));
            label.setWrap(1);
            label.setSelectable(1);
            box.append(label.as(gtk.Widget));
            name.* = gtk.Entry.new();
            if (self.quoting) name.*.as(gtk.Editable).setEditable(0);
            name.*.as(gtk.Editable).setText(try a.dupeSentinel(u8, str(r, "filename"), 0));
            box.append(name.*.as(gtk.Widget));
        }
        const prompt = gtk.Label.new(self.prompt orelse "");
        prompt.setWrap(1);
        prompt.setSelectable(1);
        box.append(prompt.as(gtk.Widget));
        const d = adw.MessageDialog.new(self.bar.host.as(gtk.Window), if (self.quoting) "Upload & Quote" else "Upload and send", self.title);
        d.setExtraChild(browser.Pane.scrollReview(box));
        d.addResponse("cancel", "Cancel");
        d.addResponse("review", if (self.quoting) "Upload & Quote" else "Upload and Send");
        self.show(d);
    }
};
