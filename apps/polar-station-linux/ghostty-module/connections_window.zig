//! Native form for the Host-owned target registry. Never reads or writes configuration files.
const std = @import("std");
const gtk = @import("gtk");
const gdk = @import("gdk");
const glib = @import("glib");
const c = @import("polar_station_c");
const adw = @import("adw");
const auxiliary = @import("auxiliary_window.zig");
const Application = @import("../class/application.zig").Application;
const model = @import("control_center/model.zig");
const intent = @import("control_center/intent.zig");
const codex_wire = @import("codex.zig");
const codex_page_module = @import("codex_connections_page.zig");
const host_transfer_module = @import("host_transfer_window.zig");
const LeaveResponse = enum { save, discard, keep_editing };
const Changed = *const fn (?*anyopaque, intent.ConnectionUpdate) void;
const AddressFields = struct { id:u64=0, host:[]const u8, port:[]const u8, lan_only:bool, jump_host_id: ?[]const u8 = null };
const JumpHostChoice = struct { id: []const u8, label: []const u8 };
const AddressRow = struct { id:u64, box:*gtk.Box, host:*gtk.Entry, port:*gtk.Entry, lan:*gtk.CheckButton,
    up:*gtk.Button, down:*gtk.Button, remove:*gtk.Button, jump:*gtk.ComboBoxText, jump_choices_hash:?u64=null };
const dns_choices = [_][2][]const u8{ .{"google","cloudflare"}, .{"cloudflare","google"}, .{"google",""}, .{"cloudflare",""} };
const Row = struct { owner: *Panel, polar: bool, index: usize };
const HardwareKeyFormView = struct {
    source: []const u8,
    sources: []const [2][]const u8,
    checking: bool,
    authorization: ?[]const u8 = null,
    options: []const struct { kind: []const u8, label: []const u8 },
    message: ?[]const u8 = null,
    submitting: bool,
    submit_action: enum { create, show_pane, recheck, wait },
    submit_label: []const u8,
};
const KeyPage = enum { host, choose, create };
const HardwareKeyControls = struct {
    page: *gtk.ScrolledWindow,
    footer: *gtk.Box,
    name: *gtk.Entry,
    source: *gtk.ComboBoxText,
    source_choices: @import("application_refresh.zig").RenderedInputs = .{},
    updating_source: bool = false,
    can_create: bool = false,
    recheck: *gtk.Button,
    kind: *gtk.ComboBoxText,
    authorization: *gtk.Label,
    submit: *gtk.Button,
    message: *gtk.Label,
    choices: @import("application_refresh.zig").RenderedInputs = .{},
};
const KeySourceOption = struct { source: ?[]const u8 = null, label: []const u8 };
const KeyChoice = struct {
    identity: model.DeviceKey,
    name: []const u8,
    algorithm: []const u8,
    public_key: []const u8,
};
const SshPublicKey = struct { name: []const u8, algorithm: []const u8, fingerprint: []const u8 };
const KeyPicker = struct {
    page: *gtk.ScrolledWindow,
    footer: *gtk.Box,
    current: *gtk.Label,
    automatic_hint: *gtk.Label,
    restore_handle: *gtk.Button,
    save_handle: *gtk.Button,
    recheck: *gtk.Button,
    open: *gtk.Button,
    confirm: *gtk.Button,
    status: *gtk.Label,
};
const hardware_types_reply = @as(u64, 1) << 61;
const ssh_authorization_reply = @as(u64, 1) << 60;
const ssh_configuration_reply = @as(u64, 1) << 59;
const SshAuthorizationControls = struct {
    install: *gtk.Button,
    open_remove: *gtk.Button,
    confirm: *gtk.Label,
    keep: *gtk.Button,
    remove: *gtk.Button,
    status: *gtk.Label,
    test_status: *gtk.Label,
    tested_public_key: *gtk.Label,
    key_fingerprint: *gtk.Label,
    copy_fingerprint: *gtk.Button,
    copy_public_key: *gtk.Button,
};

pub const Panel = struct {
    controller_id: u64 = 0,
    open_saved_host: ?*const fn (?*anyopaque, []const u8) void = null,
    ssh_read: ?*const fn (?*anyopaque, u64, intent.EditorRequest) void = null,
    ssh_verified: bool = false,
    ssh_login: ?*gtk.Button = null,
    ssh_authorization: ?SshAuthorizationControls = null,
    key_picker: ?KeyPicker = null,
    key_page: KeyPage = .host,
    key_root: ?*gtk.Box = null,
    key_back: ?*gtk.Button = null,
    key_title: ?*gtk.Label = null,
    create_from_picker: ?*gtk.Button = null,
    host_key_focus: KeyPage = .choose,
    save_name_only: ?*gtk.Button = null,
    auth: ?*gtk.Box = null,
    unlock_hosts: ?*gtk.Button = null,
    lock_card: ?*gtk.Button = null,
    unlock_policy: ?*gtk.CheckButton = null,
    updating_key: bool = false,
    identity_label: ?*gtk.Label = null,
    identity_rows: ?*gtk.Box = null,
    create_key: ?*gtk.Button = null,
    hardware_form: ?HardwareKeyControls = null,
    identity_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    login_address: ?*gtk.ComboBoxText = null,
    existing_host: ?*gtk.Button = null,
    alias_list: ?*gtk.Box = null,
    aliases: ?std.json.Parsed([][]const u8) = null,

    sidebar_leaf: bool = false,
    settings_ssh_editor: bool = false,
    host_page: bool = false,
    edit_ssh: bool = false,
    awaiting_saved_host: bool = false,
    edit_dirty: bool = false,
    reload_saved: bool = false,
    add_endpoint_on_load: bool = false,
    transfer_controls: ?*gtk.Box = null,
    host_transfer: ?*host_transfer_module.Review = null,
    list_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    engine: ?*c.ConnectionsHandle = null,
    operation_token: ?u64 = null,
    leave_dialog: ?*adw.MessageDialog = null,
    ssh_confirmation: ?struct {
        root: *gtk.Box,
        title: *gtk.Label,
        save: *gtk.Button,
        discard: *gtk.Button,
        keep: *gtk.Button,
    } = null,
    leave_response: LeaveResponse = .keep_editing,
    leave_response_source: c_uint = 0,
    allocator: std.mem.Allocator,
    app: *Application,
    changed: Changed,
    check: ?*const fn (?*anyopaque, []const u8, bool) void = null,
    checking: bool = false,
    check_button: ?*gtk.Button = null,
    codex_send: ?*const fn (?*anyopaque, []const u8) anyerror!void = null,
    codex_context: ?*anyopaque = null,
    codex_owner: ?[]u8 = null,
    codex_request: ?[]u8 = null,
    codex_token: ?u64 = null,
    codex_page: bool = false,
    codex_view: ?*codex_page_module.Page = null,
    normal_content: ?*gtk.Box = null,
    normal_buttons: ?*gtk.Box = null,
    ssh_test_row: ?*gtk.Box = null,
    footer_test_row: ?*gtk.Box = null,
    context: ?*anyopaque,
    content: ?*gtk.Box = null,
    list: ?*gtk.Box = null,
    navigation: ?*gtk.Box = null,
    tabs: ?*gtk.Box = null,
    content_scroll: ?*gtk.ScrolledWindow = null,
    search: ?*gtk.Entry = null,
    instances: ?*gtk.Box = null,
    heading: ?*gtk.Label = null,
    navigation_scroll: ?*gtk.ScrolledWindow = null,
    connection_tab: ?*gtk.Button = null,
    polar_tab: ?*gtk.Button = null,
    codex_tab: ?*gtk.Button = null,
    more: ?*gtk.MenuButton = null,
    form: ?*gtk.Box = null,
    detail: ?*gtk.Label = null,
    live_status: ?*gtk.Label = null,
    connect_host: ?*gtk.Button = null,
    auto_connect: ?*gtk.CheckButton = null,
    edit_button: ?*gtk.Button = null,
    cancel_button: ?*gtk.Button = null,
    add_polar_button: ?*gtk.Button = null,
    machine_fields: ?*gtk.Box = null,
    polar_fields: ?*gtk.Box = null,
    selected_machine: ?usize = null,
    editing: bool = false,
    polar_page: bool = false,
    body: ?*gtk.Box = null,
    status: ?*gtk.Label = null,
    id: ?*gtk.Entry = null,
    name: ?*gtk.Entry = null,
    destination: ?*gtk.Entry = null,
    route_enabled: ?*gtk.CheckButton = null,
    ssh_config: ?*gtk.CheckButton = null,
    alias_fields: ?*gtk.Box = null,
    alias_port: ?*gtk.Entry = null,
    open_ssh_backend: ?*gtk.CheckButton = null,
    station_ssh_backend: ?*gtk.CheckButton = null,
    ssh_method: ?*gtk.Box = null,
    managed_key_group: ?*gtk.Box = null,
    managed_host_key: ?*gtk.Entry = null,
    advanced_key: ?*gtk.Expander = null,
    saved_server_key: ?*gtk.Label = null,
    replace_server_key: ?*gtk.Button = null,
    trust_dialog: ?*adw.MessageDialog = null,
    trust_token: u64 = 0,
    username: ?*gtk.Entry = null,
    ssh_name: ?*gtk.Entry = null,
    name_group: ?*gtk.Box = null,
    source_menu: ?*gtk.MenuButton = null,
    source_rows: ?*gtk.Box = null,
    updating_source: bool = false,
    recover_with_key: bool = false,
    explicit_fields: ?*gtk.Box = null,
    dns: ?*gtk.ComboBoxText = null,
    address_list: ?*gtk.Box = null,
    address_rows: std.ArrayList(AddressRow) = .empty,
    strategy: ?*gtk.ComboBoxText = null,
    filling_fields: bool = false,
    route_errors: [4]?*gtk.Label = @splat(null),
    machine: ?*gtk.DropDown = null,
    socket: ?*gtk.Entry = null,
    node: ?*gtk.Entry = null,
    save: ?*gtk.Button = null,
    remove: ?*gtk.Button = null,
    latest: ?std.json.Parsed(model.Connections) = null,
    draft: ?std.json.Parsed(model.Connections) = null,
    rows: std.ArrayList(*Row) = .empty,
    polar: bool = false,
    index: ?usize = null,
    pending: bool = false,
    confirming_remove: bool = false,

    pub fn init(allocator: std.mem.Allocator, app: *Application, changed: Changed, context: ?*anyopaque) Panel {
        return .{ .engine = c.polar_station_connections_new(), .allocator = allocator, .app = app, .changed = changed, .context = context };
    }
    pub fn deinit(self: *Panel) void {
        if (self.hardware_form) |*form| {
            form.choices.deinit(self.allocator);
            form.source_choices.deinit(self.allocator);
        }
        if (self.aliases) |list| list.deinit();
        if(self.host_transfer)|review|review.deinit();
        self.list_inputs.deinit(self.allocator);

        if(self.codex_owner)|v|self.allocator.free(v);
        if(self.codex_request)|v|self.allocator.free(v);
        if (self.leave_response_source != 0) _ = glib.Source.remove(self.leave_response_source);
        if (self.leave_dialog) |dialog| dialog.as(gtk.Window).destroy();
        if (self.trust_dialog) |dialog| dialog.as(gtk.Window).destroy();
        self.address_rows.deinit(self.allocator);
        if(self.codex_view)|page|page.deinit();
        if(self.content)|root|root.as(@import("gobject").Object).unref();
        c.polar_station_connections_free(self.engine);
        for (self.rows.items) |row| self.allocator.destroy(row);
        self.identity_inputs.deinit(self.allocator);
        self.rows.deinit(self.allocator);
        if (self.latest) |v| v.deinit();
        if (self.draft) |v| v.deinit();
    }
    pub fn update(self: *Panel, value: model.Connections) void {
        const next = self.copy(value) catch return;
        if (self.latest) |previous| {
            if (self.selected_machine) |old| {
                self.selected_machine = null;
                if (old < previous.value.machines.len) for (value.machines,0..) |machine,i| {
                    if (std.mem.eql(u8,machine.id,previous.value.machines[old].id)) {
                        self.selected_machine=i;break;
                    }
                };
            }
            previous.deinit();
        }
        self.latest = next;
        self.interact(.{ .type = "snapshot", .facts = value });
        if (self.content != null) self.renderLiveStatus();
        if (self.content != null and self.list_inputs.changed(self.allocator, .{ .machines = value.machines, .statuses = value.machine_statuses, .instances = value.polar_instances })) self.renderList();
    }
    fn copy(self: *Panel, value: model.Connections) !std.json.Parsed(model.Connections) {
        const bytes = try std.json.Stringify.valueAlloc(self.allocator, value, .{});
        defer self.allocator.free(bytes);
        return std.json.parseFromSlice(model.Connections, self.allocator, bytes, .{ .allocate = .alloc_always });
    }
    pub fn embed(self: *Panel, _: *gtk.Window, value: model.Connections, target: []const u8, page: []const u8, object_id: []const u8) ?auxiliary.ContentLease {
        self.update(value); self.ensureContent();
        self.sidebar_leaf = page.len > 0;
        self.host_page = std.mem.eql(u8, page, "remote_host");
        self.edit_ssh = std.mem.eql(u8, page, "edit_ssh");
        const outer_scroll = self.host_page or self.edit_ssh;
        self.content.?.as(gtk.Widget).setMarginTop(if (self.host_page) 0 else 18);
        self.content.?.as(gtk.Widget).setMarginBottom(if (self.host_page) 0 else 18);
        // Remote hosts supplies the outer scroller for all three editor pages.
        for ([_]*gtk.ScrolledWindow{ self.content_scroll.?, self.key_picker.?.page, self.hardware_form.?.page }) |page_scroll| {
            page_scroll.setPolicy(.never, if (outer_scroll) .never else .automatic);
            page_scroll.setPropagateNaturalHeight(@intFromBool(outer_scroll));
        }
        self.settings_ssh_editor = self.edit_ssh or std.mem.eql(u8, page, "add_host") or
            (std.mem.eql(u8, page, "connection") and target.len != 0 and !std.mem.eql(u8, target, "local"));
        const transfer_page = std.mem.eql(u8, page,"host_transfer");
        self.navigation.?.as(gtk.Widget).setVisible(@intFromBool(!self.sidebar_leaf));
        self.tabs.?.as(gtk.Widget).setVisible(@intFromBool(!self.sidebar_leaf));
        self.transfer_controls.?.as(gtk.Widget).setVisible(@intFromBool(transfer_page or !self.sidebar_leaf));
        self.body.?.as(gtk.Widget).setVisible(@intFromBool(!transfer_page));
        self.add_endpoint_on_load = std.mem.eql(u8,page,"add_endpoint");
        if (!self.pending and !self.editing) {
            self.codex_page = false; self.polar_page = false;
            self.selected_machine = null;
            for (value.machines, 0..) |machine, index| if (std.mem.eql(u8, machine.id, target)) { self.selected_machine = index; break; };
            self.renderList(); self.select(false, self.selected_machine);
            if (std.mem.eql(u8, page, "codex") or self.add_endpoint_on_load) {
                self.openCodexFor(target);
                if (self.codex_view) |view| { view.single_endpoint = object_id.len > 0 or self.add_endpoint_on_load; view.selectEndpoint(object_id); }
            } else if (std.mem.eql(u8, page, "polar")) {
                self.polar_page = true;
                for (value.polar_instances, 0..) |item, index| if (std.mem.eql(u8, item.id, object_id)) { self.select(true, index); break; };
            } else if (std.mem.eql(u8,page,"add_polar")) {
                addPolar(self.polar_tab.?,self);
            } else if (outer_scroll or std.mem.eql(u8,page,"connection")) {
                if (self.index != null) {
                    if (!self.host_page) editClicked(self.edit_button.?, self);
                } else if (value.named_hosts) |hosts| {
                    for (hosts) |host| {
                        if (!std.mem.eql(u8,host.id,target)) continue;
                        self.entry(self.id.?,host.id);
                        self.entry(self.name.?,host.display_name);
                        if (!self.host_page) editClicked(self.edit_button.?, self);
                        break;
                    }
                }
            } else if (std.mem.eql(u8, page, "add_machine") or std.mem.eql(u8,page,"add_host")) addMachine(self.connection_tab.?, self);
        }
        var lease=auxiliary.ContentLease.borrow(self.content.?.as(gtk.Widget));
        if (!self.host_page) self.content.?.as(gtk.Widget).setVisible(1);
        if (!self.host_page) lease.close_policy=.{.context=self,.close=requestClose};
        return lease;
    }
    pub fn result(self: *Panel, error_message: ?[]const u8) void {
        self.pending = false;
        if (self.operation_token) |token| {
            self.operation_token = null;
            self.interact(.{ .type = "complete", .token = token, .@"error" = error_message });
        }
        self.body.?.as(gtk.Widget).setSensitive(1);
        self.save.?.as(gtk.Widget).setSensitive(1);
        self.remove.?.as(gtk.Widget).setSensitive(@intFromBool(self.index != null));
        self.check_button.?.as(gtk.Widget).setSensitive(@intFromBool(self.index != null));
        if (self.host_page and self.confirming_remove) {
            self.confirming_remove = false;
            if (error_message) |message| { self.text(self.status.?, message); return; }
            self.interact(.{ .type = "cancel" });
            if (self.content) |content| auxiliary.closeContent(content.as(gtk.Widget));
            return;
        }
        const checking = self.checking; self.checking = false;
        if (checking) {
            if (error_message) |message| { self.text(self.status.?, message); return; }
            if (self.latest) |latest| {
                if (latest.value.last_check) |report| {
                    if (report.polar == self.polar and std.mem.eql(u8, report.target_id, get(self.id.?))) {
                        self.text(self.status.?, if (self.host_page and report.ready) "" else report.summary);
                        return;
                    }
                }
            }
            self.text(self.status.?, "Connection check did not return a result. Retry the check."); return;
        }
        if (error_message) |message| { self.text(self.status.?, message); return; }
        self.editing = false;
        if (self.latest) |latest| {
            if (!self.polar) {
                const saved_id = get(self.id.?);
                for (latest.value.machines, 0..) |machine, i| if (std.mem.eql(u8, machine.id, saved_id)) {
                    self.selected_machine = i;
                    break;
                };
            }
            if (self.selected_machine) |i| { if (i >= latest.value.machines.len) self.selected_machine = null; }
        }
        if (self.sidebar_leaf and !self.polar and !self.confirming_remove and get(self.id.?).len != 0) {
            if (self.open_saved_host) |open| {
                const id = self.allocator.dupe(u8, get(self.id.?)) catch return;
                defer self.allocator.free(id);
                open(self.context, id);
                return;
            }
        }
        self.renderList(); self.select(false, self.selected_machine);
        self.text(self.status.?, "Saved.");
    }
    fn ensureContent(self: *Panel) void {
        if (self.content != null) return;
        const root = gtk.Box.new(.vertical, 12);
        _=root.as(@import("gobject").Object).refSink();self.content=root;
        root.as(gtk.Widget).setMarginTop(18); root.as(gtk.Widget).setMarginBottom(18);
        root.as(gtk.Widget).setMarginStart(18); root.as(gtk.Widget).setMarginEnd(18);
        const transfer_buttons=gtk.Box.new(.vertical,8);self.transfer_controls=transfer_buttons;root.append(transfer_buttons.as(gtk.Widget));
        const import_hosts=gtk.Button.newWithLabel("Import Hosts…");transfer_buttons.append(import_hosts.as(gtk.Widget));
        const export_hosts=gtk.Button.newWithLabel("Export Hosts…");transfer_buttons.append(export_hosts.as(gtk.Widget));
        _=gtk.Button.signals.clicked.connect(import_hosts,*Panel,importHostsClicked,self,.{});
        _=gtk.Button.signals.clicked.connect(export_hosts,*Panel,exportHostsClicked,self,.{});
        const body = gtk.Box.new(.vertical, 18); self.body = body; body.as(gtk.Widget).setVexpand(1); root.append(body.as(gtk.Widget));
        const left = gtk.Box.new(.vertical, 8); self.navigation = left; body.append(left.as(gtk.Widget));
        self.search = gtk.Entry.new(); self.search.?.setPlaceholderText("Search machines"); left.append(self.search.?.as(gtk.Widget));
        _ = gtk.Editable.signals.changed.connect(self.search.?.as(gtk.Editable), *Panel, searchChanged, self, .{});
        const scroll = gtk.ScrolledWindow.new(); self.navigation_scroll=scroll; scroll.setPolicy(.never,.never);scroll.setPropagateNaturalHeight(1);
        scroll.as(gtk.Widget).setVexpand(1); self.list = gtk.Box.new(.vertical, 5);
        scroll.setChild(self.list.?.as(gtk.Widget)); left.append(scroll.as(gtk.Widget));
        const add_machine = gtk.Button.newWithLabel("+ Add machine"); left.append(add_machine.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(add_machine, *Panel, addMachine, self, .{});
        const right = gtk.Box.new(.vertical, 12); right.as(gtk.Widget).setHexpand(1); body.append(right.as(gtk.Widget));
        self.heading = gtk.Label.new("Local"); self.heading.?.setXalign(0);self.heading.?.setWrap(1);self.heading.?.setWrapMode(.word_char); self.heading.?.as(gtk.Widget).addCssClass("title-2"); right.append(self.heading.?.as(gtk.Widget));
        const tabs = gtk.Box.new(.horizontal, 0); self.tabs = tabs; tabs.as(gtk.Widget).addCssClass("linked"); right.append(tabs.as(gtk.Widget));
        const connection_tab = gtk.Button.newWithLabel("Connection"); self.connection_tab = connection_tab; tabs.append(connection_tab.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(connection_tab, *Panel, connectionTab, self, .{});
        const polar_tab = gtk.Button.newWithLabel("Polar"); self.polar_tab = polar_tab; tabs.append(polar_tab.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(polar_tab, *Panel, polarTab, self, .{});
        const codex = gtk.Button.newWithLabel("Codex"); self.codex_tab=codex; tabs.append(codex.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(codex, *Panel, codexClicked, self, .{});
        const content_scroll = gtk.ScrolledWindow.new(); self.content_scroll = content_scroll;
        content_scroll.setPolicy(.never, .automatic);content_scroll.setPropagateNaturalHeight(0);
        content_scroll.as(gtk.Widget).setVexpand(1);
        content_scroll.as(gtk.Widget).setHexpand(1);
        const content = gtk.Box.new(.vertical, 12); self.normal_content = content;
        const pages = gtk.Box.new(.vertical, 0); pages.append(content.as(gtk.Widget));
        self.codex_view = codex_page_module.Page.create(self.allocator,self,codexInput) catch null;
        if(self.codex_view)|page|{ pages.append(page.root.as(gtk.Widget)); page.root.as(gtk.Widget).setVisible(0); }
        content_scroll.setChild(pages.as(gtk.Widget));
        right.append(content_scroll.as(gtk.Widget));
        self.instances = gtk.Box.new(.vertical, 6); content.append(self.instances.?.as(gtk.Widget));
        const add_polar = gtk.Button.newWithLabel("+ Add Polar"); self.add_polar_button = add_polar; content.append(add_polar.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(add_polar, *Panel, addPolar, self, .{});
        self.live_status = gtk.Label.new(null);
        self.live_status.?.setXalign(0);
        self.live_status.?.setWrap(1);
        self.live_status.?.setWrapMode(.word_char);
        self.live_status.?.setSelectable(1);
        content.append(self.live_status.?.as(gtk.Widget));
        const connect_host = gtk.Button.newWithLabel("Connect");
        self.connect_host = connect_host;
        connect_host.as(gtk.Widget).setHalign(.start);
        content.append(connect_host.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(connect_host, *Panel, connectHost, self, .{});
        self.detail = gtk.Label.new("This computer · Local connections do not use SSH.");
        self.detail.?.setXalign(0); self.detail.?.setWrap(1);self.detail.?.setWrapMode(.word_char); self.detail.?.setSelectable(1); content.append(self.detail.?.as(gtk.Widget));
        const form = gtk.Box.new(.vertical, 8); self.form = form; content.append(form.as(gtk.Widget));
        self.id = gtk.Entry.new(); self.id.?.as(gtk.Widget).setVisible(0); form.append(self.id.?.as(gtk.Widget));
        self.name_group=gtk.Box.new(.vertical,4);form.append(self.name_group.?.as(gtk.Widget));
        self.name = field(self.name_group.?, "Name");
        self.machine_fields = gtk.Box.new(.vertical, 8); form.append(self.machine_fields.?.as(gtk.Widget));
        const routes = gtk.Box.new(.vertical, 6);
        self.explicit_fields = routes;
        self.machine_fields.?.append(routes.as(gtk.Widget));
        const auto_connect = gtk.CheckButton.newWithLabel("Auto-connect on launch");
        self.auto_connect = auto_connect;
        self.machine_fields.?.append(auto_connect.as(gtk.Widget));
        _ = gtk.CheckButton.signals.toggled.connect(auto_connect, *Panel, updateAutoConnect, self, .{});
        const backend_label = gtk.Label.new("SSH backend");
        backend_label.setXalign(0);
        routes.append(backend_label.as(gtk.Widget));
        const backends = gtk.Box.new(.horizontal, 8);
        const open_ssh = gtk.CheckButton.newWithLabel("OpenSSH");
        const station_ssh = gtk.CheckButton.newWithLabel("Polar SSH");
        station_ssh.setGroup(open_ssh);
        self.open_ssh_backend = open_ssh;
        self.station_ssh_backend = station_ssh;
        for ([_]*gtk.CheckButton{station_ssh, open_ssh}) |button| {
            backends.append(button.as(gtk.Widget));
            _ = gtk.CheckButton.signals.toggled.connect(button, *Panel, backendToggled, self, .{});
        }
        routes.append(backends.as(gtk.Widget));
        const modes=gtk.Box.new(.horizontal,6);
        self.ssh_method = modes;
        routes.append(modes.as(gtk.Widget));
        self.route_enabled=gtk.CheckButton.newWithLabel("Host address");
        self.ssh_config=gtk.CheckButton.newWithLabel("SSH alias");
        self.ssh_config.?.setGroup(self.route_enabled.?);
        modes.append(self.route_enabled.?.as(gtk.Widget)); modes.append(self.ssh_config.?.as(gtk.Widget));
        self.alias_fields=gtk.Box.new(.horizontal,6); routes.append(self.alias_fields.?.as(gtk.Widget));
        self.destination=fieldColumn(self.alias_fields.?,"SSH config alias",14);
        self.alias_port=fieldColumn(self.alias_fields.?,"Port",5); self.alias_port.?.setPlaceholderText("From SSH config");
        self.alias_list=gtk.Box.new(.vertical,2);routes.append(self.alias_list.?.as(gtk.Widget));
        const key_group = gtk.Box.new(.vertical, 4);
        self.managed_key_group = key_group;
        routes.append(key_group.as(gtk.Widget));
        const advanced = gtk.Expander.new("Advanced");
        self.advanced_key = advanced;
        key_group.append(advanced.as(gtk.Widget));
        const optional_key = gtk.Box.new(.vertical, 4);
        advanced.setChild(optional_key.as(gtk.Widget));
        const saved_key = sshFeedback(key_group);
        saved_key.setSelectable(1);
        self.saved_server_key = saved_key;
        const replace_key = gtk.Button.newWithLabel("Replace server fingerprint…");
        key_group.append(replace_key.as(gtk.Widget));
        self.replace_server_key = replace_key;
        _ = gtk.Button.signals.clicked.connect(replace_key, *Panel, replaceServerKey, self, .{});
        const host_key = field(optional_key, "Expected server fingerprint (optional)");
        host_key.setPlaceholderText("SHA256:…");
        self.managed_host_key = host_key;
        _ = gtk.Editable.signals.changed.connect(host_key.as(gtk.Editable), *Panel, fieldChanged, self, .{});
        self.address_list=gtk.Box.new(.vertical,6);routes.append(self.address_list.?.as(gtk.Widget));
        const add_address=gtk.Button.newWithLabel("+ Add address");routes.append(add_address.as(gtk.Widget));
        _=gtk.Button.signals.clicked.connect(add_address,*Panel,addAddressClicked,self,.{});
        const names=gtk.Box.new(.horizontal,6); names.setHomogeneous(1); routes.append(names.as(gtk.Widget));
        self.username=fieldColumn(names,"Username",8);self.username.?.setPlaceholderText("From SSH config");
        self.ssh_name=fieldColumn(names,"Display name",8);self.ssh_name.?.setPlaceholderText("Defaults to host");
        const strategy_label = gtk.Label.new("Connect using");
        strategy_label.setXalign(0);
        routes.append(strategy_label.as(gtk.Widget));
        const strategy = gtk.ComboBoxText.new();
        strategy.append("first_ready", "Fastest available");
        strategy.append("prefer_rank", "Prefer address order");
        _ = strategy.as(gtk.ComboBox).setActiveId("first_ready");
        self.strategy = strategy;
        routes.append(strategy.as(gtk.Widget));
        _ = gtk.ComboBox.signals.changed.connect(strategy.as(gtk.ComboBox), *Panel, strategyChanged, self, .{});
        inline for (.{"Addresses","DNS providers","Fingerprint","Username"},0..) |title,i| {
            if (i == 1) {
                const label = gtk.Label.new(title);
                label.setXalign(0); routes.append(label.as(gtk.Widget));
                const combo = gtk.ComboBoxText.new();
                inline for (.{"Google, then Cloudflare","Cloudflare, then Google","Google","Cloudflare"}) |choice| combo.appendText(choice);
                combo.as(gtk.ComboBox).setActive(0);
                routes.append(combo.as(gtk.Widget)); self.dns = combo;
                _ = gtk.ComboBox.signals.changed.connect(combo.as(gtk.ComboBox), *Panel, dnsChanged, self, .{});
            }
            const problem = gtk.Label.new("");
            problem.setWrap(1); problem.setXalign(0); problem.as(gtk.Widget).addCssClass("error");
            problem.as(gtk.Widget).setVisible(0); routes.append(problem.as(gtk.Widget)); self.route_errors[i] = problem;
        }
        self.login_address = gtk.ComboBoxText.new();
        self.login_address.?.as(gtk.Widget).setVisible(0);
        self.machine_fields.?.append(self.login_address.?.as(gtk.Widget));
        self.lock_card = gtk.Button.newWithLabel("Lock & release card");
        self.lock_card.?.as(gtk.Widget).setTooltipText("Locks all slots on this card. Connected hosts stay online.");
        self.lock_card.?.as(gtk.Widget).setVisible(0);
        self.machine_fields.?.append(self.lock_card.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.lock_card.?, *Panel, releaseKey, self, .{});
        self.unlock_hosts = gtk.Button.newWithLabel("Connect waiting hosts");
        self.machine_fields.?.append(self.unlock_hosts.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.unlock_hosts.?, *Panel, releaseKey, self, .{});
        self.auth = gtk.Box.new(.vertical,6);
        const sign_in=gtk.Label.new("Sign-in"); sign_in.setXalign(0);sign_in.as(gtk.Widget).addCssClass("heading");self.auth.?.append(sign_in.as(gtk.Widget));
        const auth_box = gtk.Box.new(.vertical,4);
        const current_key = gtk.Box.new(.horizontal, 8);
        current_key.as(gtk.Widget).addCssClass("card");
        const key_icon = gtk.Image.newFromIconName("dialog-password-symbolic");
        key_icon.as(gtk.Widget).setMarginStart(10);
        current_key.append(key_icon.as(gtk.Widget));
        self.identity_label = gtk.Label.new("Use SSH configuration");
        self.identity_label.?.setWrap(1);
        self.identity_label.?.setWrapMode(.word_char);
        self.identity_label.?.setMaxWidthChars(28);
        self.identity_label.?.setLines(2);
        self.identity_label.?.setEllipsize(.end);
        self.identity_label.?.setSelectable(1);
        self.identity_label.?.setXalign(0);
        self.unlock_policy = gtk.CheckButton.newWithLabel("Wait for unlock at startup");

        _ = gtk.CheckButton.signals.toggled.connect(self.unlock_policy.?, *Panel, changeUnlockPolicy, self, .{});
        const current_label = self.identity_label.?.as(gtk.Widget);
        current_label.setMarginTop(8);
        current_label.setMarginBottom(8);
        current_label.setMarginEnd(8);
        current_label.setHexpand(1);
        current_key.append(current_label);
        auth_box.append(current_key.as(gtk.Widget));
        auth_box.append(self.unlock_policy.?.as(gtk.Widget));
        const key_actions = @import("columbus_panel.zig").actionFlow();
        key_actions.setMaxChildrenPerLine(2);
        key_actions.setHomogeneous(1);
        const choose_key = self.keyAction("Choose key…", "dialog-password-symbolic", "open_key_picker");
        const create_key = self.keyAction("Create key…", "list-add-symbolic", "open_hardware_key_form");
        self.create_key = create_key;
        key_actions.insert(choose_key.as(gtk.Widget), -1);
        key_actions.insert(create_key.as(gtk.Widget), -1);
        auth_box.append(key_actions.as(gtk.Widget));
        self.auth.?.append(auth_box.as(gtk.Widget));
        self.machine_fields.?.append(self.auth.?.as(gtk.Widget));
        self.save_name_only = gtk.Button.newWithLabel("Save name only");
        self.machine_fields.?.append(self.save_name_only.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.save_name_only.?, *Panel, saveNameOnly, self, .{});
        self.ssh_login = gtk.Button.newWithLabel("Open SSH terminal");
        self.machine_fields.?.append(self.ssh_login.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.ssh_login.?, *Panel, openSshLogin, self, .{});
        const rotation = gtk.Box.new(.vertical, 6);
        self.machine_fields.?.append(rotation.as(gtk.Widget));
        self.ssh_test_row = gtk.Box.new(.horizontal, 0);
        rotation.append(self.ssh_test_row.?.as(gtk.Widget));
        const key_fingerprint = sshFeedback(rotation);
        const copy_row = gtk.Box.new(.horizontal, 6);
        rotation.append(copy_row.as(gtk.Widget));
        const copy_fingerprint = gtk.Button.newWithLabel("Copy fingerprint");
        const copy_public_key = gtk.Button.newWithLabel("Copy public key");
        for ([_]*gtk.Button{copy_fingerprint, copy_public_key}) |button| {
            copy_row.append(button.as(gtk.Widget));
            _ = gtk.Button.signals.clicked.connect(button, *Panel, copyPublicKey, self, .{});
        }
        const test_status = sshFeedback(rotation);
        const tested_public_key = sshFeedback(rotation);
        const install = self.sshAuthorizationButton(rotation, "Install new public key…", "install_replacement_ssh_key");
        const open_remove = self.sshAuthorizationButton(rotation, "Remove old public key…", "confirm_previous_ssh_key_removal");
        const confirm = sshFeedback(rotation);
        const row = gtk.Box.new(.horizontal, 6);
        rotation.append(row.as(gtk.Widget));
        const keep = self.sshAuthorizationButton(row, "Cancel", "cancel_previous_ssh_key_removal");
        const revoke = self.sshAuthorizationButton(row, "Remove public key", "revoke_previous_ssh_key");
        revoke.as(gtk.Widget).addCssClass("destructive-action");
        self.ssh_authorization = .{ .install = install, .open_remove = open_remove, .confirm = confirm, .keep = keep,
            .remove = revoke, .status = sshFeedback(rotation), .test_status = test_status,
            .tested_public_key = tested_public_key,
            .key_fingerprint = key_fingerprint, .copy_fingerprint = copy_fingerprint, .copy_public_key = copy_public_key };
        self.existing_host = gtk.Button.newWithLabel("Open existing host");
        self.machine_fields.?.append(self.existing_host.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.existing_host.?, *Panel, openExisting, self, .{});
        self.polar_fields = gtk.Box.new(.vertical, 8); form.append(self.polar_fields.?.as(gtk.Widget));
        self.machine = gtk.DropDown.new(null, null); self.machine.?.as(gtk.Widget).setVisible(0); self.polar_fields.?.append(self.machine.?.as(gtk.Widget));
        self.socket = field(self.polar_fields.?, "Polar socket path");
        self.node = field(self.polar_fields.?, "Expected Node ID · identity verification");
        for ([_]?*gtk.Entry{self.name,self.destination,self.alias_port,self.username,self.ssh_name,self.socket,self.node}) |input| _ = gtk.Editable.signals.changed.connect(input.?.as(gtk.Editable), *Panel, fieldChanged, self, .{});
        _ = gtk.CheckButton.signals.toggled.connect(self.route_enabled.?, *Panel, routeToggled,self,.{});
        self.buildKeyPages(right, choose_key);
        self.status = gtk.Label.new("Select a connection or add one.");
        self.status.?.setWrap(1);self.status.?.setWrapMode(.word_char); self.status.?.setXalign(0); right.append(self.status.?.as(gtk.Widget));
        const actions = gtk.Box.new(.vertical, 8); right.append(actions.as(gtk.Widget));
        const buttons = gtk.Box.new(.horizontal, 6);
        self.normal_buttons = buttons;
        actions.append(buttons.as(gtk.Widget));
        if(self.codex_view)|page|{page.footer.as(gtk.Widget).setHexpand(1);actions.append(page.footer.as(gtk.Widget));page.footer.as(gtk.Widget).setVisible(0);}
        const confirmation = gtk.Box.new(.vertical, 6);
        const confirmation_title = gtk.Label.new("");
        confirmation_title.setWrap(1);
        confirmation_title.setXalign(0);
        confirmation.append(confirmation_title.as(gtk.Widget));
        const choices = @import("columbus_panel.zig").actionFlow();
        const keep_editing = gtk.Button.new();
        const discard_changes = gtk.Button.new();
        const save_changes = gtk.Button.new();
        for ([_]*gtk.Button{keep_editing, discard_changes, save_changes}, [_]LeaveResponse{.keep_editing, .discard, .save}) |button, response| {
            button.as(gtk.Widget).setName(@tagName(response));
            _ = gtk.Button.signals.clicked.connect(button, *Panel, sshConfirmationClicked, self, .{});
            choices.insert(button.as(gtk.Widget), -1);
        }
        discard_changes.as(gtk.Widget).addCssClass("destructive-action");
        confirmation.append(choices.as(gtk.Widget));
        confirmation.as(gtk.Widget).setVisible(0);
        actions.append(confirmation.as(gtk.Widget));
        self.ssh_confirmation = .{ .root = confirmation, .title = confirmation_title, .save = save_changes, .discard = discard_changes, .keep = keep_editing };
        const more = gtk.MenuButton.new(); self.more = more; more.setIconName("view-more-symbolic");
        const popover = gtk.Popover.new(); const menu = gtk.Box.new(.vertical, 6);
        menu.as(gtk.Widget).setMarginTop(8); menu.as(gtk.Widget).setMarginBottom(8);
        menu.as(gtk.Widget).setMarginStart(8); menu.as(gtk.Widget).setMarginEnd(8);
        popover.setChild(menu.as(gtk.Widget)); more.setPopover(popover);
        self.remove = gtk.Button.newWithLabel("Remove…"); self.remove.?.as(gtk.Widget).addCssClass("destructive-action"); menu.append(self.remove.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.remove.?, *Panel, removeClicked, self, .{});
        self.footer_test_row = gtk.Box.new(.horizontal, 0);
        buttons.append(self.footer_test_row.?.as(gtk.Widget));
        self.check_button = gtk.Button.newWithLabel("Test connection");
        self.footer_test_row.?.append(self.check_button.?.as(gtk.Widget));
        @import("form_controls.zig").wrapCaption(self.check_button.?.getChild());
        _ = gtk.Button.signals.clicked.connect(self.check_button.?, *Panel, checkClicked, self, .{});
        self.edit_button = gtk.Button.newWithLabel("Edit…"); buttons.append(self.edit_button.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.edit_button.?, *Panel, editClicked, self, .{});
        self.cancel_button = gtk.Button.newWithLabel("Cancel");
        _ = gtk.Button.signals.clicked.connect(self.cancel_button.?, *Panel, reloadClicked, self, .{});
        buttons.append(more.as(gtk.Widget));
        const spacer = gtk.Box.new(.horizontal, 0);
        spacer.as(gtk.Widget).setHexpand(1);
        buttons.append(spacer.as(gtk.Widget));
        buttons.append(self.cancel_button.?.as(gtk.Widget));
        self.save = gtk.Button.newWithLabel("Save"); self.save.?.as(gtk.Widget).addCssClass("suggested-action"); buttons.append(self.save.?.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.save.?, *Panel, saveClicked, self, .{});
    }
    pub fn connectCodex(self: *Panel, owner: ?[]const u8) void {
        if(self.codex_owner)|old|{ if(owner)|id|{if(std.mem.eql(u8,old,id))return;} self.allocator.free(old); }
        self.codex_owner=if(owner)|id|self.allocator.dupe(u8,id) catch null else null;
    }
    pub fn codexDisconnected(self: *Panel) void {
        if(self.codex_request)|id|{self.allocator.free(id);self.codex_request=null;}
        if(self.codex_token)|token|{self.codex_token=null;self.interact(.{.type="complete",.token=token,.@"error"="Host disconnected. Save outcome may be unknown; your draft is retained."});}
        if(self.codex_view)|page|{page.root.as(gtk.Widget).setSensitive(1);page.footer.as(gtk.Widget).setSensitive(1);}
        if(self.codex_page)self.text(self.status.?,"Host disconnected. Reconnect and reload app-server settings.");
    }
    fn codexClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if(self.editing or self.pending)return;
        self.codex_page=true;self.renderMode();
        if(self.codex_view)|page|page.setMachine(self.selectedMachineId());
        self.requestCodex(.{.kind="get_settings"},null);
    }
    fn requestCodex(self:*Panel,command:anytype,token:?u64) void {
        if(self.codex_request!=null)return;
        self.codex_token=token;
        const owner=self.codex_owner orelse {self.codexDisconnected();return;};
        const send=self.codex_send orelse {self.codexDisconnected();return;};
        const id=std.fmt.allocPrint(self.allocator,"connections-{x}",.{@import("station_random.zig").int(u64)}) catch return;
        self.codex_request=id;
        if(self.codex_view)|page|{page.root.as(gtk.Widget).setSensitive(0);page.footer.as(gtk.Widget).setSensitive(0);}
        const payload=codex_wire.encode(self.allocator,id,owner,command) catch {self.codexDisconnected();return;};defer self.allocator.free(payload);
        self.text(self.status.?,if(token!=null)"Saving…" else "Loading app-server settings…");
        send(self.codex_context,payload) catch {self.codexDisconnected();};
    }
    pub fn requestFailed(self: *Panel, id: []const u8, message: []const u8) bool {
        if(self.host_transfer)|review|if(review.requestFailed(id,message))return true;
        const pending = self.codex_request orelse return false;
        if (!std.mem.eql(u8, pending, id)) return false;
        self.allocator.free(pending);
        self.codex_request = null;
        const token = self.codex_token;
        self.codex_token = null;
        if (token) |value| self.interact(.{ .type = "complete", .token = value, .@"error" = message });
        if (self.codex_view) |page| { page.root.as(gtk.Widget).setSensitive(1); page.footer.as(gtk.Widget).setSensitive(1); }
        if (self.status) |status| self.text(status, message);
        return true;
    }
    pub fn receiveCodex(self:*Panel,payload:[]const u8) void {
        const id=self.codex_request orelse return;
        const parsed=codex_wire.decode(self.allocator,payload) catch return;defer parsed.deinit();
        const response=parsed.value.response;
        if(!std.mem.eql(u8,id,response.request_id))return;
        self.allocator.free(id);self.codex_request=null;
        const token=self.codex_token;self.codex_token=null;
        if(self.codex_view)|page|{page.root.as(gtk.Widget).setSensitive(1);page.footer.as(gtk.Widget).setSensitive(1);}
        if (std.mem.eql(u8,response.result.kind,"endpoint_ready")) {
            self.text(self.status.?,"Connected");
        } else if(response.result.settings)|settings|{
            self.interact(.{.type="codex_snapshot",.settings=settings,.owner=response.owner_host_id});
            if (self.add_endpoint_on_load and token == null) {
                self.add_endpoint_on_load = false;
                self.interact(.{.type="edit_codex",.machine=self.selectedMachineId(),.id=@as(?[]const u8,null)});
            }
            if(token)|t|self.interact(.{.type="complete",.token=t,.@"error"=@as(?[]const u8,null)}) else self.text(self.status.?,"App-server settings loaded.");
        }else{
            const message=response.result.code orelse "App-server settings request failed. Your draft is retained.";
            if(token)|t|self.interact(.{.type="complete",.token=t,.@"error"=message}) else self.text(self.status.?,message);
        }
    }
    pub fn transfer(self:*Panel) ?*host_transfer_module.Review {
        if(self.host_transfer==null)self.host_transfer=host_transfer_module.Review.create(self.allocator,self,transferInput) catch return null;
        const review=self.host_transfer.?;review.send=self.codex_send;review.send_context=self.codex_context;
        review.parent=if(self.content)|root|auxiliary.contentParent(self.app,root.as(gtk.Widget)) else null;
        return review;
    }
    pub fn importHostsBundle(self:*Panel,bytes:[]const u8) void {
        if(self.pending or self.editing)return;
        if(self.host_transfer==null)_=self.transfer() orelse return;
        const parsed=std.json.parseFromSlice(std.json.Value,self.allocator,bytes,.{}) catch return;defer parsed.deinit();
        self.interact(.{.type="import_hosts",.bundle=parsed.value});
    }
    pub fn openTransfer(self:*Panel, action:[]const u8) void {
        if (std.mem.eql(u8,action,"import")) importHostsClicked(self.connection_tab.?,self);
        if (std.mem.eql(u8,action,"export")) exportHostsClicked(self.connection_tab.?,self);
    }
    fn importHostsClicked(_: *gtk.Button,self:*Panel) callconv(.c) void {
        if(self.pending or self.editing)return;
        if(self.transfer())|review|review.openImport();
    }
    fn exportHostsClicked(_: *gtk.Button,self:*Panel) callconv(.c) void {
        if(self.pending or self.editing)return;
        const facts=self.latest orelse return;
        if(self.transfer())|review|review.openExport(facts.value);
    }
    fn transferInput(context:?*anyopaque,bytes:[]const u8) void {
        const self:*Panel=@ptrCast(@alignCast(context orelse return));self.interactBytes(bytes);
    }
    pub fn receiveHostTransfer(self:*Panel,payload:[]const u8) bool {
        if(self.host_transfer)|review|return review.receive(payload);return false;
    }
    fn codexInput(context:?*anyopaque,bytes:[]const u8) void {
        const self:*Panel=@ptrCast(@alignCast(context.?));
        const Input=struct{type:[]const u8,id:?[]const u8=null};
        const parsed=std.json.parseFromSlice(Input,self.allocator,bytes,.{.ignore_unknown_fields=true}) catch return;defer parsed.deinit();
        if(std.mem.eql(u8,parsed.value.type,"check_endpoint")) {
            self.requestCodex(.{.kind="check_endpoint",.endpoint_id=parsed.value.id orelse return},null);
            self.text(self.status.?,"Checking connection…");return;
        }
        if(std.mem.eql(u8,parsed.value.type,"confirm_remove_codex")){
            if(self.leave_dialog!=null)return;
            const dialog=adw.MessageDialog.new(auxiliary.contentParent(self.app,self.content.?.as(gtk.Widget)),"Remove this app-server endpoint?","Active bindings are checked by the Host. Running sessions remain active.");
            dialog.addResponse("cancel","Cancel");dialog.addResponse("remove","Remove");dialog.setResponseAppearance("remove",.destructive);dialog.setDefaultResponse("cancel");dialog.setCloseResponse("cancel");
            _=adw.MessageDialog.signals.response.connect(dialog,*Panel,codexRemoveResponse,self,.{});self.leave_dialog=dialog;dialog.as(gtk.Window).present();return;
        }
        self.interactBytes(bytes);
    }
    fn codexRemoveResponse(dialog:*adw.MessageDialog,response:[*:0]const u8,self:*Panel) callconv(.c) void {
        self.leave_dialog=null;
        dialog.as(gtk.Window).destroy();
        if(!std.mem.eql(u8,std.mem.span(response),"remove"))return;
        const page=self.codex_view orelse return;
        const id=page.selected orelse return;
        self.interact(.{.type="remove_codex",.machine=page.machine,.id=id});
    }
    fn renderList(self: *Panel) void {
        const list = self.list orelse return;
        while (list.as(gtk.Widget).getFirstChild()) |child| list.remove(child);
        for (self.rows.items) |row| self.allocator.destroy(row);
        self.rows.clearRetainingCapacity();
        list.append(gtk.Label.new("Machines").as(gtk.Widget));
        const local = gtk.Button.newWithLabel("Local · This computer"); list.append(local.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(local, *Panel, localClicked, self, .{});
        while (self.instances.?.as(gtk.Widget).getFirstChild()) |child| self.instances.?.remove(child);
        const value = (self.latest orelse return).value;
        for (value.machines, 0..) |m, i| {
            const query = get(self.search.?);
            if (query.len == 0 or std.ascii.findIgnoreCase(m.display_name, query) != null or std.ascii.findIgnoreCase(m.destination, query) != null) self.appendRow(m.display_name, false, i);
        }
        const machine_id = if (self.selected_machine) |i| value.machines[i].id else "local";
        for (value.polar_instances, 0..) |p, i| {
            if (std.mem.eql(u8, p.execution_target_id, machine_id)) self.appendRow(p.display_name, true, i);
        }
    }
    fn searchChanged(_: *gtk.Editable, self: *Panel) callconv(.c) void { if (!self.editing) self.renderList(); }
    fn appendRow(self: *Panel, name: []const u8, polar: bool, index: usize) void {
        const row = self.allocator.create(Row) catch return;
        row.* = .{ .owner = self, .polar = polar, .index = index };
        self.rows.append(self.allocator, row) catch { self.allocator.destroy(row); return; };
        const z = self.allocator.dupeSentinel(u8, name, 0) catch return; defer self.allocator.free(z);
        const button = gtk.Button.newWithLabel(z);
        if (!polar) {
            const value = (self.latest orelse return).value;
            for (value.machine_statuses) |machine_status| {
                if (!std.mem.eql(u8, machine_status.id, value.machines[index].id)) continue;
                const state = machine_status.connection;
                const box = gtk.Box.new(.vertical, 3);
                const title = gtk.Label.new(z); title.setXalign(0);
                box.append(title.as(gtk.Widget));
                const line = gtk.Box.new(.horizontal, 4);
                const online = std.mem.eql(u8, state.status, "connected");
                const icon = gtk.Image.newFromIconName(if (online) "emblem-ok-symbolic" else "network-offline-symbolic");
                icon.as(gtk.Widget).addCssClass(if (online) "success" else if (std.mem.eql(u8, state.status, "offline")) "error" else "warning");
                line.append(icon.as(gtk.Widget));
                const caption = if (state.route) |route| std.fmt.allocPrintSentinel(self.allocator, "{s} · {s}", .{state.label, route}, 0) catch return else self.allocator.dupeSentinel(u8, state.label, 0) catch return;
                defer self.allocator.free(caption);
                const label = gtk.Label.new(caption); label.setXalign(0);
                label.as(gtk.Widget).addCssClass("caption");
                line.append(label.as(gtk.Widget)); box.append(line.as(gtk.Widget));
                button.setChild(box.as(gtk.Widget));
                const hint = self.allocator.dupeSentinel(u8, state.accessibility_label, 0) catch return;
                defer self.allocator.free(hint);
                button.as(gtk.Widget).setTooltipText(hint);
                break;
            }
        }
        if ((!polar and self.selected_machine == index) or (polar and self.polar and self.index == index)) button.as(gtk.Widget).addCssClass("suggested-action");
        (if (polar) self.instances.? else self.list.?).append(button.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(button, *Row, rowClicked, row, .{});
    }
    fn select(self: *Panel, polar: bool, index: ?usize) void {
        if (self.pending) return;
        self.filling_fields=true; defer self.filling_fields=false;
        const value = (self.latest orelse return).value;
        self.explicit_fields.?.as(gtk.Widget).setSensitive(@intFromBool(value.ssh_address_lists));
        self.explicit_fields.?.as(gtk.Widget).setTooltipText(if(value.ssh_address_lists) null else "Update the Host to edit SSH addresses.");
        const draft = self.copy(value) catch return;
        if (self.draft) |v| v.deinit(); self.draft = draft;
        self.polar = polar; self.index = index; self.confirming_remove = false;
        self.remove.?.setLabel("Remove…");
        self.check_button.?.as(gtk.Widget).setSensitive(@intFromBool(index != null));
        self.remove.?.as(gtk.Widget).setSensitive(@intFromBool(index != null));
        self.id.?.as(gtk.Editable).setEditable(@intFromBool(index == null));
        const choices = gtk.StringList.new(null); defer choices.unref();
        choices.append("Local · This computer");
        for (value.machines) |m| { const z = self.allocator.dupeSentinel(u8, m.display_name, 0) catch continue; defer self.allocator.free(z); choices.append(z); }
        self.machine.?.setModel(choices.as(@import("gio").ListModel)); self.machine.?.setSelected(if (self.selected_machine) |i| @intCast(i + 1) else 0);
        self.entry(self.id.?, ""); self.entry(self.name.?, ""); self.entry(self.destination.?, ""); self.entry(self.socket.?, ""); self.entry(self.node.?, "");
        self.ssh_config.?.setActive(1); self.dns.?.as(gtk.ComboBox).setActive(0);
        self.clearAddressRows();
        _ = self.strategy.?.as(gtk.ComboBox).setActiveId("first_ready");
        if (index) |i| {
            if (polar) {
                const p = value.polar_instances[i]; self.entry(self.id.?, p.id); self.entry(self.name.?, p.display_name); self.entry(self.socket.?, p.socket_path); self.entry(self.node.?, p.expected_node_id);
                for (value.machines, 0..) |m, mi| { if (std.mem.eql(u8, m.id, p.execution_target_id)) self.machine.?.setSelected(@intCast(mi + 1)); }
            } else {
                const m = value.machines[i]; self.entry(self.id.?, m.id); self.entry(self.name.?, m.display_name); self.entry(self.destination.?, m.destination);

            }
        }

        self.destination.?.as(gtk.Widget).setSensitive(@intFromBool(!polar));
        self.machine.?.as(gtk.Widget).setSensitive(@intFromBool(polar));
        self.socket.?.as(gtk.Widget).setSensitive(@intFromBool(polar)); self.node.?.as(gtk.Widget).setSensitive(@intFromBool(polar));
        self.text(self.status.?, "");
        const route = if (!polar and index != null) value.machines[index.?].route_profile else null;
        const details = if (route) |r|
            self.addressDetails(r) catch null
        else if (index != null)
            std.fmt.allocPrint(self.allocator, "{s}\n{s}", .{ get(self.name.?), if (polar) get(self.socket.?) else get(self.destination.?) }) catch null
        else null;
        defer if (details) |v| self.allocator.free(v);
        self.text(self.detail.?, details orelse if (self.polar_page) "Select a Polar instance, or add one for this machine." else "This computer · Local connections do not use SSH.");
        self.renderMode();
        if (self.editing) self.beginInteraction();
    }
    fn submit(self: *Panel, change: intent.ConnectionChange) void {
        const draft = self.draft orelse return; self.pending = true;
        self.body.?.as(gtk.Widget).setSensitive(0);
        self.save.?.as(gtk.Widget).setSensitive(0); self.remove.?.as(gtk.Widget).setSensitive(0);
        self.text(self.status.?, "Saving…"); self.changed(self.context, .{ .expected_revision = draft.value.revision, .change = change });
    }
    fn connectHost(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.edit_dirty) {
            self.text(self.status.?, "Apply your SSH changes before connecting.");
            return;
        }
        self.checkSavedConnection();
    }

    fn updateAutoConnect(button: *gtk.CheckButton, self: *Panel) callconv(.c) void {
        if (self.filling_fields or !self.editing) return;
        self.sshField("auto_connect", 0, if (button.getActive() != 0) "true" else "false");
    }

    fn checkClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.editing and !self.polar) {
            self.captureDraft();
            self.interact(.{.type="test_ssh"});
            return;
        }
        self.checkSavedConnection();
    }

    fn checkSavedConnection(self: *Panel) void {
        const check = self.check orelse return;
        const index = self.index orelse return;
        if (self.pending) return;
        const draft = (self.draft orelse return).value;
        const id = if (self.polar) draft.polar_instances[index].id else draft.machines[index].id;
        self.pending = true; self.checking = true;
        self.body.?.as(gtk.Widget).setSensitive(0);
        self.save.?.as(gtk.Widget).setSensitive(0); self.remove.?.as(gtk.Widget).setSensitive(0);
        self.check_button.?.as(gtk.Widget).setSensitive(0);
        self.text(self.status.?, "Checking saved connection…");
        check(self.context, id, self.polar);
    }
    fn scrollKeyPage(root: *gtk.Box, content: *gtk.Box) *gtk.ScrolledWindow {
        const scroll = gtk.ScrolledWindow.new();
        scroll.setPolicy(.never, .automatic);
        scroll.as(gtk.Widget).setVexpand(1);
        scroll.setChild(content.as(gtk.Widget));
        root.append(scroll.as(gtk.Widget));
        return scroll;
    }

    fn buildKeyPages(self: *Panel, right: *gtk.Box, choose_key: *gtk.Button) void {
        const root = gtk.Box.new(.vertical, 10);
        root.as(gtk.Widget).setVisible(0);
        root.as(gtk.Widget).setVexpand(1);
        right.append(root.as(gtk.Widget));
        self.key_root = root;
        const back = self.sshAuthorizationButton(root, "Back to host", "close_ssh_configuration");
        back.as(gtk.Widget).setHalign(.start);
        back.as(gtk.Widget).addCssClass("flat");
        self.key_back = back;
        const heading = gtk.Box.new(.horizontal, 8);
        root.append(heading.as(gtk.Widget));
        self.key_title = sshFeedback(heading);
        self.key_title.?.as(gtk.Widget).addCssClass("title-2");
        self.key_title.?.as(gtk.Widget).setHexpand(1);
        self.create_from_picker = self.sshAuthorizationButton(heading, "Create key…", "open_hardware_key_form");
        root.append(gtk.Separator.new(.horizontal).as(gtk.Widget));

        const picker = gtk.Box.new(.vertical, 8);
        const picker_page = scrollKeyPage(root, picker);
        const current = sshFeedback(picker);
        const source_menu = gtk.MenuButton.new();
        self.source_menu = source_menu;
        const sources = gtk.Box.new(.vertical, 4);
        self.source_rows = sources;
        const pop = gtk.Popover.new();
        pop.setChild(sources.as(gtk.Widget));
        source_menu.setPopover(pop);
        const source_heading = sshFeedback(picker);
        self.text(source_heading, "Key source");
        picker.append(source_menu.as(gtk.Widget));
        const automatic_hint = sshFeedback(picker);
        self.text(automatic_hint, "OpenSSH selects the key for this host.");
        const source_status = sshFeedback(picker);
        const restore_handle = self.sshAuthorizationButton(picker, "Restore encrypted handle…", "restore_fido_handle");
        const save_handle = self.sshAuthorizationButton(picker, "Save encrypted copy…", "save_fido_handle");
        const picker_recheck = self.sshAuthorizationButton(picker, "Recheck", "recheck_key_source");
        picker_recheck.as(gtk.Widget).setHalign(.start);
        self.identity_rows = gtk.Box.new(.vertical, 6);
        picker.append(self.identity_rows.?.as(gtk.Widget));

        const creation = gtk.Box.new(.vertical, 10);
        const creation_page = scrollKeyPage(root, creation);
        const source_label = sshFeedback(creation);
        self.text(source_label, "Key source");
        const source = gtk.ComboBoxText.new();
        creation.append(source.as(gtk.Widget));
        const name = field(creation, "Key name");
        name.as(gtk.Editable).setWidthChars(12);
        const kind_label = sshFeedback(creation);
        self.text(kind_label, "Key type");
        const kind = gtk.ComboBoxText.new();
        creation.append(kind.as(gtk.Widget));
        const authorization_label = sshFeedback(creation);
        self.text(authorization_label, "Authorization");
        const authorization = sshFeedback(creation);
        const message = sshFeedback(creation);
        message.as(gtk.Widget).addCssClass("dim-label");
        const recheck = gtk.Button.newWithLabel("Recheck");
        recheck.as(gtk.Widget).setHalign(.start);
        creation.append(recheck.as(gtk.Widget));

        root.append(gtk.Separator.new(.horizontal).as(gtk.Widget));
        const picker_footer = gtk.Box.new(.horizontal, 6);
        picker_footer.as(gtk.Widget).setHalign(.end);
        root.append(picker_footer.as(gtk.Widget));
        _ = self.sshAuthorizationButton(picker_footer, "Cancel", "close_ssh_configuration");
        const confirm = self.sshAuthorizationButton(picker_footer, "Use selected key", "confirm_key_choice");
        confirm.as(gtk.Widget).addCssClass("suggested-action");
        self.key_picker = .{ .page = picker_page, .footer = picker_footer, .open = choose_key, .current = current, .automatic_hint = automatic_hint, .restore_handle = restore_handle, .save_handle = save_handle, .recheck = picker_recheck, .confirm = confirm, .status = source_status };

        const creation_footer = gtk.Box.new(.horizontal, 6);
        creation_footer.as(gtk.Widget).setHalign(.end);
        root.append(creation_footer.as(gtk.Widget));
        _ = self.sshAuthorizationButton(creation_footer, "Cancel", "close_hardware_key_form");
        const submit_key = gtk.Button.newWithLabel("Create and use key");
        @import("form_controls.zig").wrapCaption(submit_key.getChild());
        submit_key.as(gtk.Widget).addCssClass("suggested-action");
        creation_footer.append(submit_key.as(gtk.Widget));
        self.hardware_form = .{ .page = creation_page, .footer = creation_footer, .name = name, .source = source, .recheck = recheck, .kind = kind, .authorization = authorization, .submit = submit_key, .message = message };
        _ = gtk.ComboBox.signals.changed.connect(source.as(gtk.ComboBox), *Panel, hardwareKeySourceChanged, self, .{});
        _ = gtk.Button.signals.clicked.connect(recheck, *Panel, recheckHardwareKey, self, .{});
        _ = gtk.Button.signals.clicked.connect(submit_key, *Panel, submitHardwareKeyForm, self, .{});
        _ = gtk.Editable.signals.changed.connect(name.as(gtk.Editable), *Panel, hardwareNameChanged, self, .{});
        _ = gtk.Entry.signals.activate.connect(name, *Panel, submitHardwareKeyName, self, .{});
        const keys = gtk.EventControllerKey.new();
        _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Panel, keyPickerKeyPressed, self, .{});
        root.as(gtk.Widget).addController(keys.as(gtk.EventController));
    }

    fn hardwareKeySourceChanged(control: *gtk.ComboBox, self: *Panel) callconv(.c) void {
        const form = self.hardware_form orelse return;
        if (form.updating_source) return;
        const active = std.mem.span(control.getActiveId()) orelse return;
        self.interact(.{ .type = "check_hardware_key_types", .source = active });
    }

    fn recheckHardwareKey(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.hardware_form) |form| hardwareKeySourceChanged(form.source.as(gtk.ComboBox), self);
    }

    fn addSourceChoice(self: *Panel, group: *gtk.Box, id: []const u8, label: []const u8) ?*gtk.CheckButton {
        const z_id = self.allocator.dupeSentinel(u8, id, 0) catch return null;
        defer self.allocator.free(z_id);
        const z_label = self.allocator.dupeSentinel(u8, label, 0) catch return null;
        defer self.allocator.free(z_label);
        const control = gtk.CheckButton.newWithLabel(z_label);
        control.as(gtk.Widget).setName(z_id);
        group.append(control.as(gtk.Widget));
        return control;
    }
    fn hardwareNameChanged(_: *gtk.Editable, self: *Panel) callconv(.c) void {
        if (self.hardware_form) |form| {
            const alternate_action = std.mem.span(form.submit.as(gtk.Widget).getName());
            form.submit.as(gtk.Widget).setSensitive(@intFromBool(alternate_action.len > 0
                or (form.can_create and std.mem.trim(u8, get(form.name), " ").len > 0)));
        }
    }

    fn submitHardwareKeyName(_: *gtk.Entry, self: *Panel) callconv(.c) void {
        if (self.hardware_form) |form| submitHardwareKeyForm(form.submit, self);
    }

    fn submitHardwareKeyForm(button: *gtk.Button, self: *Panel) callconv(.c) void {
        if (button.as(gtk.Widget).getSensitive() == 0) return;
        const action = std.mem.span(button.as(gtk.Widget).getName());
        if (action.len > 0) {
            self.interact(.{ .type = action });
            return;
        }
        const form = self.hardware_form orelse return;
        const kind = std.mem.span(form.kind.as(gtk.ComboBox).getActiveId()) orelse return;
        self.interact(.{ .type = "create_device_key", .key = intent.HardwareKeyRequest{ .kind = kind, .name = get(form.name) } });
    }

    fn renderHardwareKeyForm(self: *Panel, view: HardwareKeyFormView, opening: bool) void {
        const form = if (self.hardware_form) |*form| form else return;
        form.updating_source = true;
        if (form.source_choices.changed(self.allocator, view.sources)) {
            form.source.removeAll();
            for (view.sources) |choice| self.appendKeyOption(form.source, choice[0], choice[1]);
        }
        if (self.allocator.dupeSentinel(u8, view.source, 0)) |source_id| {
            defer self.allocator.free(source_id);
            _ = form.source.as(gtk.ComboBox).setActiveId(source_id);
        } else |_| {}
        form.updating_source = false;
        form.source.as(gtk.Widget).setSensitive(@intFromBool(!view.submitting));
        form.recheck.as(gtk.Widget).setVisible(@intFromBool(!view.submitting));
        form.recheck.as(gtk.Widget).setSensitive(@intFromBool(!view.checking));
        if (form.choices.changed(self.allocator, .{ .options = view.options, .checking = view.checking })) {
            form.kind.removeAll();
            for (view.options) |choice| self.appendKeyOption(form.kind, choice.kind, choice.label);
            if (view.options.len > 0) {
                form.kind.as(gtk.ComboBox).setActive(0);
            } else {
                form.kind.appendText(if (view.checking) "Checking supported types…" else "Unavailable");
                form.kind.as(gtk.ComboBox).setActive(0);
            }
        }
        form.name.as(gtk.Widget).setSensitive(@intFromBool(!view.submitting));
        form.kind.as(gtk.Widget).setSensitive(@intFromBool(!view.submitting and view.options.len > 0));
        form.can_create = view.submit_action == .create and !view.checking and view.options.len > 0;
        form.submit.as(gtk.Widget).setName(switch (view.submit_action) {
            .show_pane => "open_hardware_key_form",
            .recheck => "recheck_created_hardware_key",
            .create, .wait => "",
        });
        const submit_label = self.allocator.dupeSentinel(u8, view.submit_label, 0) catch return;
        defer self.allocator.free(submit_label);
        form.submit.setLabel(submit_label);
        @import("form_controls.zig").wrapCaption(form.submit.getChild());
        if (opening) self.entry(form.name, "");
        hardwareNameChanged(form.name.as(gtk.Editable), self);
        self.text(form.authorization, view.authorization orelse "—");
        self.showFeedback(form.message, view.message);
    }

    fn appendKeyOption(self: *Panel, choices: *gtk.ComboBoxText, id: []const u8, label: []const u8) void {
        const z_id = self.allocator.dupeSentinel(u8, id, 0) catch return;
        defer self.allocator.free(z_id);
        const z_label = self.allocator.dupeSentinel(u8, label, 0) catch return;
        defer self.allocator.free(z_label);
        choices.append(z_id, z_label);
    }
    fn matchesSources(rows: *gtk.Box, groups: []const []const KeySourceOption) bool {
        var next = rows.as(gtk.Widget).getFirstChild();
        for (groups) |group| {
            for (group) |option| {
                var child = next orelse return false;
                if (@import("gobject").ext.cast(gtk.Separator, child) != null)
                    child = child.getNextSibling() orelse return false;
                if (!std.mem.eql(u8, std.mem.span(child.getName()), option.source orelse "inherit")) return false;
                next = child.getNextSibling();
            }
        }
        return next == null;
    }
    fn renderKeySourceMenu(self: *Panel, groups: []const []const KeySourceOption, selected: ?[]const u8) void {
        const rows = self.source_rows orelse return;
        self.updating_source = true;
        defer self.updating_source = false;
        if (!matchesSources(rows, groups)) {
            while (rows.as(gtk.Widget).getFirstChild()) |child| rows.remove(child);
            for (groups) |group| {
                if (group.len == 0) continue;
                if (rows.as(gtk.Widget).getFirstChild() != null) rows.append(gtk.Separator.new(.horizontal).as(gtk.Widget));
                for (group) |option| {
                    const row = self.addSourceChoice(rows, option.source orelse "inherit", option.label) orelse continue;
                    _ = gtk.CheckButton.signals.toggled.connect(row, *Panel, keySource, self, .{});
                }
            }
        }
        var child = rows.as(gtk.Widget).getFirstChild();
        while (child) |widget| : (child = widget.getNextSibling()) {
            const row = @import("gobject").ext.cast(gtk.CheckButton, widget) orelse continue;
            row.setActive(@intFromBool(std.mem.eql(u8, std.mem.span(widget.getName()), selected orelse "inherit")));
        }
    }
    fn keySource(button:*gtk.CheckButton,self:*Panel) callconv(.c) void {
        if (self.updating_source or button.getActive() == 0) return;
        const source=std.mem.span(button.as(gtk.Widget).getName());
        if (self.source_menu) |menu| menu.popdown();
        if(std.mem.eql(u8,source,"inherit")) self.interact(.{.type="inspect_ssh_configuration"})
        else self.interact(.{.type="list_keys",.source=source});
    }
    fn releaseKey(button: *gtk.Button, self: *Panel) callconv(.c) void {
        const read = self.ssh_read orelse return;
        const key = std.json.parseFromSlice(model.DeviceKey, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer key.deinit();
        if (button == self.lock_card) {
            read(self.context, std.math.maxInt(u64) - 3, .{ .type = "lock_piv_card", .identity = key.value });
        } else {
            read(self.context, std.math.maxInt(u64), .{ .type = "release_ssh_key", .identity = key.value });
        }
    }
    fn changeUnlockPolicy(button: *gtk.CheckButton, self: *Panel) callconv(.c) void {
        if (self.updating_key) return;
        const key = std.json.parseFromSlice(model.DeviceKey, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer key.deinit();
        var changed = key.value;
        changed.wait_for_unlock = button.getActive() != 0;
        self.interact(.{ .type = "choose_key", .identity = changed });
    }
    fn copyPublicKey(button: *gtk.Button, _: *Panel) callconv(.c) void {
        const widget = button.as(gtk.Widget);
        widget.getClipboard().setText(widget.getName());
    }
    fn chooseDeviceKey(button:*gtk.Button,self:*Panel) callconv(.c) void {
        self.interactBytes(std.mem.span(button.as(gtk.Widget).getName()));
    }
    fn keyPickerKeyPressed(_: *gtk.EventControllerKey, keyval: c_uint, _: c_uint, _: gdk.ModifierType, self: *Panel) callconv(.c) c_int {
        if (keyval != gdk.KEY_Escape) return 0;
        self.interact(.{ .type = if (self.key_page == .create) "close_hardware_key_form" else "close_ssh_configuration" });
        return 1;
    }
    fn showDeviceKeys(self: *Panel, keys: []const KeyChoice, configured: []const SshPublicKey, candidate: ?[]const u8) void {
        const rows = self.identity_rows orelse return;
        if (self.identity_inputs.changed(self.allocator, .{ .keys = keys, .configured = configured })) {
            while(rows.as(gtk.Widget).getFirstChild()) |child| rows.remove(child);
            for (keys) |key| {
                const fingerprint = self.allocator.dupeSentinel(u8, key.identity.fingerprint, 0) catch continue;
                defer self.allocator.free(fingerprint);
                const json = std.json.Stringify.valueAlloc(self.allocator, .{ .type = "select_key_candidate", .identity = key.identity }, .{}) catch continue;
                defer self.allocator.free(json);
                const key_id = self.allocator.dupeSentinel(u8, json, 0) catch continue;
                defer self.allocator.free(key_id);
                const public_key = self.allocator.dupeSentinel(u8, key.public_key, 0) catch continue;
                defer self.allocator.free(public_key);
                const full_label = std.fmt.allocPrintSentinel(self.allocator, "{s} {s} {s}", .{ key.name, key.algorithm, key.identity.fingerprint }, 0) catch continue;
                defer self.allocator.free(full_label);

                const row = gtk.Box.new(.horizontal, 6);
                row.as(gtk.Widget).setName(fingerprint);
                const button = gtk.Button.new();
                button.as(gtk.Widget).setHexpand(1);
                button.as(gtk.Widget).setName(key_id);
                @import("form_controls.zig").describeIconButton(button.as(gtk.Widget), full_label);
                const labels = gtk.Box.new(.vertical, 2);
                self.appendPublicKeyLabels(labels, key.name, key.algorithm, key.identity.fingerprint);
                button.setChild(labels.as(gtk.Widget));
                _ = gtk.Button.signals.clicked.connect(button, *Panel, chooseDeviceKey, self, .{});
                row.append(button.as(gtk.Widget));

                const copy_button = gtk.Button.newFromIconName("edit-copy-symbolic");
                @import("form_controls.zig").describeIconButton(copy_button.as(gtk.Widget), "Copy public key");
                copy_button.as(gtk.Widget).setName(public_key);
                _ = gtk.Button.signals.clicked.connect(copy_button, *Panel, copyPublicKey, self, .{});
                row.append(copy_button.as(gtk.Widget));
                rows.append(row.as(gtk.Widget));
            }
            for (configured) |key| {
                const row = gtk.Box.new(.vertical, 2);
                self.appendPublicKeyLabels(row, key.name, key.algorithm, key.fingerprint);
                rows.append(row.as(gtk.Widget));
            }
        }
        var child = rows.as(gtk.Widget).getFirstChild();
        while (child) |row| : (child = row.getNextSibling()) {
            const button = row.getFirstChild() orelse continue;
            if (candidate != null and std.mem.eql(u8, std.mem.span(row.getName()), candidate.?)) {
                button.addCssClass("suggested-action");
            } else {
                button.removeCssClass("suggested-action");
            }
        }
    }

    fn appendPublicKeyLabels(self: *Panel, box: *gtk.Box, name: []const u8, algorithm: []const u8, fingerprint: []const u8) void {
        for ([_][]const u8{ name, algorithm, fingerprint }) |value| {
            if (value.len == 0) continue;
            const text_z = self.allocator.dupeSentinel(u8, value, 0) catch return;
            defer self.allocator.free(text_z);
            const label = deviceKeyCaption(text_z);
            label.as(gtk.Widget).setTooltipText(text_z);
            box.append(label.as(gtk.Widget));
        }
    }

    fn deviceKeyCaption(value: [:0]const u8) *gtk.Label {
        const label = gtk.Label.new(value);
        label.setXalign(0);
        label.setMaxWidthChars(28);
        label.setEllipsize(.middle);
        return label;
    }

    fn saveNameOnly(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.captureDraft();
        self.interact(.{.type="save_name_only"});
    }
    fn saveClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.captureDraft();
        self.interact(.{.type="save"});
    }
    fn sshFeedback(box: *gtk.Box) *gtk.Label {
        const label = gtk.Label.new("");
        label.setXalign(0);
        label.setWrap(1);
        label.setWrapMode(.word_char);
        label.setSelectable(1);
        label.as(gtk.Widget).addCssClass("dim-label");
        box.append(label.as(gtk.Widget));
        return label;
    }

    fn sshAuthorizationButton(self: *Panel, box: *gtk.Box, title: [:0]const u8, action: [:0]const u8) *gtk.Button {
        const button = self.sshAction(title, action);
        box.append(button.as(gtk.Widget));
        return button;
    }

    fn sshAction(self: *Panel, title: [:0]const u8, action: [:0]const u8) *gtk.Button {
        const button = gtk.Button.newWithLabel(title);
        button.as(gtk.Widget).setName(action);
        @import("form_controls.zig").wrapCaption(button.getChild());
        _ = gtk.Button.signals.clicked.connect(button, *Panel, sshAuthorizationClicked, self, .{});
        return button;
    }

    fn keyAction(self: *Panel, title: [:0]const u8, icon: [:0]const u8, action: [:0]const u8) *gtk.Button {
        const button = self.sshAction(title, action);
        const content = gtk.Box.new(.horizontal, 6);
        content.as(gtk.Widget).setHalign(.center);
        content.append(gtk.Image.newFromIconName(icon).as(gtk.Widget));
        content.append(gtk.Label.new(title).as(gtk.Widget));
        button.setChild(content.as(gtk.Widget));
        @import("form_controls.zig").describeIconButton(button.as(gtk.Widget), title);
        return button;
    }

    fn sshAuthorizationClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        const action = std.mem.span(button.as(gtk.Widget).getName());
        if (self.key_page == .host) {
            if (std.mem.eql(u8, action, "open_key_picker")) self.host_key_focus = .choose;
            if (std.mem.eql(u8, action, "open_hardware_key_form")) self.host_key_focus = .create;
        }
        self.interact(.{ .type = action });
    }

    fn showFeedback(self: *Panel, label: *gtk.Label, value: ?[]const u8) void {
        self.text(label, value orelse "");
        label.as(gtk.Widget).setVisible(@intFromBool(value != null));
    }

    fn showCopy(self: *Panel, button: *gtk.Button, value: ?[]const u8) void {
        button.as(gtk.Widget).setVisible(@intFromBool(value != null));
        if (value) |content| {
            const z = self.allocator.dupeSentinel(u8, content, 0) catch return;
            defer self.allocator.free(z);
            button.as(gtk.Widget).setName(z);
        }
    }
    fn sshField(self:*Panel,field_name:[]const u8,id:u64,value:[]const u8) void {
        self.interact(.{.type="ssh_field",.field=field_name,.row=id,.value=value});
    }
    fn fieldChanged(source: *gtk.Editable, self:*Panel) callconv(.c) void {
        if (!self.editing or self.codex_page or self.filling_fields) return;
        if (self.polar) {self.captureDraft();return;}
        for ([_]*gtk.Entry{self.ssh_name.?,self.destination.?,self.alias_port.?,self.username.?,self.managed_host_key.?},
            [_][]const u8{"display_name","alias","alias_port","username","managed_host_key"}) |entry_widget,key| {
            if(entry_widget.as(gtk.Editable)==source) {self.sshField(key,0,get(entry_widget));if(entry_widget==self.destination.?) self.renderAliases();return;}
        }
        for(self.address_rows.items) |row| {
            if(row.host.as(gtk.Editable)==source){self.sshField("host",row.id,get(row.host));return;}
            if(row.port.as(gtk.Editable)==source){self.sshField("port",row.id,get(row.port));return;}
        }
    }
    fn originalRoute(self:*Panel) ?model.SshRouteProfile {
        const catalog=(self.draft orelse return null).value;
        const index=self.index orelse return null;
        return if (!self.polar and index<catalog.machines.len) catalog.machines[index].route_profile else null;
    }
    fn addressDetails(self:*Panel,profile:model.SshRouteProfile) ![]u8 {
        var output:std.Io.Writer.Allocating=.init(self.allocator);
        defer output.deinit();
        try output.writer.print("{s}\nSSH destination: {s}\n\nAddresses",.{get(self.name.?),get(self.destination.?)});
        const legacy=[_]model.SshAddress{.{.host=profile.lan_address,.port=profile.lan_port,.lan_only=true},.{.host=profile.wan_host,.port=profile.wan_port}};
        var active:?usize=null;
        var errors:[]const []const u8=&.{};
        if(self.latest) |latest| for(latest.value.machine_statuses) |status| {
            if(std.mem.eql(u8,status.id,get(self.id.?))) {active=status.active_address;errors=status.address_errors;break;}
        };
        for(profile.addresses orelse &legacy,0..) |item,index| try output.writer.print("\n{s}:{d} · {s}{s}",.{item.host,item.port,if(item.lan_only) "Local network only" else "Any network", if(active==index) " · In use" else ""});
        for(errors) |reason| try output.writer.print("\n{s}",.{reason});
        return output.toOwnedSlice();
    }
    fn clearAddressRows(self:*Panel) void {
        for(self.address_rows.items) |row| self.address_list.?.remove(row.box.as(gtk.Widget));
        self.address_rows.clearRetainingCapacity();
    }
    fn addAddress(self:*Panel,address:AddressFields) void {
        self.address_rows.ensureUnusedCapacity(self.allocator,1) catch return;
        const box=gtk.Box.new(.vertical,4);
        const line=gtk.Box.new(.horizontal,4);box.append(line.as(gtk.Widget));
        const host=gtk.Entry.new();host.setPlaceholderText("Host or IP");host.as(gtk.Widget).setHexpand(1);
        const port=gtk.Entry.new();port.setPlaceholderText("Port");port.as(gtk.Editable).setWidthChars(5);
        for ([_]*gtk.Entry{host,port},[_][:0]const u8{"Host or IP","Port"}) |entry_widget,title| {
            const column=gtk.Box.new(.vertical,3);const label=gtk.Label.new(title);label.setXalign(0);column.append(label.as(gtk.Widget));
            column.append(entry_widget.as(gtk.Widget));line.append(column.as(gtk.Widget));entry_widget.as(gtk.Widget).setTooltipText(title);
        }
        self.entry(host,address.host);self.entry(port,address.port);
        const options=gtk.Box.new(.horizontal,4);box.append(options.as(gtk.Widget));
        const jump = gtk.ComboBoxText.new();
        jump.as(gtk.Widget).setTooltipText("Route");
        options.append(jump.as(gtk.Widget));
        _ = gtk.ComboBox.signals.changed.connect(jump.as(gtk.ComboBox), *Panel, jumpChanged, self, .{});
        const lan=gtk.CheckButton.newWithLabel("Local network only");options.append(lan.as(gtk.Widget));lan.setActive(@intFromBool(address.lan_only));
        const up=gtk.Button.newFromIconName("go-up-symbolic");const down=gtk.Button.newFromIconName("go-down-symbolic");const remove=gtk.Button.newFromIconName("list-remove-symbolic");
        for([_]*gtk.Button{up,down,remove},[_][:0]const u8{"Move up","Move down","Remove address"}) |button,title| {
            options.append(button.as(gtk.Widget));button.as(gtk.Widget).setTooltipText(title);
            _=gtk.Button.signals.clicked.connect(button,*Panel,addressAction,self,.{});
        }
        for([_]*gtk.Entry{host,port}) |input| _=gtk.Editable.signals.changed.connect(input.as(gtk.Editable),*Panel,fieldChanged,self,.{});
        _=gtk.CheckButton.signals.toggled.connect(lan,*Panel,addressToggled,self,.{});
        self.address_rows.appendAssumeCapacity(.{.id=address.id,.host=host,.port=port,.lan=lan,.up=up,.down=down,.remove=remove,.box=box,.jump=jump});
        self.address_list.?.append(box.as(gtk.Widget));self.addressOrder();
    }
    fn addressOrder(self:*Panel) void {
        const ordered = self.strategy.?.as(gtk.ComboBox).getActive() == 1;
        for(self.address_rows.items,0..) |row,i|{
            row.up.as(gtk.Widget).setVisible(@intFromBool(ordered));row.down.as(gtk.Widget).setVisible(@intFromBool(ordered));
            row.up.as(gtk.Widget).setSensitive(@intFromBool(i!=0)); row.down.as(gtk.Widget).setSensitive(@intFromBool(i+1<self.address_rows.items.len));
        }
    }
    fn addAddressClicked(_: *gtk.Button,self:*Panel) callconv(.c) void {
        self.sshField("add",0,"");
        if(self.address_rows.items.len>0) _=self.address_rows.getLast().host.as(gtk.Widget).grabFocus();
    }
    fn addressToggled(button:*gtk.CheckButton,self:*Panel) callconv(.c) void {
        if(self.filling_fields or !self.editing) return;
        for(self.address_rows.items) |row| if(button==row.lan){self.sshField("lan",row.id,if(button.getActive()!=0) "true" else "false");return;};
    }
    fn backendToggled(button: *gtk.CheckButton, self: *Panel) callconv(.c) void {
        if (!self.filling_fields and self.editing and button.getActive() != 0) {
            self.sshField("backend", 0, if (button == self.station_ssh_backend.?) "station_ssh" else "open_ssh");
        }
    }
    fn jumpChanged(combo: *gtk.ComboBox, self: *Panel) callconv(.c) void {
        if (self.filling_fields or !self.editing) return;
        const id = std.mem.span(combo.getActiveId()) orelse return;
        for (self.address_rows.items) |row| {
            if (row.jump.as(gtk.ComboBox) == combo) {
                self.sshField("jump_host", row.id, if (std.mem.eql(u8, id, "$direct")) "" else id);
                return;
            }
        }
    }
    fn addressAction(button:*gtk.Button,self:*Panel) callconv(.c) void {
        for(self.address_rows.items) |row| {
            const key:[]const u8=if(button==row.remove) "remove" else if(button==row.up) "up" else if(button==row.down) "down" else continue;
            self.sshField(key,row.id,"");return;
        }
    }
    fn strategyChanged(combo: *gtk.ComboBox, self: *Panel) callconv(.c) void {
        if (self.filling_fields or !self.editing) return;
        const id = std.mem.span(combo.getActiveId()) orelse return;
        self.sshField("strategy", 0, id);
    }
    fn dnsChanged(combo:*gtk.ComboBox,self:*Panel) callconv(.c) void {
        if(self.filling_fields or !self.editing) return;
        const i=combo.getActive();if(i<0 or i>=dns_choices.len)return;
        const pair=dns_choices[@intCast(i)];
        const value=std.mem.join(self.allocator,",",pair[0..@as(usize,if(pair[1].len==0) 1 else 2)]) catch return;
        defer self.allocator.free(value);self.sshField("dns",0,value);
    }
    fn routeToggled(button:*gtk.CheckButton,self:*Panel) callconv(.c) void {
        if(self.filling_fields or !self.editing)return;
        self.sshField("mode",0,if(button.getActive()!=0) "direct" else "alias");
        self.renderAliases();
    }
    fn captureDraft(self:*Panel) void {
        const draft = (self.draft orelse return).value;
        if (self.polar) {
            const selected = self.machine.?.getSelected();
            const machine = if (selected == 0) "local" else if (selected <= draft.machines.len) draft.machines[selected - 1].id else return;
            self.draftInteraction(.{ .save_polar = .{ .id = get(self.id.?), .display_name = get(self.name.?), .execution_target_id = machine,
                .socket_path = get(self.socket.?), .expected_node_id = get(self.node.?),
                .expected_peer_uid = if (selected == 0 and self.index != null) draft.polar_instances[self.index.?].expected_peer_uid else null } });
        }
    }
    pub fn prepareHostNavigation(context: ?*anyopaque) bool {
        const self: *Panel = @ptrCast(@alignCast(context orelse return false));
        if (self.pending or self.leave_dialog != null) return false;
        return true;
    }

    pub fn hostRemoveButton(self: *Panel) ?*gtk.Button {
        if (!self.host_page or get(self.id.?).len == 0) return null;
        const button = gtk.Button.newWithLabel("Remove host…");
        button.as(gtk.Widget).addCssClass("destructive-action");
        button.as(gtk.Widget).setHalign(.start);
        button.as(gtk.Widget).setMarginStart(18);
        button.as(gtk.Widget).setMarginBottom(12);
        _ = gtk.Button.signals.clicked.connect(button, *Panel, confirmHostRemoval, self, .{});
        return button;
    }

    fn confirmHostRemoval(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.pending or self.leave_dialog != null) return;
        const title = std.fmt.allocPrintSentinel(self.allocator, "Remove {s}?", .{get(self.name.?)}, 0) catch return;
        defer self.allocator.free(title);
        const dialog = adw.MessageDialog.new(auxiliary.contentParent(self.app, self.content.?.as(gtk.Widget)), title,
            "Connections in use cannot be removed. Running sessions remain active.");
        dialog.addResponse("cancel", "Cancel");
        dialog.addResponse("remove", "Remove");
        dialog.setResponseAppearance("remove", .destructive);
        dialog.setDefaultResponse("cancel");
        dialog.setCloseResponse("cancel");
        _ = adw.MessageDialog.signals.response.connect(dialog, *Panel, hostRemoveResponse, self, .{});
        self.leave_dialog = dialog;
        dialog.as(gtk.Window).present();
    }

    fn replaceServerKey(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.interact(.{ .type = "replace_server_fingerprint" });
    }

    fn confirmServerKey(self: *Panel, effect: anytype) void {
        const token = effect.token orelse return;
        const title = self.allocator.dupeSentinel(u8, effect.title orelse return, 0) catch return;
        defer self.allocator.free(title);
        const body = self.allocator.dupeSentinel(u8, effect.detail orelse return, 0) catch return;
        defer self.allocator.free(body);
        const fingerprint = self.allocator.dupeSentinel(u8, effect.fingerprint orelse return, 0) catch return;
        defer self.allocator.free(fingerprint);
        const accept = self.allocator.dupeSentinel(u8, effect.accept_label orelse return, 0) catch return;
        defer self.allocator.free(accept);
        const dialog = adw.MessageDialog.new(auxiliary.contentParent(self.app, self.content.?.as(gtk.Widget)), title, body);
        const extra = gtk.Box.new(.vertical, 8);
        const label = gtk.Label.new(fingerprint);
        label.setSelectable(1);
        label.setWrap(1);
        label.setWrapMode(.char);
        label.as(gtk.Widget).addCssClass("monospace");
        extra.append(label.as(gtk.Widget));
        const copy_button = gtk.Button.newWithLabel("Copy");
        self.showCopy(copy_button, fingerprint);
        _ = gtk.Button.signals.clicked.connect(copy_button, *Panel, copyPublicKey, self, .{});
        extra.append(copy_button.as(gtk.Widget));
        const hint = gtk.Label.new("Verify the fingerprint with your administrator. Cancel if you cannot verify this server.");
        hint.setWrap(1);
        extra.append(hint.as(gtk.Widget));
        dialog.setExtraChild(extra.as(gtk.Widget));
        dialog.addResponse("cancel", "Cancel");
        dialog.addResponse("accept", accept);
        dialog.setResponseAppearance("accept", .suggested);
        dialog.setDefaultResponse("cancel");
        dialog.setCloseResponse("cancel");
        self.trust_dialog = dialog;
        self.trust_token = token;
        _ = adw.MessageDialog.signals.response.connect(dialog, *Panel, trustResponse, self, .{});
        dialog.as(gtk.Window).present();
    }

    fn trustResponse(dialog: *adw.MessageDialog, response: [*:0]const u8, self: *Panel) callconv(.c) void {
        if (self.trust_dialog != dialog) return;
        const accept = std.mem.eql(u8, std.mem.span(response), "accept");
        self.trust_dialog = null;
        dialog.as(gtk.Window).destroy();
        self.interact(.{ .type = "decide_ssh_host_key", .token = self.trust_token, .accept = accept });
    }

    fn hostRemoveResponse(dialog: *adw.MessageDialog, response: [*:0]const u8, self: *Panel) callconv(.c) void {
        self.leave_dialog = null;
        dialog.as(gtk.Window).destroy();
        if (!std.mem.eql(u8, std.mem.span(response), "remove")) return;
        self.confirming_remove = true;
        self.submit(.{ .remove_machine = get(self.id.?) });
    }

    fn removeClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.pending) return;
        const id = get(self.id.?);
        if (id.len == 0) return;
        if (!self.confirming_remove) { self.confirming_remove = true; self.remove.?.setLabel("Confirm remove"); self.text(self.status.?, "Remove this connection? Active references will be checked; running Sessions are not terminated."); return; }
        self.submit(if (self.polar) .{ .remove_polar = id } else .{ .remove_machine = id });
    }
    pub fn openCodexFor(self: *Panel, target_id: []const u8) void {
        if (self.editing or self.pending) return;
        const latest = self.latest orelse return;
        self.selected_machine = null;
        for (latest.value.machines, 0..) |machine, index| {
            if (std.mem.eql(u8, machine.id, target_id)) { self.selected_machine = index; break; }
        }
        self.renderList();
        codexClicked(self.codex_tab.?, self);
    }
    pub fn selectedMachineId(self: *Panel) []const u8 {
        const value = (self.latest orelse return "local").value;
        if (self.selected_machine) |i| { if (i < value.machines.len) return value.machines[i].id; }
        return "local";
    }
    fn renderLiveStatus(self: *Panel) void {
        const line = self.live_status orelse return;
        line.as(gtk.Widget).setVisible(0);
        if (self.connect_host) |button| button.as(gtk.Widget).setVisible(0);
        if (self.host_page) {
            const target = self.selectedMachineId();
            const connected = for ((self.latest orelse return).value.machine_statuses) |status| {
                if (std.mem.eql(u8, status.id, target)) {
                    self.connect_host.?.setLabel(if (status.waiting_for_key) "Unlock and connect" else if (std.mem.eql(u8, status.connection.status, "offline")) "Reconnect" else "Connect");
                    break std.mem.eql(u8, status.connection.status, "connected");
                }
            } else false;
            self.connect_host.?.as(gtk.Widget).setVisible(@intFromBool(self.selected_machine != null and !connected));
            self.updateHostFeedback();
            return;
        }
        if (self.polar or self.codex_page or self.selected_machine == null or self.edit_ssh) return;
        const target = self.selectedMachineId();
        for ((self.latest orelse return).value.machine_statuses) |status| {
            if (!std.mem.eql(u8, status.id, target)) continue;
            if(!self.editing) if(self.originalRoute()) |profile| {
                if(self.addressDetails(profile)) |details| {defer self.allocator.free(details);self.text(self.detail.?,details);} else |_| {}
            };
            if (status.negotiated_algorithms) |algorithms| {
                const summary = std.fmt.allocPrint(self.allocator, "{s}\n{s}", .{ status.connection.accessibility_label, algorithms }) catch return;
                defer self.allocator.free(summary);
                self.text(line, summary);
            } else {
                self.text(line, status.connection.accessibility_label);
            }
            line.as(gtk.Widget).setVisible(1);
            break;
        }
    }
    fn renderMode(self: *Panel) void {
        self.renderLiveStatus();
        self.normal_content.?.as(gtk.Widget).setVisible(@intFromBool(!self.codex_page));
        self.normal_buttons.?.as(gtk.Widget).setVisible(@intFromBool(!self.codex_page));
        if(self.codex_view)|page|{page.root.as(gtk.Widget).setVisible(@intFromBool(self.codex_page));page.footer.as(gtk.Widget).setVisible(@intFromBool(self.codex_page));}
        self.form.?.as(gtk.Widget).setVisible(@intFromBool(self.editing));
        self.name_group.?.as(gtk.Widget).setVisible(@intFromBool(self.polar));
        self.detail.?.as(gtk.Widget).setVisible(@intFromBool(!self.host_page and !self.editing));
        self.machine_fields.?.as(gtk.Widget).setVisible(@intFromBool(!self.polar));
        self.polar_fields.?.as(gtk.Widget).setVisible(@intFromBool(self.polar));
        self.save.?.as(gtk.Widget).setVisible(@intFromBool(self.editing));
        self.cancel_button.?.as(gtk.Widget).setVisible(@intFromBool(self.editing));
        self.edit_button.?.as(gtk.Widget).setVisible(@intFromBool(!self.editing and self.index != null));
        self.placeConnectionTest();
        self.check_button.?.as(gtk.Widget).setVisible(@intFromBool(if (self.editing) !self.polar else self.index != null));
        self.auto_connect.?.as(gtk.Widget).setVisible(@intFromBool(self.settings_ssh_editor));
        self.more.?.as(gtk.Widget).setVisible(@intFromBool(!self.host_page and !self.edit_ssh and get(self.id.?).len != 0));
        self.remove.?.as(gtk.Widget).setSensitive(@intFromBool(!self.pending and get(self.id.?).len != 0));
        self.instances.?.as(gtk.Widget).setVisible(@intFromBool(self.polar_page and !self.editing and !self.sidebar_leaf));
        self.add_polar_button.?.as(gtk.Widget).setVisible(@intFromBool(self.polar_page and !self.editing and !self.sidebar_leaf));
        self.list.?.as(gtk.Widget).setSensitive(@intFromBool(!self.editing));
        self.search.?.as(gtk.Widget).setSensitive(@intFromBool(!self.editing));
        self.text(self.heading.?, if (self.editing and !self.polar) (if(self.index!=null) "SSH connection" else if(get(self.id.?).len!=0) "Add SSH" else "Add host") else if (self.selected_machine) |i| self.latest.?.value.machines[i].display_name else "Local · This computer");
        self.codex_tab.?.as(gtk.Widget).removeCssClass("suggested-action");
        self.connection_tab.?.as(gtk.Widget).removeCssClass("suggested-action");
        self.polar_tab.?.as(gtk.Widget).removeCssClass("suggested-action");
        (if(self.codex_page)self.codex_tab.? else if (self.polar_page) self.polar_tab.? else self.connection_tab.?).as(gtk.Widget).addCssClass("suggested-action");
        self.renderKeyPageVisibility();
    }

    fn placeConnectionTest(self: *Panel) void {
        const gobject = @import("gobject");
        const target = if (self.settings_ssh_editor and self.editing and !self.polar) self.ssh_test_row.? else self.footer_test_row.?;
        const button = self.check_button.?.as(gtk.Widget);
        const parent = button.getParent() orelse return;
        if (parent == target.as(gtk.Widget)) return;
        _ = button.as(gobject.Object).ref();
        defer button.as(gobject.Object).unref();
        gobject.ext.cast(gtk.Box, parent).?.remove(button);
        target.append(button);
    }

    fn renderKeyPageVisibility(self: *Panel) void {
        const visible = self.editing and !self.codex_page and self.key_page != .host;
        self.key_root.?.as(gtk.Widget).setVisible(@intFromBool(visible));
        self.content_scroll.?.as(gtk.Widget).setVisible(@intFromBool(!visible));
        self.heading.?.as(gtk.Widget).setVisible(@intFromBool(!visible and !self.settings_ssh_editor and !self.host_page));
        self.normal_buttons.?.as(gtk.Widget).setVisible(@intFromBool(!visible and !self.codex_page and !self.host_page));
        self.status.?.as(gtk.Widget).setVisible(@intFromBool(!visible));
        self.updateHostFeedback();
    }
    fn rowClicked(_: *gtk.Button, row: *Row) callconv(.c) void {
        const self = row.owner;
        if (self.pending or self.editing) return;
        self.codex_page=false;
        if (!row.polar) { self.selected_machine = row.index; self.polar_page = false; }
        const polar = row.polar; const index = row.index;
        self.select(polar, index);
        self.renderList();
    }
    fn localClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.editing or self.pending) return;
        self.codex_page=false; self.selected_machine = null; self.polar_page = false; self.select(false, null); self.renderList();
    }
    fn connectionTab(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.editing or self.pending) return;
        self.codex_page = false; self.polar_page = false; self.select(false, self.selected_machine);
    }
    fn polarTab(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.editing or self.pending) return;
        self.codex_page = false; self.polar_page = true; self.select(true, null); self.renderList();
    }
    fn editClicked(_: *gtk.Button, self: *Panel) callconv(.c) void { self.editing = true; self.beginInteraction(); self.renderMode(); }
    fn addMachine(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.pending or self.editing) return;
        self.codex_page=false; self.editing = true; self.polar_page = false; self.select(false, null);
        if (self.address_rows.items.len > 0) _ = self.address_rows.items[0].host.as(gtk.Widget).grabFocus();
        self.renderAliases();
    }
    fn addPolar(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.pending or self.editing) return;
        self.editing = true; self.select(true, null);
    }
    fn reloadClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.pending) return;
        if (self.settings_ssh_editor and !self.reload_saved) {
            requestClose(self);
            return;
        }
        if(self.editing and !self.codex_page)self.captureDraft();
        self.interact(.{ .type = "cancel" });
        if (!self.editing) { self.polar_page = false; self.renderList(); self.select(false, self.selected_machine); }
    }
    fn requestClose(context:?*anyopaque) void {
        const self:*Panel=@ptrCast(@alignCast(context orelse return));
        if(self.editing and !self.codex_page)self.captureDraft();
        self.interact(.{.type="close"});
    }
    fn beginInteraction(self: *Panel) void {
        const value = (self.draft orelse return).value;
        self.interact(.{ .type = "snapshot", .facts = value });
        if (self.polar) {
            const machine_id = self.selectedMachineId();
            const polar: model.PolarConnection = if (self.index) |index| value.polar_instances[index] else .{ .id = "", .display_name = "", .execution_target_id = machine_id, .socket_path = "", .expected_node_id = "" };
            self.interact(.{ .type = "edit", .change = .{ .type = "save_polar", .polar = polar } });
        } else {
            if (self.ssh_read) |read| read(self.context, 0, .{.type="list_ssh_aliases"});
            const machine: model.MachineConnection = if (self.index) |index| value.machines[index] else .{ .id = get(self.id.?), .display_name = get(self.name.?), .destination = "" };
            self.interact(.{ .type = "edit", .change = .{ .type = "save_machine", .machine = machine } });
        }
    }
    fn draftInteraction(self: *Panel, change: intent.ConnectionChange) void {
        switch (change) {
            .save_machine => |m| self.interact(.{ .type = "draft", .change = .{ .type = "save_machine", .machine = m } }),
            .save_polar => |p| self.interact(.{ .type = "draft", .change = .{ .type = "save_polar", .polar = p } }),
            else => return,
        }
    }
    fn interact(self: *Panel, input: anytype) void {
        const bytes = std.json.Stringify.valueAlloc(self.allocator, input, .{}) catch return;
        defer self.allocator.free(bytes);
        self.interactBytes(bytes);
    }
    fn interactBytes(self:*Panel,bytes:[]const u8) void {
        const engine=self.engine orelse return;
        const response = c.polar_station_connections_dispatch(engine, bytes.ptr, bytes.len) orelse return;
        defer c.polar_station_desktop_string_free(response);
        const Change = struct { type: []const u8, host: ?model.NamedHost = null, machine: ?model.MachineConnection = null, polar: ?model.PolarConnection = null };
        const Effect = struct { identity: ?model.DeviceKey = null, title: ?[]const u8 = null, detail: ?[]const u8 = null, fingerprint: ?[]const u8 = null, accept_label: ?[]const u8 = null, previous: ?model.PreviousSshKey = null, key: ?intent.HardwareKeyRequest = null, trust_only: bool = false, phase:?[]const u8=null, source:?[]const u8=null, destination:?[]const u8=null, status: ?@import("tool_setup_surface.zig").Status = null, replace_setup_id: ?[]const u8 = null, setup: ?@import("tool_setup_surface.zig").Launch = null, setup_id: ?[]const u8 = null, machine: ?model.MachineConnection = null, request: std.json.Value = .null, bundle: std.json.Value = .null, type: []const u8, token: ?u64 = null, confirmation: ?std.json.Value = null, expected_revision: std.json.Value = .null, settings: ?codex_wire.Settings = null, change: ?Change = null };
        const Add = struct {
            hardware_form: ?HardwareKeyFormView = null, waiting_hosts: []const []const u8 = &.{}, can_release_card: bool = false,
            device_keys_supported:bool, can_edit_key:bool, keys:[]const KeyChoice, selected_key:?model.DeviceKey=null,
            can_save_name_only: bool, login_pending: bool, login_pane: ?[]const u8 = null, label: []const u8,
            source_label: []const u8, selected_source: ?[]const u8 = null, source_groups: []const []const KeySourceOption,
            key_label: []const u8, enabled: bool, verified: bool, offer_key_install: bool, offer_interactive_login: bool,
            confirm_server_identity: bool, existing_host: ?[]const u8 = null,
            saved_server_key: ?[]const u8 = null, test_enabled: bool = true, test_label: []const u8 = "Test connection", test_status: ?[]const u8 = null,
            offer_replacement_install: bool = false, authorization_pending: bool = false, authorization_status: ?[]const u8 = null,
            previous_key: ?model.PreviousSshKey = null, removal_confirmation: ?model.PreviousSshKey = null,
            configuration_keys: []const SshPublicKey = &.{}, bound_public_key: ?[]const u8 = null,
            key_page: KeyPage, key_back_label: []const u8, can_confirm_key: bool, picker_can_recheck: bool, can_restore_handle: bool, can_save_handle: bool,
            picker_status: ?[]const u8 = null, key_candidate: ?[]const u8 = null,
            bound_key_description: ?SshPublicKey = null, tested_public_key: ?[]const u8 = null,
        };
        const View = struct { ssh_form:?SshForm=null, ssh_add: ?Add = null, dirty:bool, revision_changed:bool, field_problem:? [2][]const u8 = null, codex_settings: ?codex_wire.Settings = null, codex_draft: ?codex_wire.Endpoint = null, pending: bool, editing: bool, confirm_discard: bool, message: ?[]const u8 = null, confirmation: []const u8, save_label: []const u8, discard_label: []const u8, keep_label: []const u8 };
        const Output = struct { view: ?View = null, effects: []const Effect = &.{}, @"error": ?[]const u8 = null };
        const parsed = std.json.parseFromSlice(Output, self.allocator, std.mem.span(response), .{ .ignore_unknown_fields = true }) catch return;
        defer parsed.deinit();
        if (parsed.value.@"error") |message| { if (self.status) |status| self.text(status, message); if(self.host_transfer)|review|review.problem(message); return; }
        const view = parsed.value.view orelse return;
        const previous_key_page = self.key_page;
        self.key_page = if (view.ssh_add) |add| add.key_page else .host;
        // Snapshot arrival never mutates native input widgets or their IME selection.
        self.editing = view.editing;
        self.edit_dirty = view.dirty;
        self.pending=view.pending;
        if(view.ssh_form) |form| self.renderSshForm(form);
        self.reload_saved = view.revision_changed;
        if (self.cancel_button) |cancel| cancel.setLabel(if (self.reload_saved) "Reload saved…" else "Cancel");
        if (view.revision_changed and self.status!=null) self.text(self.status.?,"The saved configuration changed. Your edits are still here.");
        if (view.ssh_add) |add| {
            if (self.auth) |auth| auth.as(gtk.Widget).setVisible(@intFromBool(add.device_keys_supported));
            self.renderKeySourceMenu(add.source_groups, add.selected_source);
            if (self.source_menu) |menu| {
                const z = self.allocator.dupeSentinel(u8, add.source_label, 0) catch return;
                defer self.allocator.free(z);
                menu.setLabel(z);
            }
            if (self.identity_label) |label| {
                if (add.bound_key_description) |description| {
                    const value = std.fmt.allocPrint(self.allocator, "{s}\n{s} · {s}", .{ add.key_label, add.source_label, description.algorithm }) catch return;
                    defer self.allocator.free(value);
                    self.text(label, value);
                } else self.text(label, add.key_label);
                label.as(gtk.Widget).setTooltipText(label.getText());
            }
            if (self.create_key) |button| button.as(gtk.Widget).setSensitive(@intFromBool(add.can_edit_key));
            if (add.hardware_form) |hardware| {
                self.renderHardwareKeyForm(hardware, previous_key_page != .create);
            }
            const piv = if (add.selected_key) |key| std.mem.eql(u8, key.source, "piv") else false;
            if (self.lock_card) |button| button.as(gtk.Widget).setVisible(@intFromBool(add.can_release_card));
            if (self.unlock_hosts) |button| button.as(gtk.Widget).setVisible(@intFromBool(add.waiting_hosts.len > 0 and add.selected_key != null));
            if (self.unlock_policy) |policy| {
                const private_key = if (add.selected_key) |key| piv or std.mem.eql(u8, key.source, "station_private") or std.mem.eql(u8, key.source, "password_fido2") else false;
                policy.as(gtk.Widget).setVisible(@intFromBool(!self.settings_ssh_editor and !private_key));
                policy.as(gtk.Widget).setSensitive(@intFromBool(add.selected_key != null));
                if (add.selected_key) |key| {
                    const json = std.json.Stringify.valueAlloc(self.allocator, key, .{}) catch return;
                    defer self.allocator.free(json);
                    const z = self.allocator.dupeSentinel(u8, json, 0) catch return;
                    defer self.allocator.free(z);
                    if (self.lock_card) |button| button.as(gtk.Widget).setName(z);
                    policy.as(gtk.Widget).setName(z);
                    self.updating_key = true;
                    policy.setActive(@intFromBool(key.wait_for_unlock));
                    self.updating_key = false;
                    if (self.unlock_hosts) |button| {
                        button.as(gtk.Widget).setName(z);
                        const names = std.mem.join(self.allocator, ", ", add.waiting_hosts) catch return;
                        defer self.allocator.free(names);
                        const label = std.fmt.allocPrintSentinel(self.allocator, "Connect waiting hosts · {s}", .{names}, 0) catch return;
                        defer self.allocator.free(label);
                        button.setLabel(label);
                        @import("form_controls.zig").wrapCaption(button.getChild());
                        button.as(gtk.Widget).setTooltipText(label);
                    }
                }
            }
            if (add.key_page == .choose) self.showDeviceKeys(add.keys, add.configuration_keys, add.key_candidate);
        }
        if (self.key_picker) |picker| {
            const choosing = self.key_page == .choose;
            const creating = self.key_page == .create;
            self.text(self.key_title.?, if (creating) "Create key" else "Choose key");
            self.create_from_picker.?.as(gtk.Widget).setVisible(@intFromBool(choosing));
            picker.page.as(gtk.Widget).setVisible(@intFromBool(choosing));
            picker.footer.as(gtk.Widget).setVisible(@intFromBool(choosing));
            self.hardware_form.?.page.as(gtk.Widget).setVisible(@intFromBool(creating));
            self.hardware_form.?.footer.as(gtk.Widget).setVisible(@intFromBool(creating));
            if (view.ssh_add) |add| {
                self.key_back.?.as(gtk.Widget).setName(if (creating) "close_hardware_key_form" else "close_ssh_configuration");
                const back_label = self.allocator.dupeSentinel(u8, add.key_back_label, 0) catch return;
                defer self.allocator.free(back_label);
                self.key_back.?.setLabel(back_label);
                picker.open.as(gtk.Widget).setSensitive(@intFromBool(add.can_edit_key));
                if (choosing) {
                    const current = std.fmt.allocPrint(self.allocator, "Current key · {s}", .{add.key_label}) catch return;
                    defer self.allocator.free(current);
                    self.text(picker.current, current);
                    picker.automatic_hint.as(gtk.Widget).setVisible(@intFromBool(add.selected_source == null));
                    picker.restore_handle.as(gtk.Widget).setVisible(@intFromBool(add.can_restore_handle));
                    picker.save_handle.as(gtk.Widget).setVisible(@intFromBool(add.can_save_handle));
                    picker.recheck.as(gtk.Widget).setVisible(@intFromBool(add.picker_can_recheck));
                    picker.confirm.as(gtk.Widget).setSensitive(@intFromBool(add.can_confirm_key));
                    picker.confirm.setLabel(if (add.selected_source == null) "Use configuration" else "Use selected key");
                    self.showFeedback(picker.status, add.picker_status);
                }
                self.renderKeyPageVisibility();
                if (previous_key_page != self.key_page) {
                    const focus = switch (self.key_page) {
                        .host => (if (self.host_key_focus == .create) self.create_key.? else picker.open).as(gtk.Widget),
                        .create => self.hardware_form.?.name.as(gtk.Widget),
                        .choose => if (previous_key_page == .create) self.create_from_picker.?.as(gtk.Widget) else self.source_menu.?.as(gtk.Widget),
                    };
                    _ = focus.grabFocus();
                }
            } else self.renderKeyPageVisibility();
        }
        if(self.save_name_only) |button| {
            button.as(gtk.Widget).setVisible(@intFromBool(view.ssh_add!=null and get(self.id.?).len==0));
            button.as(gtk.Widget).setSensitive(@intFromBool(if(view.ssh_add) |add| add.can_save_name_only else false));
        }
        self.ssh_verified = if (view.ssh_add) |add| add.verified else false;
        self.recover_with_key=if(view.ssh_add) |add| add.offer_key_install else false;
        if (self.save) |save| {
            const label = self.allocator.dupeSentinel(u8, if (view.ssh_add) |add| add.label else "Save changes", 0) catch return;
            defer self.allocator.free(label);
            save.setLabel(label);
            @import("form_controls.zig").wrapCaption(save.getChild());
            save.as(gtk.Widget).setSensitive(@intFromBool(if (view.ssh_add) |add| add.enabled else view.dirty and view.field_problem==null and !view.pending));
        }
        if (view.ssh_add) |add| {
            if (self.advanced_key) |advanced| advanced.as(gtk.Widget).setVisible(@intFromBool(add.saved_server_key == null));
            if (self.saved_server_key) |label| self.showFeedback(label, add.saved_server_key);
            if (self.replace_server_key) |button| {
                button.as(gtk.Widget).setVisible(@intFromBool(add.saved_server_key != null));
                button.as(gtk.Widget).setSensitive(@intFromBool(add.test_enabled));
            }
        }
        if (self.check_button) |button| {
            const label = self.allocator.dupeSentinel(u8, if (view.ssh_add) |add| add.test_label else "Test connection", 0) catch return;
            defer self.allocator.free(label);
            button.setLabel(label);
            @import("form_controls.zig").wrapCaption(button.getChild());
            button.as(gtk.Widget).setSensitive(@intFromBool(if (view.ssh_add) |add| add.test_enabled else !self.checking));
        }
        if (self.ssh_authorization) |controls| {
            const pending = if (view.ssh_add) |add| add.authorization_pending else false;
            const confirmation = if (view.ssh_add) |add| add.removal_confirmation else null;
            const fingerprint = if (view.ssh_add) |add| (if (add.selected_key) |key| key.fingerprint else null) else null;
            const description = if (view.ssh_add) |add| add.bound_key_description else null;
            if (description) |key| {
                const details = std.fmt.allocPrint(self.allocator, "{s}\n{s}", .{ key.algorithm, key.fingerprint }) catch return;
                defer self.allocator.free(details);
                self.showFeedback(controls.key_fingerprint, details);
            } else self.showFeedback(controls.key_fingerprint, fingerprint);
            self.showCopy(controls.copy_fingerprint, fingerprint);
            self.showCopy(controls.copy_public_key, if (view.ssh_add) |add| add.bound_public_key else null);
            controls.install.as(gtk.Widget).setVisible(@intFromBool(if (view.ssh_add) |add| add.offer_replacement_install else false));
            controls.open_remove.as(gtk.Widget).setVisible(@intFromBool(if (view.ssh_add) |add| add.previous_key != null and confirmation == null else false));
            controls.keep.as(gtk.Widget).setVisible(@intFromBool(confirmation != null and !pending));
            controls.remove.as(gtk.Widget).setVisible(@intFromBool(confirmation != null and !pending));
            if (confirmation) |previous| {
                const prompt = std.fmt.allocPrint(self.allocator, "Remove the old public key from {s}?\n{s}\nOther devices using this key will lose access to this account.", .{ previous.destination, previous.fingerprint }) catch return;
                defer self.allocator.free(prompt);
                self.showFeedback(controls.confirm, prompt);
            } else self.showFeedback(controls.confirm, null);
            self.showFeedback(controls.status, if (view.ssh_add) |add| add.authorization_status else null);
            self.showFeedback(controls.test_status, if (view.ssh_add) |add| add.test_status else null);
            self.showFeedback(controls.tested_public_key, if (view.ssh_add) |add| add.tested_public_key else null);
        }

        const login_available = if (view.ssh_add) |add| add.offer_interactive_login or add.offer_key_install or add.login_pending else false;
        const login_pending = if (view.ssh_add) |add| add.login_pending else false;
        if (self.ssh_login) |btn| {
            btn.setLabel(if(login_pending) "Show setup pane" else if (self.recover_with_key) "Sign in & install public key" else if (view.ssh_add != null and view.ssh_add.?.confirm_server_identity) "Confirm server fingerprint" else "Open SSH terminal");
            btn.as(gtk.Widget).setVisible(@intFromBool(login_available));
            btn.as(gtk.Widget).setSensitive(@intFromBool(if (view.ssh_add) |add| !add.authorization_pending and (!login_pending or add.login_pane != null) else false));
        }
        if (self.login_address) |picker| {
            const show = login_available and !login_pending and self.address_rows.items.len > 1 and (self.latest orelse return).value.ssh_address_lists;
            if (show and picker.as(gtk.Widget).getVisible() == 0) {
                picker.removeAll();
                for (self.address_rows.items) |row| {
                    const label = std.fmt.allocPrintSentinel(self.allocator, "{s}:{s}", .{get(row.host), get(row.port)}, 0) catch return;
                    defer self.allocator.free(label);
                    picker.appendText(label);
                }
                picker.as(gtk.ComboBox).setActive(0);
            }
            picker.as(gtk.Widget).setVisible(@intFromBool(show));
        }
        if (self.existing_host) |btn| {
            const id = if (view.ssh_add) |add| add.existing_host else null;
            btn.as(gtk.Widget).setVisible(@intFromBool(id != null));
            if (id) |value| {
                const z = self.allocator.dupeSentinel(u8, value, 0) catch return; defer self.allocator.free(z);
                btn.as(gtk.Widget).setName(z);
            }
        }
        if(self.alias_list) |list| list.as(gtk.Widget).setVisible(@intFromBool(
            view.ssh_add != null and !self.ssh_verified and self.ssh_config.?.getActive() != 0
                and self.open_ssh_backend.?.getActive() != 0));

        inline for (.{"addresses","dns","managed_host_key","username"},0..) |key,i| {
            if(self.route_errors[i]) |label| {
                const show=if(view.field_problem) |problem| std.mem.eql(u8,problem[0],key) else false;
                if(show) self.text(label,view.field_problem.?[1]);
                label.as(gtk.Widget).setVisible(@intFromBool(show));
            }
        }
        if(self.codex_view)|page|page.update(view.codex_settings,view.codex_draft,view.pending or self.codex_request!=null);
        if(self.codex_page)self.renderMode();
        if (view.message) |message| { if (self.status) |status| self.text(status, message); }
        const inline_confirmation = self.settings_ssh_editor and view.confirm_discard;
        if (self.ssh_confirmation) |confirmation| {
            const already_visible = confirmation.root.as(gtk.Widget).getVisible() != 0;
            confirmation.root.as(gtk.Widget).setVisible(@intFromBool(inline_confirmation));
            self.normal_content.?.as(gtk.Widget).setSensitive(@intFromBool(!inline_confirmation));
            self.normal_buttons.?.as(gtk.Widget).setSensitive(@intFromBool(!inline_confirmation));
            if (inline_confirmation) {
                self.text(confirmation.title, view.confirmation);
                const save_label = self.allocator.dupeSentinel(u8, view.save_label, 0) catch return;
                defer self.allocator.free(save_label);
                const discard_label = self.allocator.dupeSentinel(u8, view.discard_label, 0) catch return;
                defer self.allocator.free(discard_label);
                const keep_label = self.allocator.dupeSentinel(u8, view.keep_label, 0) catch return;
                defer self.allocator.free(keep_label);
                confirmation.save.setLabel(save_label);
                confirmation.discard.setLabel(discard_label);
                confirmation.keep.setLabel(keep_label);
                confirmation.save.as(gtk.Widget).setVisible(@intFromBool(
                    view.field_problem == null and (if (view.ssh_add) |add| add.enabled else true),
                ));
                if (!already_visible) _ = confirmation.keep.as(gtk.Widget).grabFocus();
            }
        }
        if (view.confirm_discard and !inline_confirmation and self.leave_dialog == null and self.leave_response_source == 0 and self.content != null) {
            const title = self.allocator.dupeSentinel(u8, view.confirmation, 0) catch return; defer self.allocator.free(title);
            const dialog = adw.MessageDialog.new(auxiliary.contentParent(self.app,self.content.?.as(gtk.Widget)), title, null);
            const ids = [_][:0]const u8{ "save", "discard", "keep_editing" };
            for (ids, [_][]const u8{view.save_label, view.discard_label, view.keep_label}) |id, label| {
                if (std.mem.eql(u8, id, "save") and (view.field_problem != null or (if (view.ssh_add) |add| !add.enabled else false))) continue;
                const z = self.allocator.dupeSentinel(u8, label, 0) catch return;
                defer self.allocator.free(z);
                dialog.addResponse(id, z);
            }
            dialog.setResponseAppearance("discard", .destructive);
            dialog.setDefaultResponse("keep_editing"); dialog.setCloseResponse("keep_editing");
            _ = adw.MessageDialog.signals.response.connect(dialog, *Panel, leaveResponse, self, .{});
            self.leave_dialog = dialog; dialog.as(gtk.Window).present();
        }
        if(self.host_transfer)|review|{
            const raw=std.json.parseFromSlice(std.json.Value,self.allocator,std.mem.span(response),.{}) catch return;defer raw.deinit();
            if(raw.value==.object)if(raw.value.object.get("view"))|view_value|review.update(view_value);
        }
        for (parsed.value.effects) |effect| {
            if (std.mem.eql(u8, effect.type, "saved_host")) {
                const saved = effect.machine orelse continue;
                self.entry(self.id.?, saved.id);
                self.result(null);
                continue;
            }
            if (std.mem.eql(u8,effect.type,"note_ssh_setup")) {
                if (self.ssh_read) |read| read(self.context, std.math.maxInt(u64)-2, .{.type="note_ssh_setup",.setup_id=effect.setup_id,.phase=effect.phase});
            }
            if (std.mem.eql(u8,effect.type,"setup_result")) {
                @import("main.zig").toolSetupResult(self.controller_id,effect.status orelse continue);
            } else if (std.mem.eql(u8,effect.type,"launch_setup")) {
                @import("main.zig").launchToolSetup(.{.controller_id=self.controller_id,.token=effect.token orelse continue,.kind=.connections},effect.setup orelse continue,effect.replace_setup_id);
            }
            if (std.mem.eql(u8,effect.type,"focus_setup")) {
                @import("main.zig").focusToolSetup(self.controller_id,effect.setup_id orelse continue);
            }
            const list_keys = std.mem.eql(u8,effect.type,"list_keys");
            if (list_keys or std.mem.eql(u8,effect.type,"save_fido_handle") or std.mem.eql(u8,effect.type,"restore_fido_handle")) {
                const token=effect.token orelse continue;
                if(self.ssh_read) |read| read(self.context,token | (@as(u64,1)<<62),.{.type=if (list_keys) "list_ssh_keys" else effect.type,.identity=effect.identity,.source=effect.source,.destination=effect.destination})
                else self.interact(.{.type="keys_result",.token=token,.@"error"="The Host cannot list public keys."});
            }
            const create_private = std.mem.eql(u8, effect.type, "create_private_key");
            if (create_private or std.mem.eql(u8, effect.type, "read_created_hardware_key")) {
                const token = effect.token orelse continue;
                const action: []const u8 = if (create_private) "prepare_hardware_key" else effect.type;
                if (self.ssh_read) |read| read(self.context, token | (@as(u64,1)<<62), .{ .type = action, .key = effect.key })
                else self.interact(.{ .type = "keys_result", .token = token, .@"error" = "The Host cannot read the created key." });
            }
            if (std.mem.eql(u8,effect.type,"prepare_hardware_key")) {
                const token=effect.token orelse continue;
                if(self.ssh_read) |read| read(self.context,token | (@as(u64,1)<<63),.{.type="prepare_hardware_key",.key=effect.key})
                else self.interact(.{.type="ssh_login_prepared",.token=token,.@"error"="The Host cannot open local hardware key setup."});
            }
            if (std.mem.eql(u8, effect.type, "list_hardware_key_types")) {
                const token = effect.token orelse continue;
                if (self.ssh_read) |read| read(self.context, token | hardware_types_reply, .{ .type = "list_hardware_key_types", .source = effect.source })
                else self.interact(.{ .type = "hardware_key_types_result", .token = token, .@"error" = "The Host cannot read hardware key types." });
            }
            if (std.mem.eql(u8,effect.type,"prepare_ssh_login")) {
                const machine = effect.machine orelse continue;
                const token = effect.token orelse continue;
                if (self.ssh_read) |read| read(self.context,token | (@as(u64,1)<<63),.{.type="prepare_ssh_login",.destination=machine.destination,.route_profile=machine.route_profile,.identity=machine.identity,.trust_only=if(effect.trust_only) true else null})
                else self.interact(.{.type="ssh_login_prepared",.token=token,.@"error"="The Host cannot prepare SSH login."});
            }
            if (std.mem.eql(u8, effect.type, "install_replacement_ssh_key") or std.mem.eql(u8, effect.type, "revoke_previous_ssh_key")) {
                const token = (effect.token orelse continue) | ssh_authorization_reply;
                if (effect.expected_revision != .string) continue;
                const revision = effect.expected_revision.string;
                const read = self.ssh_read orelse continue;
                if (effect.previous) |previous| {
                    read(self.context, token, .{ .type = effect.type, .execution_target_id = previous.host_id,
                        .fingerprint = previous.fingerprint, .expected_revision = revision });
                } else if (effect.machine) |machine| {
                    read(self.context, token, .{ .type = effect.type, .execution_target_id = machine.id,
                        .identity = machine.identity, .expected_revision = revision });
                }
                continue;
            }
            if (std.mem.eql(u8, effect.type, "inspect_ssh_configuration")) {
                const read = self.ssh_read orelse continue;
                read(self.context, (effect.token orelse continue) | ssh_configuration_reply, .{ .type = effect.type, .destination = effect.destination });
                continue;
            }
            if (std.mem.eql(u8, effect.type, "confirm_ssh_host_key")) self.confirmServerKey(effect);
            const discovery = std.mem.eql(u8, effect.type, "discover_ssh_host_key");
            if (discovery or std.mem.eql(u8, effect.type, "test_ssh")) {
                const machine = effect.machine orelse continue;
                const token = effect.token orelse continue;
                if (self.ssh_read) |read| {
                    if (discovery) {
                        read(self.context, token, .{ .type = "discover_ssh_host_key", .destination = machine.destination,
                            .route_profile = machine.route_profile });
                    } else if (effect.expected_revision == .string) {
                        read(self.context, token, .{ .type = "apply_ssh_host", .machine = machine,
                            .expected_revision = effect.expected_revision.string, .confirmation = effect.confirmation });
                    } else {
                        read(self.context, token, .{ .type = "probe_ssh_destination", .destination = machine.destination,
                            .route_profile = machine.route_profile, .identity = machine.identity,
                            .host_id = if (machine.id.len == 0) null else machine.id });
                    }
                } else self.interact(.{ .type = "ssh_result", .token = token, .@"error" = "The Host cannot test SSH.",
                    .connected_address = @as(?[]const u8, null) });
            }
            if(std.mem.eql(u8,effect.type,"host_transfer")){if(self.transfer())|review|review.request(effect.token orelse continue,effect.request);}
            if(std.mem.eql(u8,effect.type,"write_host_export")){if(self.transfer())|review|review.writeExport(effect.bundle);}
            if (std.mem.eql(u8, effect.type, "close")) { if (self.content) |root| auxiliary.closeContent(root.as(gtk.Widget)); }
            if(std.mem.eql(u8,effect.type,"save_codex")){
                const settings=effect.settings orelse continue;
                if(effect.expected_revision!=.integer)continue;
                self.requestCodex(.{.kind="update_settings",.expected_revision=@as(u64,@intCast(effect.expected_revision.integer)),.settings=settings},effect.token);
            }
            if (std.mem.eql(u8, effect.type, "save")) {
                const change = effect.change orelse continue;
                self.operation_token = effect.token;
                // submit retains the frozen snapshot revision; shared Rust verifies that baseline.
                if (self.draft) |draft| if (!std.mem.eql(u8, draft.value.revision, if(effect.expected_revision==.string)effect.expected_revision.string else "")) return;
                if (change.host) |h| { self.entry(self.id.?,h.id); self.submit(.{.save_named_host=h}); }
                if (change.machine) |m| { self.entry(self.id.?,m.id); self.submit(.{ .save_machine = m }); }
                if (change.polar) |p| self.submit(.{ .save_polar = p });
            }
        }
    }
    fn sshConfirmationClicked(button: *gtk.Button, self: *Panel) callconv(.c) void {
        const name = std.mem.span(button.as(gtk.Widget).getName());
        self.queueLeaveResponse(std.meta.stringToEnum(LeaveResponse, name) orelse return);
    }

    fn leaveResponse(_: *adw.MessageDialog, response: [*:0]const u8, self: *Panel) callconv(.c) void {
        self.leave_dialog = null;
        const id = std.mem.span(response);
        self.queueLeaveResponse(std.meta.stringToEnum(LeaveResponse, id) orelse .keep_editing);
    }

    fn queueLeaveResponse(self: *Panel, response: LeaveResponse) void {
        // Finish native button activation before unmounting the editor.
        if (self.leave_response_source != 0) return;
        self.leave_response = response;
        self.leave_response_source = glib.idleAdd(completeLeaveResponse, self);
    }

    fn completeLeaveResponse(context: ?*anyopaque) callconv(.c) c_int {
        const self: *Panel = @ptrCast(@alignCast(context orelse return 0));
        self.leave_response_source = 0;
        switch (self.leave_response) {
            .save => if (self.codex_page) self.interact(.{ .type = "save" }) else saveClicked(self.save.?, self),
            .discard => {
                const was_attached = if (self.content) |root| root.as(gtk.Widget).getParent() else null;
                self.interact(.{ .type = "discard" });
                const still_attached = if (self.content) |root| root.as(gtk.Widget).getParent() else null;
                if (was_attached == still_attached and !self.codex_page) {
                    self.renderList();
                    self.select(false, self.selected_machine);
                }
            },
            .keep_editing => {
                self.interact(.{ .type = "keep_editing" });
                if (self.content) |root| auxiliary.keepEditingContent(root.as(gtk.Widget));
            },
        }
        return 0;
    }

    const SshForm=struct { auto_connect:bool, mode:enum { open_ssh_alias, open_ssh_addresses, station_ssh }, alias:[]const u8,alias_port:[]const u8,username:[]const u8,display_name:[]const u8,rows:[]const AddressFields,selection:model.RouteSelection,dns:[]const []const u8,
        managed_host_key:[]const u8="", jump_hosts:[]const JumpHostChoice=&.{} };
    fn renderSshForm(self:*Panel,form:SshForm) void {
        const previous=self.filling_fields;self.filling_fields=true;defer self.filling_fields=previous;
        const is_alias = form.mode == .open_ssh_alias;
        const use_managed = form.mode == .station_ssh;
        (if(is_alias) self.ssh_config.? else self.route_enabled.?).setActive(1);
        (if(use_managed) self.station_ssh_backend.? else self.open_ssh_backend.?).setActive(1);
        self.ssh_method.?.as(gtk.Widget).setVisible(@intFromBool(!use_managed));
        self.auto_connect.?.setActive(@intFromBool(form.auto_connect));
        self.alias_fields.?.as(gtk.Widget).setVisible(@intFromBool(is_alias));
        self.managed_key_group.?.as(gtk.Widget).setVisible(@intFromBool(use_managed));
        self.syncEntry(self.managed_host_key.?, form.managed_host_key);
        for([_]*gtk.Entry{self.destination.?,self.alias_port.?,self.username.?,self.ssh_name.?},
            [_][]const u8{form.alias,form.alias_port,form.username,form.display_name}) |entry_widget,value| self.syncEntry(entry_widget,value);
        var rebuild=form.rows.len!=self.address_rows.items.len;
        if(!rebuild) for(form.rows,self.address_rows.items) |wire,row| {if(wire.id!=row.id){rebuild=true;break;}};
        if(rebuild) {self.clearAddressRows();for(form.rows) |row|self.addAddress(row);}
        for(form.rows,self.address_rows.items) |wire,*row| {
            self.syncEntry(row.host,wire.host);self.syncEntry(row.port,wire.port);row.lan.setActive(@intFromBool(wire.lan_only));
            row.lan.as(gtk.Widget).setVisible(@intFromBool(!use_managed or wire.jump_host_id == null));
            row.jump.as(gtk.Widget).setVisible(@intFromBool(use_managed and form.jump_hosts.len > 0));
            if (use_managed) self.syncJumpHosts(row, form.jump_hosts, wire.jump_host_id);
            row.remove.as(gtk.Widget).setVisible(@intFromBool(is_alias or form.rows.len>1));
        }
        _ = self.strategy.?.as(gtk.ComboBox).setActiveId(if (form.selection == .prefer_rank) "prefer_rank" else "first_ready");
        self.addressOrder();
        for(dns_choices,0..) |pair,i| {if(form.dns.len!=@as(usize,if(pair[1].len==0) 1 else 2))continue;
            if(std.mem.eql(u8,form.dns[0],pair[0]) and (form.dns.len==1 or std.mem.eql(u8,form.dns[1],pair[1]))) self.dns.?.as(gtk.ComboBox).setActive(@intCast(i));
        }
    }
    fn syncJumpHosts(self: *Panel, row: *AddressRow, choices: []const JumpHostChoice, selected: ?[]const u8) void {
        var hash = std.hash.Wyhash.init(0);
        for (choices) |host| {
            hash.update(host.id);
            hash.update(&.{0});
            hash.update(host.label);
            hash.update(&.{0});
        }
        const signature = hash.final();
        if (row.jump_choices_hash != signature) {
            row.jump.removeAll();
            row.jump.append("$direct", "Direct");
            for (choices) |host| {
                const id = self.allocator.dupeSentinel(u8, host.id, 0) catch return;
                defer self.allocator.free(id);
                const label = self.allocator.dupeSentinel(u8, host.label, 0) catch return;
                defer self.allocator.free(label);
                row.jump.append(id, label);
            }
            row.jump_choices_hash = signature;
        }
        if (selected) |id| {
            const key = self.allocator.dupeSentinel(u8, id, 0) catch return;
            defer self.allocator.free(key);
            _ = row.jump.as(gtk.ComboBox).setActiveId(key);
        } else {
            _ = row.jump.as(gtk.ComboBox).setActiveId("$direct");
        }
    }
    fn syncEntry(self:*Panel,widget:*gtk.Entry,value:[]const u8) void {
        if(!std.mem.eql(u8,get(widget),value))self.entry(widget,value);
    }
    fn renderAliases(self: *Panel) void {
        const box = self.alias_list orelse return;
        while (box.as(gtk.Widget).getFirstChild()) |child| box.remove(child);
        const query = get(self.destination.?);
        if(self.ssh_config.?.getActive()==0 or self.open_ssh_backend.?.getActive()==0)return;
        const aliases = self.aliases orelse return;
        var count: usize = 0;
        for (aliases.value) |alias| {
            if (std.ascii.findIgnoreCase(alias, query) == null) continue;
            const z = self.allocator.dupeSentinel(u8,alias,0) catch return; defer self.allocator.free(z);
            const button = gtk.Button.newWithLabel(z);
            _ = gtk.Button.signals.clicked.connect(button,*Panel, chooseAlias,self,.{});
            box.append(button.as(gtk.Widget)); count += 1; if(count == 6) break;
        }
    }
    fn chooseAlias(button:*gtk.Button,self:*Panel) callconv(.c) void {
        const label = button.getLabel() orelse return;
        const alias = self.allocator.dupe(u8,std.mem.span(label)) catch return; defer self.allocator.free(alias);
        self.entry(self.destination.?,alias);
    }
    fn openExisting(button:*gtk.Button,self:*Panel) callconv(.c) void {
        const id = std.mem.span(button.as(gtk.Widget).getName());
        for ((self.latest orelse return).value.machines,0..) |machine,i| if(std.mem.eql(u8,id,machine.id)) {
            self.interact(.{.type="open_existing"});
            self.selected_machine=i; self.select(false,i);return;
        };
    }
    fn openSshLogin(_: *gtk.Button,self:*Panel) callconv(.c) void {
        const selected=self.login_address.?.as(gtk.ComboBox).getActive();
        const index:?usize=if(self.login_address.?.as(gtk.Widget).getVisible()!=0 and selected>=0) @intCast(selected) else null;
        self.interact(.{.type="open_ssh_login_at",.index=index});
    }
    pub fn setupStarted(self:*Panel,token:u64,failure:?[]const u8) void {
        self.interact(.{.type="setup_started",.token=token,.@"error"=failure});
    }
    pub fn retrySetup(self:*Panel,token:u64) void {
        self.interact(.{.type="retry_setup",.token=token});
    }
    pub fn setupExited(self:*Panel,token:u64,code:?u32) void {
        self.interact(.{.type="setup_exited",.token=token,.exit_code=code});
    }
    pub fn sshProblem(self:*Panel, message:[]const u8) void { if (self.status) |status| self.text(status,message); }
    pub fn sshReply(self:*Panel,token:u64,reply:std.json.Value,problem:?[]const u8,code:?[]const u8) void {
        if (token == std.math.maxInt(u64) - 3) {
            self.sshProblem(problem orelse "Card released. Existing connections stay online.");
            return;
        }
        if (token == std.math.maxInt(u64)-2) {
            if (problem) |reason| self.sshProblem(reason);
            return;
        }
        if (token == std.math.maxInt(u64)) {
            self.sshProblem(problem orelse "Connecting hosts using this key…");
            return;
        }
        if (token == 0) {
            if (reply != .object) return;
            const values = reply.object.get("aliases") orelse return;
            const list = std.json.parseFromValue([][]const u8,self.allocator,values,.{.allocate=.alloc_always}) catch return;
            if(self.aliases) |old| old.deinit();
            self.aliases=list;self.renderAliases();return;
        }
        if (token & (@as(u64,1)<<62) != 0) {
            const keys = if(reply == .object) reply.object.get("keys") else null;
            const id=token & ((@as(u64,1)<<62)-1);
            if (keys) |list| self.interact(.{.type="keys_result",.token=id,.keys=list,.@"error"=problem})
            else self.interact(.{.type="keys_result",.token=id,.@"error"=problem orelse "The Host did not return SSH keys."});
            return;
        }
        if (token & (@as(u64,1)<<63) != 0) {
            const setup = if (reply == .object) reply.object.get("setup") else null;
            self.interact(.{.type="ssh_login_prepared",.token=token & ((@as(u64,1)<<63)-1),.setup=setup,.@"error"=problem});
            return;
        }
        if (token & hardware_types_reply != 0) {
            const kinds = if (reply == .object) reply.object.get("kinds") else null;
            const id = token & ~hardware_types_reply;
            if (kinds) |list| self.interact(.{ .type = "hardware_key_types_result", .token = id, .kinds = list, .@"error" = problem })
            else self.interact(.{ .type = "hardware_key_types_result", .token = id, .@"error" = problem orelse "The Host did not return hardware key types." });
            return;
        }
        if (token & ssh_authorization_reply != 0) {
            const changed = std.mem.eql(u8, @import("dictate.zig").string(reply, "type"), "ssh_authorization_changed");
            const err: ?[]const u8 = if (problem) |message| message else if (changed) null else "The Host did not confirm the SSH authorization change.";
            self.interact(.{ .type = "ssh_authorization_result", .token = token & ~ssh_authorization_reply, .@"error" = err });
            return;
        }
        if (token & ssh_configuration_reply != 0) {
            const summary = if (reply == .object) reply.object.get("summary") else null;
            self.interact(.{ .type = "ssh_configuration_result", .token = token & ~ssh_configuration_reply, .summary = summary, .@"error" = problem });
            return;
        }
        const kind = @import("dictate.zig").string(reply, "type");
        if (std.mem.eql(u8, kind, "ssh_host_key_discovered") and reply == .object) {
            self.interact(.{ .type = "ssh_host_key_discovered", .token = token, .observation = reply.object.get("observation") });
            return;
        }
        if (std.mem.eql(u8, kind, "ssh_host_key_changed") and reply == .object) {
            self.interact(.{ .type = "ssh_result", .token = token, .key_change = reply.object.get("change"),
                .@"error" = @as(?[]const u8, null), .connected_address = @as(?[]const u8, null) });
            return;
        }
        const verified = std.mem.eql(u8, kind, "ssh_destination_verified");
        const err: ?[]const u8 = if (problem) |message| message else if (verified) null else "The Host did not verify this SSH configuration.";
        const address = @import("dictate.zig").string(reply, "connected_address");
        const fingerprint = @import("dictate.zig").string(reply, "used_key_fingerprint");
        const apply_state = @import("dictate.zig").string(reply, "apply_state");
        self.interact(.{.type="ssh_result",.token=token,.@"error"=err,.code=code,.connected_address=if(address.len==0) null else address,
            .used_key_fingerprint=if(fingerprint.len==0) null else fingerprint,
            .host_identity=if (reply == .object) reply.object.get("host_identity") else null,
            .previous_host_identity=if (reply == .object) reply.object.get("previous_host_identity") else null,
            .apply_state=if (apply_state.len == 0) null else apply_state });
    }
    fn fieldColumn(line: *gtk.Box, title: [:0]const u8, width: i32) *gtk.Entry {
        const column = gtk.Box.new(.vertical, 3);
        column.as(gtk.Widget).setHexpand(@intFromBool(width > 5));
        line.append(column.as(gtk.Widget));
        const input = field(column, title);
        input.as(gtk.Editable).setWidthChars(width);
        return input;
    }
    fn field(box: *gtk.Box, title: [:0]const u8) *gtk.Entry {
        const caption=gtk.Label.new(title);caption.setXalign(0);caption.setWrap(1);caption.setWrapMode(.word_char);box.append(caption.as(gtk.Widget));
        const e=gtk.Entry.new();box.append(e.as(gtk.Widget));
        var props=[_]gtk.AccessibleProperty{.label};var values=[_]@import("gobject").Value{std.mem.zeroes(@import("gobject").Value)};
        gtk.AccessibleProperty.initValue(.label,&values[0]);defer values[0].unset();values[0].setString(title);e.as(gtk.Accessible).updatePropertyValue(1,&props,&values);
        return e;
    }
    fn get(e: *gtk.Entry) []const u8 { return std.mem.span(e.as(gtk.Editable).getText()); }
    fn entry(self: *Panel, e: *gtk.Entry, value: []const u8) void { const z = self.allocator.dupeSentinel(u8, value, 0) catch return; defer self.allocator.free(z); e.as(gtk.Editable).setText(z); }
    fn updateHostFeedback(self: *Panel) void {
        if (!self.host_page) return;
        const feedback = std.mem.span(self.status.?.getLabel()).len != 0;
        const reconnect = self.connect_host.?.as(gtk.Widget).getVisible() != 0;
        self.status.?.as(gtk.Widget).setVisible(@intFromBool(feedback));
        self.content.?.as(gtk.Widget).setVisible(@intFromBool(feedback or reconnect));
    }
    fn text(self: *Panel, l: *gtk.Label, value: []const u8) void {
        const z = self.allocator.dupeSentinel(u8, value, 0) catch return;
        defer self.allocator.free(z);
        l.setText(z);
        if (self.status == l) self.updateHostFeedback();
    }
};
