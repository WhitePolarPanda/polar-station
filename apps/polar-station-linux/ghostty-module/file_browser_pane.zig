//! Native table for the local Host's file browser service.
const std = @import("std");
const gdk = @import("gdk");
const gtk = @import("gtk");
const adw = @import("adw");
const glib = @import("glib");
const gio = @import("gio");
const gobject = @import("gobject");
const launcher = @import("native_file_launcher.zig");
const c = @import("gtk_c");
const BrowserLocation = @import("station_content.zig").BrowserLocation;

const Value = std.json.Value;
const task_commands = [_][]const u8{ "pause_transfer", "resume_transfer", "cancel_transfer", "check_transfer" };
const task_keys = [_][]const u8{ "pause", "resume", "cancel", "check" };
const Edit = enum { new_folder, new_file, rename, copy, cut, paste, properties, calculate_size, trash, select_all, paths, refresh, hidden, open, download };
const Clipboard = struct {
    var value: ?std.json.Parsed(Value) = null;
    var generation: usize = 0;
    fn clear() void {
        if (value) |old| old.deinit();
        value = null;
        generation +%= 1;
    }
};
const Send = *const fn (?*anyopaque, []const u8) ?[]u8;
const Row = struct {
    missing: bool = false,
    host: []const u8,
    path: []const u8,
    local: []const u8,
    kind: []const u8,
    id: []const u8,
    notification: []const u8,
    rejected_intent: []const u8 = "",
    origin: []const u8 = "",
    session: []const u8 = "",
    host_name: []const u8 = "",
    title: []const u8 = "",
    compact: [:0]const u8 = "",
    medium: [:0]const u8 = "",
    when: []const u8 = "",
    label: [:0]const u8 = "",
};

const Attachment = struct {
    id: []const u8,
    path: [:0]const u8,
    origin: []const u8,
    session: [:0]const u8,
    fn copy(a: std.mem.Allocator, row: Row) !Attachment {
        const id = try a.dupe(u8, row.id);
        errdefer a.free(id);
        const path = try a.dupeSentinel(u8, row.local, 0);
        errdefer a.free(path);
        const origin = try a.dupe(u8, row.origin);
        errdefer a.free(origin);
        return .{ .id = id, .path = path, .origin = origin, .session = try a.dupeSentinel(u8, row.session, 0) };
    }
    fn free(self: Attachment, a: std.mem.Allocator) void {
        a.free(self.id);
        a.free(self.origin);
        a.free(self.path);
        a.free(self.session);
    }
};

const Review = struct {
    dialog: *adw.MessageDialog,
    id: []u8,
    filename: *gtk.Entry,

    fn destroy(self: Review, allocator: std.mem.Allocator) void {
        self.dialog.as(gtk.Window).destroy();
        allocator.free(self.id);
    }
};

const BrowserJob = struct { id: []u8, generation: usize, paste: bool };

pub const Pane = struct {
    file_origin: ?@import("native_surface_transition.zig").FileOrigin = null,
    allocator: std.mem.Allocator,
    arena: std.heap.ArenaAllocator,
    root: *gtk.Box,
    up: *gtk.Button,
    crumbs: *gtk.Box,
    trail_scroll: *gtk.ScrolledWindow,
    remote_view: *gtk.ToggleButton,
    search_button: *gtk.MenuButton,
    history_search: *gtk.Entry,
    window: *gtk.Window,
    host: *gtk.ComboBoxText,
    order: *gtk.ComboBoxText,
    path: *gtk.Entry,
    history: *gtk.ToggleButton,
    transfers_enabled: bool = false,
    management_enabled: bool = false,
    new_folder: *gtk.Button,
    new_file: *gtk.Button,
    popup: ?*gtk.Popover = null,
    editor: ?*gtk.Entry = null,
    editing: ?Edit = null,
    submitted_name: ?[:0]u8 = null,
    trash_batch: ?*TrashBatch = null,
    browser_jobs: std.ArrayList(BrowserJob) = .empty,
    submitted_generation: usize = 0,
    cancel_dialog: ?*adw.MessageDialog = null,
    cancel_id: ?[]u8 = null,
    task_view: *gtk.ToggleButton,
    task_link: *gtk.Button,
    task_list: *gtk.StringList,
    task_selection: *gtk.SingleSelection,
    list_is_history: bool = false,
    task_request: ?[]u8 = null,
    task_action: ?[]u8 = null,
    tasks_dirty: bool = false,
    tasks: ?std.json.Parsed(Value) = null,
    task_buttons: [4]*gtk.Button,
    navigation: *gtk.Box,
    file_actions: *gtk.Box,
    folder_bar: *gtk.Box,
    folder_label: *gtk.Label,
    reset_folder: *gtk.Button,
    list: *gtk.StringList,
    multi: *gtk.MultiSelection,
    syncing: bool = false,
    attached: std.ArrayList(Attachment) = .empty,
    status: *gtk.Label,
    more: *gtk.Button,
    toolbar: *gtk.Box,
    table: *gtk.ColumnView,
    secondary: [4]*gtk.ColumnViewColumn,
    viewport: *gtk.Adjustment,
    width_handler: c_ulong = 0,
    layout_source: c_uint = 0,
    historyLayout: u8 = 1,
    reveal_button: *gtk.Button,
    remote_button: *gtk.Button,
    open_button: *gtk.Button,
    quote_button: *gtk.Button,
    upload_quote: *gtk.Button,
    offer_upload: bool = false,
    menu: ?*adw.MessageDialog = null,
    menu_index: usize = 0,
    download_next: ?usize = null,
    open_with: *gtk.Button,
    directory: ?[]const u8 = null,
    upload_button: *gtk.Button,
    retry_button: *gtk.Button,
    save_button: *gtk.Button,
    cancel_button: *gtk.Button,
    transfer_id: ?[]u8 = null,
    cancel_request: ?[]u8 = null,
    save_only: bool = false,
    remote_selection: ?[]u8 = null,
    reveal_name: ?[]u8 = null,
    rows: std.ArrayList(Row) = .empty,
    history_rows: std.ArrayList(Row) = .empty,
    send: Send,
    context: ?*anyopaque,
    request_id: ?[]u8 = null,
    snapshot: ?[]u8 = null,
    trail: ?[]u8 = null,
    listing_host: ?[:0]u8 = null,
    has_more: bool = false,
    selecting_all: bool = false,
    appending: bool = false,
    back: *gtk.Button,
    forward: *gtk.Button,
    filters: *gtk.Box,
    refresh_history: *gtk.Button,
    search: *gtk.Entry,
    hidden: *gtk.ToggleButton,
    copy_dir: *gtk.Button,
    copy_remote: *gtk.Button,
    copy_local: *gtk.Button,
    history_cursor: ?[]u8 = null,
    populating: bool = false,
    chooser: ?*gtk.NativeDialog = null,
    review: ?Review = null,
    initial_host: ?[:0]u8 = null,

    pub fn create(allocator: std.mem.Allocator, window: *gtk.Window, send: Send, context: ?*anyopaque, location: ?BrowserLocation) !*Pane {
        const initial_host = if (location) |initial| try allocator.dupeSentinel(u8, initial.target_id, 0) else null;
        errdefer if (initial_host) |id| allocator.free(id);
        const initial_path = if (location) |initial| try allocator.dupeSentinel(u8, initial.path, 0) else null;
        defer if (initial_path) |value| allocator.free(value);
        const self = try allocator.create(Pane);
        const root = gtk.Box.new(.vertical, 8);
        root.as(gtk.Widget).setFocusable(1);
        const navigation = gtk.Box.new(.vertical, 4);
        root.append(navigation.as(gtk.Widget));
        const modes = gtk.Box.new(.horizontal, 4);
        navigation.append(modes.as(gtk.Widget));
        const remote_view = gtk.ToggleButton.new();
        remote_view.as(gtk.Button).setIconName("folder-symbolic");
        remote_view.as(gtk.Widget).setTooltipText("Browse");
        remote_view.setActive(1);
        const views = gtk.Box.new(.horizontal, 0);
        views.as(gtk.Widget).addCssClass("linked");
        views.append(remote_view.as(gtk.Widget));
        modes.append(views.as(gtk.Widget));
        const toolbar = gtk.Box.new(.horizontal, 4);
        toolbar.as(gtk.Widget).setHexpand(1);
        const host = gtk.ComboBoxText.new();
        const order = gtk.ComboBoxText.new();
        order.as(gtk.Widget).setTooltipText("Sort this directory");
        order.as(gtk.Widget).setVisible(0);
        const path = gtk.Entry.new();
        path.as(gtk.Widget).setHexpand(1);
        path.as(gtk.Editable).setText(initial_path orelse "/");
        const task_view = gtk.ToggleButton.new();
        task_view.as(gtk.Button).setIconName("folder-download-symbolic");
        task_view.as(gtk.Widget).setTooltipText("Transfers");
        task_view.setGroup(remote_view);
        task_view.as(gtk.Widget).setSensitive(0);
        views.append(task_view.as(gtk.Widget));
        const task_buttons = [_]*gtk.Button{ gtk.Button.newWithLabel("Pause"), gtk.Button.newWithLabel("Resume"), gtk.Button.newWithLabel("Cancel…"), gtk.Button.newWithLabel("Check result") };
        for (task_buttons) |button| {
            modes.append(button.as(gtk.Widget));
            _ = gtk.Button.signals.clicked.connect(button, *Pane, taskClicked, self, .{});
        }
        const task_list = gtk.StringList.new(null);
        const task_selection = gtk.SingleSelection.new(task_list.as(gio.ListModel));
        const history = gtk.ToggleButton.new();
        history.as(gtk.Button).setIconName("document-open-recent-symbolic");
        history.as(gtk.Widget).setTooltipText("History");
        history.setGroup(remote_view);
        views.append(history.as(gtk.Widget));
        const back = icon("go-previous-symbolic", "Back");
        const forward = icon("go-next-symbolic", "Forward");
        const up = icon("go-up-symbolic", "Parent directory");
        const refresh_button = icon("view-refresh-symbolic", "Refresh");
        const copy_dir = icon("edit-copy-symbolic", "Copy directory path");
        const copy_remote = icon("edit-copy-symbolic", "Copy remote path");
        const copy_local = icon("document-save-symbolic", "Copy local path");
        back.as(gtk.Widget).setSensitive(0);
        forward.as(gtk.Widget).setSensitive(0);
        toolbar.append(back.as(gtk.Widget));
        toolbar.append(forward.as(gtk.Widget));
        toolbar.append(up.as(gtk.Widget));
        toolbar.append(refresh_button.as(gtk.Widget));
        const new_folder = icon("folder-new-symbolic", "New Folder (Ctrl+Shift+N)");
        const new_file = icon("document-new-symbolic", "New File");
        toolbar.append(new_folder.as(gtk.Widget));
        toolbar.append(new_file.as(gtk.Widget));
        toolbar.append(host.as(gtk.Widget));
        const crumbs = gtk.Box.new(.horizontal, 1);
        crumbs.as(gtk.Widget).setHexpand(1);
        path.as(gtk.Editable).setWidthChars(6);
        const trail_scroll = gtk.ScrolledWindow.new();
        trail_scroll.setPolicy(.automatic, .never);
        trail_scroll.setChild(crumbs.as(gtk.Widget));
        trail_scroll.as(gtk.Widget).setHexpand(1);
        toolbar.append(trail_scroll.as(gtk.Widget));
        toolbar.append(path.as(gtk.Widget));
        navigation.append(toolbar.as(gtk.Widget));
        const filters = gtk.Box.new(.horizontal, 6);
        const search = gtk.Entry.new();
        search.setPlaceholderText("Search this directory");
        search.as(gtk.Widget).setHexpand(1);
        const hidden = gtk.ToggleButton.new();
        hidden.as(gtk.Button).setIconName("view-reveal-symbolic");
        hidden.as(gtk.Widget).setTooltipText("Show hidden files");
        const search_button = gtk.MenuButton.new();
        search_button.setIconName("system-search-symbolic");
        search_button.as(gtk.Widget).setTooltipText("Search (Ctrl+F)");
        const search_popover = gtk.Popover.new();
        const fields = gtk.Box.new(.vertical, 0);
        const history_search = gtk.Entry.new();
        history_search.setPlaceholderText("Filter downloaded files");
        fields.append(search.as(gtk.Widget));
        fields.append(history_search.as(gtk.Widget));
        search_button.setPopover(search_popover);
        search_popover.setChild(fields.as(gtk.Widget));
        modes.append(search_button.as(gtk.Widget));
        modes.append(filters.as(gtk.Widget));
        filters.append(copy_dir.as(gtk.Widget));
        filters.append(hidden.as(gtk.Widget));
        filters.append(order.as(gtk.Widget));
        const actions = gtk.Box.new(.horizontal, 6);
        navigation.append(actions.as(gtk.Widget));
        const refresh_history = icon("view-refresh-symbolic", "Refresh history");
        actions.append(refresh_history.as(gtk.Widget));
        actions.append(copy_remote.as(gtk.Widget));
        actions.append(copy_local.as(gtk.Widget));

        const folder_bar = gtk.Box.new(.horizontal, 6);
        folder_bar.append(gtk.Label.new("Download folder").as(gtk.Widget));
        const folder_label = gtk.Label.new("—");
        folder_label.setXalign(0);
        folder_label.setEllipsize(.middle);
        folder_label.setSelectable(1);
        folder_label.as(gtk.Widget).setHexpand(1);
        const change_folder = gtk.Button.newWithLabel("Change…");
        change_folder.as(gtk.Widget).setTooltipText("Change the folder for future downloads");
        const reset_folder = gtk.Button.newWithLabel("Reset");
        reset_folder.as(gtk.Widget).setTooltipText("Restore the default download folder");
        reset_folder.as(gtk.Widget).setSensitive(0);
        folder_bar.append(folder_label.as(gtk.Widget));
        folder_bar.append(change_folder.as(gtk.Widget));
        folder_bar.append(reset_folder.as(gtk.Widget));

        const list = gtk.StringList.new(null);
        const multi = gtk.MultiSelection.new(list.as(gio.ListModel));
        _ = multi.as(gobject.Object).ref();
        const table = gtk.ColumnView.new(multi.as(gtk.SelectionModel));
        var secondary: [4]*gtk.ColumnViewColumn = undefined;
        inline for (.{ "Name", "Details", "Size", "Original path", "When" }, 0..) |title, index| {
            const factory = gtk.SignalListItemFactory.new();
            _ = gtk.SignalListItemFactory.signals.setup.connect(factory, *Pane, setupCell, self, .{});
            _ = gtk.SignalListItemFactory.signals.bind.connect(factory, ?*anyopaque, bindCell, @ptrFromInt(index + 1), .{});
            const column = gtk.ColumnViewColumn.new(title, factory.as(gtk.ListItemFactory));
            if (index != 2 and index != 4) column.setExpand(1);
            if (index > 2) column.setVisible(0);
            table.appendColumn(column);
            if (index != 0) secondary[index - 1] = column;
            column.as(gobject.Object).unref();
        }
        const scroll = gtk.ScrolledWindow.new();
        scroll.setChild(table.as(gtk.Widget));
        scroll.as(gtk.Widget).setVexpand(1);
        root.append(scroll.as(gtk.Widget));

        const footer = gtk.Box.new(.horizontal, 6);
        const status = gtk.Label.new("Choose a Host");
        status.as(gtk.Widget).setHexpand(1);
        status.setXalign(0);
        status.setWrap(1);
        const more = gtk.Button.newWithLabel("Load more");
        const reveal = gtk.Button.newFromIconName("folder-open-symbolic");
        reveal.as(gtk.Widget).setTooltipText("Show in Local Folder");
        const remote = gtk.Button.newFromIconName("folder-remote-symbolic");
        remote.as(gtk.Widget).setTooltipText("Show Remote Directory");
        const open_with = icon("document-open-symbolic", "Open With…");
        const open_button = gtk.Button.newWithLabel("Download");
        const quote_button = gtk.Button.newWithLabel("Quote");
        const upload_quote = gtk.Button.newWithLabel("Upload & Quote…");
        quote_button.as(gtk.Widget).setSensitive(0);
        const upload = icon("document-send-symbolic", "Upload…");
        const retry = icon("mail-send-symbolic", "Retry Notification");
        const save = icon("document-save-as-symbolic", "Download To…");
        const cancel = gtk.Button.newWithLabel("Cancel Transfer…");
        const task_link = gtk.Button.newWithLabel("");
        task_link.as(gtk.Widget).addCssClass("flat");
        task_link.as(gtk.Widget).setTooltipText("Show transfer");
        if (task_link.getChild()) |widget| if (gobject.ext.cast(gtk.Label, widget.as(gobject.Object))) |label| {
            label.setEllipsize(.middle);
            label.setMaxWidthChars(24);
        };
        _ = gtk.Button.signals.clicked.connect(task_link, *Pane, showTasks, self, .{});
        footer.append(task_link.as(gtk.Widget));
        footer.append(status.as(gtk.Widget));
        footer.append(more.as(gtk.Widget));
        actions.append(reveal.as(gtk.Widget));
        actions.append(remote.as(gtk.Widget));
        actions.append(open_button.as(gtk.Widget));
        actions.append(quote_button.as(gtk.Widget));
        actions.append(upload_quote.as(gtk.Widget));
        actions.append(open_with.as(gtk.Widget));
        actions.append(save.as(gtk.Widget));
        actions.append(upload.as(gtk.Widget));
        footer.append(cancel.as(gtk.Widget));
        actions.append(retry.as(gtk.Widget));
        root.append(folder_bar.as(gtk.Widget));
        root.append(footer.as(gtk.Widget));
        more.as(gtk.Widget).setVisible(0);
        self.* = .{
            .new_folder = new_folder,
            .new_file = new_file,
            .task_view = task_view,
            .task_list = task_list,
            .task_selection = task_selection,
            .task_link = task_link,
            .task_buttons = task_buttons,
            .navigation = navigation,
            .file_actions = actions,
            .allocator = allocator,
            .arena = std.heap.ArenaAllocator.init(allocator),
            .root = root,
            .up = up,
            .crumbs = crumbs,
            .trail_scroll = trail_scroll,
            .remote_view = remote_view,
            .search_button = search_button,
            .history_search = history_search,
            .window = window,
            .host = host,
            .order = order,
            .path = path,
            .filters = filters,
            .refresh_history = refresh_history,
            .search = search,
            .hidden = hidden,
            .back = back,
            .forward = forward,
            .copy_dir = copy_dir,
            .copy_remote = copy_remote,
            .copy_local = copy_local,
            .history = history,
            .folder_bar = folder_bar,
            .folder_label = folder_label,
            .reset_folder = reset_folder,
            .list = list,
            .multi = multi,
            .status = status,
            .more = more,
            .toolbar = toolbar,
            .table = table,
            .secondary = secondary,
            .viewport = scroll.getHadjustment(),
            .reveal_button = reveal,
            .remote_button = remote,
            .open_button = open_button,
            .quote_button = quote_button,
            .upload_quote = upload_quote,
            .open_with = open_with,
            .upload_button = upload,
            .retry_button = retry,
            .save_button = save,
            .cancel_button = cancel,
            .send = send,
            .context = context,
            .initial_host = initial_host,
        };
        _ = gtk.Widget.signals.show.connect(search_popover.as(gtk.Widget), *Pane, focusSearch, self, .{});
        _ = gtk.Entry.signals.activate.connect(search, *Pane, submitSearch, self, .{});
        _ = gtk.Entry.signals.activate.connect(history_search, *Pane, submitSearch, self, .{});
        _ = gtk.Editable.signals.changed.connect(history_search.as(gtk.Editable), *Pane, filterHistory, self, .{});
        status.setSelectable(1);
        status.setLines(3);
        status.setEllipsize(.end);
        _ = gtk.Button.signals.clicked.connect(new_folder, *Pane, createClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(new_file, *Pane, createClicked, self, .{});
        const blank = gtk.GestureClick.new();
        blank.as(gtk.GestureSingle).setButton(3);
        _ = gtk.GestureClick.signals.pressed.connect(blank, *Pane, blankMenu, self, .{});
        table.as(gtk.Widget).addController(blank.as(gtk.EventController));
        _ = gtk.ColumnView.signals.activate.connect(table, *Pane, activated, self, .{});
        _ = gtk.ComboBox.signals.changed.connect(order.as(gtk.ComboBox), *Pane, orderChanged, self, .{});
        _ = gtk.ComboBox.signals.changed.connect(host.as(gtk.ComboBox), *Pane, hostChanged, self, .{});
        _ = self.viewport.as(gobject.Object).ref();
        self.width_handler = gtk.Adjustment.signals.changed.connect(self.viewport, *Pane, widthChanged, self, .{});
        const keys = gtk.EventControllerKey.new();
        keys.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Pane, browserKey, self, .{});
        root.as(gtk.Widget).addController(keys.as(gtk.EventController));
        _ = gtk.Editable.signals.changed.connect(search.as(gtk.Editable), *Pane, searchChanged, self, .{});
        _ = gtk.ToggleButton.signals.toggled.connect(hidden, *Pane, hiddenChanged, self, .{});
        _ = gtk.Button.signals.clicked.connect(back, *Pane, historyStep, self, .{});
        _ = gtk.Button.signals.clicked.connect(forward, *Pane, historyStep, self, .{});
        _ = gtk.Button.signals.clicked.connect(copy_dir, *Pane, copyPath, self, .{});
        _ = gtk.Button.signals.clicked.connect(copy_remote, *Pane, copyPath, self, .{});
        _ = gtk.Button.signals.clicked.connect(copy_local, *Pane, copyPath, self, .{});
        _ = gtk.Entry.signals.activate.connect(path, *Pane, entered, self, .{});
        for ([_]*gtk.ToggleButton{ history, remote_view, task_view }) |button| {
            _ = gtk.ToggleButton.signals.toggled.connect(button, *Pane, viewChanged, self, .{});
        }
        _ = gobject.Object.signals.notify.connect(task_selection.as(gobject.Object), *Pane, selectionChanged, self, .{ .detail = "selected" });
        _ = gtk.Button.signals.clicked.connect(open_with, *Pane, openWith, self, .{});
        _ = gtk.Button.signals.clicked.connect(open_button, *Pane, downloadSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(quote_button, *Pane, quoteSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(upload_quote, *Pane, quoteSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(reveal, *Pane, revealSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(remote, *Pane, remoteSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(more, *Pane, loadMore, self, .{});
        _ = gtk.Button.signals.clicked.connect(refresh_history, *Pane, refreshClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(refresh_button, *Pane, refreshClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(up, *Pane, upClicked, self, .{});
        _ = gtk.Button.signals.clicked.connect(upload, *Pane, uploadSelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(retry, *Pane, retrySelected, self, .{});
        _ = gtk.Button.signals.clicked.connect(change_folder, *Pane, chooseFolder, self, .{});
        _ = gtk.Button.signals.clicked.connect(reset_folder, *Pane, resetFolder, self, .{});
        _ = gtk.Button.signals.clicked.connect(save, *Pane, chooseDownload, self, .{});
        _ = gtk.Button.signals.clicked.connect(cancel, *Pane, cancelTransfer, self, .{});
        _ = gtk.SelectionModel.signals.selection_changed.connect(multi.as(gtk.SelectionModel), *Pane, historySelection, self, .{});
        self.updateActions();
        return self;
    }

    fn widthChanged(_: *gtk.Adjustment, self: *Pane) callconv(.c) void {
        // GTK emits adjustment changes during allocation. Changing orientation
        // there leaves the previous multi-row height on the single-row toolbar.
        if (self.layout_source == 0) self.layout_source = glib.idleAdd(layoutNavigation, self);
    }

    fn layoutNavigation(raw: ?*anyopaque) callconv(.c) c_int {
        const self: *Pane = @ptrCast(@alignCast(raw orelse return 0));
        self.layout_source = 0;
        const width = self.viewport.getPageSize();
        var required: c_int = 152; // leave room for a useful breadcrumb
        var part = self.navigation.as(gtk.Widget).getFirstChild();
        while (part) |child| : (part = child.getNextSibling()) {
            if (child.getVisible() == 0) continue;
            var natural: c_int = 0;
            child.measure(.horizontal, -1, null, &natural, null, null);
            required += natural + 4;
        }
        self.navigation.as(gtk.Orientable).setOrientation(if (width >= @as(f64,@floatFromInt(required))) .horizontal else .vertical);
        const layout: u8 = if (width < 430) 3 else if (width < 800) 2 else 1;
        if (layout == self.historyLayout) return 0;
        self.historyLayout = layout;
        self.updateColumns();
        if (self.historyActive() and self.list_is_history) filterHistory(self.history_search.as(gtk.Editable), self);
        return 0;
    }

    fn selectionChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Pane) callconv(.c) void {
        self.updateActions();
        if (self.task_view.getActive() != 0) self.changedBar(null);
    }

    fn updateActions(self: *Pane) void {
        const tasks = self.task_view.getActive() != 0;
        self.task_link.as(gtk.Widget).setVisible(@intFromBool(!tasks and self.task_list.as(gio.ListModel).getNItems() > 0));
        for ([_]*gtk.Button{self.new_folder,self.new_file}) |button| {
            button.as(gtk.Widget).setVisible(@intFromBool(self.management_enabled));
            button.as(gtk.Widget).setSensitive(@intFromBool(self.canManage()));
        }
        const selected_task = self.currentTask();
        self.task_buttons[2].setLabel(if (flag(selected_task,"dismiss")) "Dismiss" else "Cancel…");
        for (self.task_buttons, task_keys) |button, key| {
            button.as(gtk.Widget).setVisible(@intFromBool(tasks and (flag(selected_task, key) or (button == self.task_buttons[2] and flag(selected_task,"dismiss")))));
            button.as(gtk.Widget).setSensitive(@intFromBool(self.task_action == null));
        }
        widthChanged(self.viewport, self);
        self.file_actions.as(gtk.Widget).setVisible(@intFromBool(!tasks));
        const busy = self.transfer_id != null;
        const local_host = std.mem.eql(u8,self.hostID(),"local");
        const history = self.history.getActive() != 0;
        const index = self.selectedIndex();
        const row = if (index < self.rows.items.len) self.rows.items[index] else null;
        const local = if (row) |item| item.local.len != 0 else false;
        const readable = if (row) |item| local and !item.missing else false;
        const received = if (row) |item| std.mem.eql(u8, item.kind, "received") else false;
        const file = if (row) |item| std.mem.eql(u8, item.kind, "file") or std.mem.eql(u8, item.kind, "symlink") else false;
        const retry = if (row) |item| item.rejected_intent.len > 0 or std.mem.eql(u8, item.notification, "pending") or std.mem.eql(u8, item.notification, "unknown") else false;
        self.order.as(gtk.Widget).setVisible(@intFromBool(!history and self.order.as(gtk.ComboBox).getActiveId() != null));
        self.folder_bar.as(gtk.Widget).setVisible(@intFromBool(history));
        self.folder_bar.as(gtk.Widget).setSensitive(@intFromBool(!busy and self.request_id == null));
        self.toolbar.as(gtk.Widget).setVisible(@intFromBool(!history));
        self.toolbar.as(gtk.Widget).setSensitive(@intFromBool(!busy and self.trash_batch==null));
        self.history.as(gtk.Widget).setSensitive(@intFromBool(!busy));
        self.remote_view.as(gtk.Widget).setSensitive(@intFromBool(!busy));
        self.up.as(gtk.Widget).setSensitive(@intFromBool(!std.mem.eql(u8, self.directory orelse "/", "/")));
        self.search_button.as(gtk.Widget).setVisible(@intFromBool(!tasks));
        self.search_button.as(gtk.Widget).setSensitive(@intFromBool(!busy));
        self.search.as(gtk.Widget).setVisible(@intFromBool(!history));
        self.history_search.as(gtk.Widget).setVisible(@intFromBool(history));
        self.refresh_history.as(gtk.Widget).setVisible(@intFromBool(history and !busy));
        self.filters.as(gtk.Widget).setVisible(@intFromBool(!history and !tasks));
        self.filters.as(gtk.Widget).setSensitive(@intFromBool(!busy and self.snapshot != null));
        self.copy_dir.as(gtk.Widget).setSensitive(@intFromBool(self.directory != null));
        self.copy_remote.as(gtk.Widget).setVisible(@intFromBool(!received and row != null));
        self.copy_local.as(gtk.Widget).setVisible(@intFromBool(local));
        self.table.as(gtk.Widget).setSensitive(@intFromBool(!busy));
        self.cancel_button.as(gtk.Widget).setVisible(@intFromBool(busy));
        self.cancel_button.as(gtk.Widget).setSensitive(@intFromBool(self.cancel_request == null));
        self.more.as(gtk.Widget).setVisible(@intFromBool(!busy and (self.has_more or self.history_cursor != null)));
        const quotable = !busy and (if (history) self.attached.items.len != 0 else file and self.snapshot != null);
        self.open_button.as(gtk.Widget).setVisible(@intFromBool(quotable and !history and !local_host));
        self.quote_button.as(gtk.Widget).setVisible(@intFromBool(quotable));
        self.upload_quote.as(gtk.Widget).setVisible(@intFromBool(quotable and self.offer_upload));
        self.open_with.as(gtk.Widget).setVisible(@intFromBool(!busy and readable));
        self.upload_button.as(gtk.Widget).setTooltipText(if (history) "Upload to Original Folder…" else "Upload…");
        self.upload_button.as(gtk.Widget).setSensitive(@intFromBool(self.request_id == null and (local or (!local_host and self.directory != null))));
        self.save_button.as(gtk.Widget).setVisible(@intFromBool(!busy and !history and file and !local_host));
        self.upload_button.as(gtk.Widget).setVisible(@intFromBool(!busy and !received and (local or !history)));
        self.reveal_button.as(gtk.Widget).setVisible(@intFromBool(!busy and readable));
        self.remote_button.as(gtk.Widget).setVisible(@intFromBool(!busy and !received and history and row != null));
        self.retry_button.as(gtk.Widget).setVisible(@intFromBool(!busy and retry));
        if (tasks) {
            self.toolbar.as(gtk.Widget).setVisible(0);
            self.cancel_button.as(gtk.Widget).setVisible(0);
            self.more.as(gtk.Widget).setVisible(0);
            self.table.as(gtk.Widget).setSensitive(1);
        }
    }

    pub fn start(self: *Pane) void {
        self.submit(.{ .kind = "hosts" });
    }

    pub fn destroy(self: *Pane) void {
        if (self.file_origin) |target| target.deinit();
        if (self.layout_source != 0) _ = glib.Source.remove(self.layout_source);
        gobject.signalHandlerDisconnect(self.viewport.as(gobject.Object), self.width_handler);
        self.viewport.as(gobject.Object).unref();
        launcher.cancelBrowser(self);
        if (self.cancel_dialog) |dialog| {
            self.cancel_dialog = null;
            dialog.as(gtk.Window).destroy();
        }
        if (self.cancel_id) |id| self.allocator.free(id);
        if (self.task_request) |id| self.allocator.free(id);
        if (self.task_action) |id| self.allocator.free(id);
        if (self.tasks) |parsed| parsed.deinit();
        self.task_selection.as(gobject.Object).unref();
        self.multi.as(gobject.Object).unref();
        if (self.popup) |popup| popup.popdown();
        if (self.trash_batch) |batch| batch.owner = null;
        if (self.submitted_name) |name| self.allocator.free(name);
        for (self.browser_jobs.items) |job| self.allocator.free(job.id);
        self.browser_jobs.deinit(self.allocator);
        if (self.menu) |dialog| dialog.as(gtk.Window).destroy();
        for (self.attached.items) |item| item.free(self.allocator);
        self.attached.deinit(self.allocator);
        if (self.trail) |raw| self.allocator.free(raw);
        if (self.listing_host) |id| self.allocator.free(id);
        self.closeDirectory();
        if (self.remote_selection) |name| self.allocator.free(name);
        if (self.reveal_name) |name| self.allocator.free(name);
        if (self.transfer_id) |id| self.allocator.free(id);
        if (self.cancel_request) |id| self.allocator.free(id);
        if (self.initial_host) |id| self.allocator.free(id);
        if (self.chooser) |chooser| {
            chooser.destroy();
            chooser.unref();
        }
        if (self.review) |review| {
            self.review = null;
            if (self.emit(.{ .kind = "cancel_upload", .id = review.id })) |id| self.allocator.free(id);
            review.destroy(self.allocator);
        }
        if (self.request_id) |id| self.allocator.free(id);
        if (self.history_cursor) |id| self.allocator.free(id);
        self.arena.deinit();
        self.allocator.destroy(self);
    }

    fn emit(self: *Pane, command: anytype) ?[]u8 {
        const bytes = std.json.Stringify.valueAlloc(self.allocator, command, .{}) catch return null;
        defer self.allocator.free(bytes);
        return self.send(self.context, bytes);
    }
    fn submit(self: *Pane, command: anytype) void {
        if (self.request_id) |id| {
            self.allocator.free(id);
            if (self.submitted_name) |draft| self.allocator.free(draft);
            self.submitted_name=null;
            self.editing=null;
        }
        self.request_id = self.emit(command);
        self.status.setText(if (self.request_id == null) "Host unavailable" else "Loading…");
        self.updateActions();
    }
    fn closeDirectory(self: *Pane) void {
        if (self.snapshot) |cursor| {
            if (self.emit(.{ .kind = "close_directory", .cursor = cursor })) |id| self.allocator.free(id);
            self.allocator.free(cursor);
            self.snapshot = null;
        }
    }
    fn setText(self: *Pane, text: []const u8) void {
        const z = self.allocator.dupeSentinel(u8, text, 0) catch return;
        defer self.allocator.free(z);
        self.status.setText(z);
    }
    fn clearRows(self: *Pane) void {
        if (self.menu) |dialog| dialog.as(gtk.Window).destroy();
        self.menu = null;
        self.download_next = null;
        self.syncing = true;
        defer self.syncing = false;
        const empty = [_:null]?[*:0]const u8{};
        self.list.splice(0, self.list.as(gio.ListModel).getNItems(), @ptrCast(&empty));
        self.directory = null;
        self.rows = .empty;
        self.history_rows = .empty;
        _ = self.arena.reset(.retain_capacity);
    }
    fn refresh(self: *Pane) void {
        if (self.transfer_id != null) return;
        defer self.updateActions();
        if (self.history_cursor) |id| self.allocator.free(id);
        self.history_cursor = null;
        if (self.history.getActive() != 0) {
            self.clearRows();
            self.closeDirectory();
            self.has_more = false;
            self.submit(.{ .kind = "history" });
        } else {
            self.browse(if (self.snapshot == null or self.reveal_name != null or self.trail == null) "visit" else "refresh");
        }
    }
    fn browse(self: *Pane, action: []const u8) void {
        if (self.transfer_id != null or self.history.getActive() != 0) return;
        const host = self.host.as(gtk.ComboBox).getActiveId() orelse return;
        const order = self.order.as(gtk.ComboBox).getActiveId() orelse return;
        const visit = std.mem.eql(u8, action, "visit");
        const path = std.mem.span(self.path.as(gtk.Editable).getText());
        const index = self.selectedIndex();
        const name = if (index < self.rows.items.len) std.fs.path.basenamePosix(self.rows.items[index].path) else null;
        const trail = std.json.parseFromSlice(Value, self.allocator, self.trail orelse
            "{\"current\":null,\"back\":[],\"forward\":[]}", .{}) catch return;
        defer trail.deinit();
        self.appending = std.mem.eql(u8, action, "more");
        if (!self.appending) self.selecting_all=false;
        self.submit(.{
            .kind = "browse",
            .action = action,
            .location = .{ .target_id = std.mem.span(host), .path = if (visit) path else self.directory orelse path },
            .query = std.mem.span(self.search.as(gtk.Editable).getText()),
            .hidden = self.hidden.getActive() != 0,
            .order = std.mem.span(order),
            .trail = trail.value,
            .selection = if (name == null and !visit) self.remote_selection else name,
            .reveal = self.reveal_name,
            .snapshot = self.snapshot,
            .offset = if (self.appending) self.rows.items.len else 0,
        });
        if (self.remote_selection) |value| self.allocator.free(value);
        self.remote_selection = null;
        if (self.reveal_name) |value| self.allocator.free(value);
        self.reveal_name = null;
    }
    fn restoreLocation(self: *Pane) void {
        const dir = self.directory orelse return;
        const value = self.allocator.dupeSentinel(u8, dir, 0) catch return;
        defer self.allocator.free(value);
        self.populating = true;
        defer self.populating = false;
        if (self.listing_host) |host| _ = self.host.as(gtk.ComboBox).setActiveId(host);
        self.path.as(gtk.Editable).setText(value);
        self.path.as(gtk.Widget).setVisible(0);
        self.trail_scroll.as(gtk.Widget).setVisible(1);
        while (self.crumbs.as(gtk.Widget).getFirstChild()) |child| self.crumbs.remove(child);
        self.addCrumb("/", "/", dir.len <= 1);
        var parts = std.mem.tokenizeScalar(u8, dir, '/');
        while (parts.next()) |part| {
            self.addCrumb(part, dir[0..parts.index], parts.peek() == null);
        }
    }
    fn addCrumb(self: *Pane, title: []const u8, dir: []const u8, last: bool) void {
        const name = self.allocator.dupeSentinel(u8, title, 0) catch return;
        defer self.allocator.free(name);
        const location = self.allocator.dupeSentinel(u8, dir, 0) catch return;
        defer self.allocator.free(location);
        const button = gtk.Button.newWithLabel(name);
        button.as(gtk.Widget).addCssClass("flat");
        button.as(gtk.Widget).setTooltipText(location);
        button.as(gtk.Widget).setHexpand(@intFromBool(last));
        if (button.getChild()) |child| if (gobject.ext.cast(gtk.Label, child.as(gobject.Object))) |label| {
            label.setEllipsize(.middle);
            label.setMaxWidthChars(if (last) 20 else 8);
        };
        _ = gtk.Button.signals.clicked.connect(button, *Pane, crumbClicked, self, .{});
        self.crumbs.append(button.as(gtk.Widget));
    }
    fn crumbClicked(button: *gtk.Button, self: *Pane) callconv(.c) void {
        if (button.as(gtk.Widget).getNextSibling() == null) return self.editPath();
        // Resolve against the confirmed location, never a draft or the displayed label.
        var dir = self.directory orelse return;
        var node = button.as(gtk.Widget);
        while (node.getNextSibling()) |next| {
            dir = std.fs.path.dirnamePosix(dir) orelse "/";
            node = next;
        }
        self.navigate(dir);
    }
    fn editPath(self: *Pane) void {
        self.trail_scroll.as(gtk.Widget).setVisible(0);
        self.path.as(gtk.Widget).setVisible(1);
        _ = self.path.as(gtk.Widget).grabFocus();
        self.path.as(gtk.Editable).selectRegion(0, -1);
    }
    pub fn accept(self: *Pane, id: []const u8, envelope: Value) bool {
        if (self.task_request) |pending| {
            if (std.mem.eql(u8, pending, id)) {
                self.allocator.free(pending);
                self.task_request = null;
                const result = field(envelope, "result");
                if (std.mem.eql(u8, str(result, "type"), "error")) {
                    if (self.task_view.getActive() != 0) self.setText(str(field(result, "error"), "message"));
                } else self.showTransfers(field(result, "result")) catch self.status.setText("Could not load transfers.");
                if (self.tasks_dirty) {
                    self.tasks_dirty = false;
                    self.transfersChanged();
                }
                return true;
            }
        }
        if (self.task_action) |pending| {
            if (std.mem.eql(u8, pending, id)) {
                self.allocator.free(pending);
                self.task_action = null;
                const message = str(field(field(envelope, "result"), "error"), "message");
                self.transfersChanged();
                if (message.len != 0) self.setText(message);
                self.updateActions();
                return true;
            }
        }
        if (self.cancel_request) |cancel| {
            if (std.mem.eql(u8, cancel, id)) {
                self.allocator.free(cancel);
                self.cancel_request = null;
                const message = str(field(field(envelope, "result"), "error"), "message");
                if (message.len != 0) self.setText(message) else self.status.setText("Cancelling…");
                self.updateActions();
                return true;
            }
        }
        const pending = self.request_id orelse return false;
        defer self.updateActions();
        if (!std.mem.eql(u8, pending, id)) return false;
        if (self.transfer_id) |token| {
            self.allocator.free(token);
            self.transfer_id = null;
            if (self.cancel_request) |cancel| self.allocator.free(cancel);
            self.cancel_request = null;
        }
        self.allocator.free(pending);
        self.request_id = null;
        const result = field(envelope, "result");
        if (std.mem.eql(u8, str(result, "type"), "error")) {
            self.download_next = null;
            self.restoreLocation();
            const msg = str(field(result, "error"), "message");
            self.setText(msg);
            if (self.submitted_name) |name| {
                self.submitted_name = null;
                defer self.allocator.free(name);
                if (self.editing) |action| self.nameDialog(action, name, msg);
            }
            return true;
        }
        const payload = field(result, "result");
        if (std.mem.eql(u8, str(payload, "kind"), "hosts")) {
            self.transfers_enabled = flag(result, "transfers_enabled");
            self.task_view.as(gtk.Widget).setSensitive(@intFromBool(self.transfers_enabled));
            self.transfersChanged();
        }
        self.render(payload) catch self.status.setText("Could not display the response.");
        return true;
    }
    fn render(self: *Pane, payload: Value) !void {
        const kind = str(payload, "kind");
        if (std.mem.eql(u8, kind, "managed")) return self.managed(payload);
        if (std.mem.eql(u8, kind, "history") or std.mem.eql(u8, kind, "download_directory")) {
            const path = try self.allocator.dupeSentinel(u8, str(payload, "download_directory"), 0);
            defer self.allocator.free(path);
            self.folder_label.setText(path);
            self.folder_label.as(gtk.Widget).setTooltipText(path);
            self.reset_folder.as(gtk.Widget).setSensitive(@intFromBool(flag(payload, "custom_directory")));
            if (std.mem.eql(u8, kind, "download_directory")) {
                self.status.setText("Download folder updated");
                return;
            }
        }
        if (std.mem.eql(u8, kind, "hosts")) {
            const rows = field(payload, "hosts");
            if (rows != .array) return;
            self.populating = true;
            defer self.populating = false;
            const orders = field(payload, "orders");
            if (orders == .array and self.order.as(gtk.ComboBox).getActiveId() == null) {
                for (orders.array.items) |option| {
                    const id = try self.allocator.dupeSentinel(u8, str(option, "id"), 0);
                    defer self.allocator.free(id);
                    const title = try self.allocator.dupeSentinel(u8, str(option, "label"), 0);
                    defer self.allocator.free(title);
                    self.order.append(id, title);
                }
                self.order.as(gtk.ComboBox).setActive(0);
            }
            self.management_enabled = rows.array.items.len > 0 and field(rows.array.items[0],"actions") == .array;
            self.host.removeAll();
            for (rows.array.items) |row| {
                const title = try self.allocator.dupeSentinel(u8, str(row, "name"), 0);
                defer self.allocator.free(title);
                const id = try self.allocator.dupeSentinel(u8, str(row, "id"), 0);
                defer self.allocator.free(id);
                self.host.append(id, title);
            }
            if (self.initial_host) |host| {
                const found = self.host.as(gtk.ComboBox).setActiveId(host) != 0;
                self.allocator.free(host);
                self.initial_host = null;
                if (found) {
                    self.changedBar(null);
                    self.refresh();
                } else self.status.setText("Source Host unavailable");
                return;
            }
            const recent = field(payload, "recent");
            if (recent == .object) {
                const host = try self.allocator.dupeSentinel(u8, str(recent, "target_id"), 0);
                defer self.allocator.free(host);
                if (self.host.as(gtk.ComboBox).setActiveId(host) != 0) {
                    self.changedBar(null);
                    self.navigate(str(recent, "path"));
                    return;
                }
            }
            self.status.setText("Choose a Host");
        } else if (std.mem.eql(u8, kind, "listing")) {
            const folder = field(payload, "location");
            if (!self.appending) self.clearRows();
            const next = try std.json.Stringify.valueAlloc(self.allocator, field(payload, "trail"), .{});
            if (self.trail) |old| self.allocator.free(old);
            self.trail = next;
            const host = try self.allocator.dupeSentinel(u8, str(folder, "target_id"), 0);
            if (self.listing_host) |old| self.allocator.free(old);
            self.listing_host = host;
            const token = str(payload, "snapshot");
            if (self.snapshot) |old| {
                if (!std.mem.eql(u8, old, token)) self.closeDirectory();
            }
            if (self.snapshot == null) self.snapshot = try self.allocator.dupe(u8, token);
            self.has_more = flag(payload, "more");
            self.back.as(gtk.Widget).setSensitive(@intFromBool(flag(payload, "can_back")));
            self.forward.as(gtk.Widget).setSensitive(@intFromBool(flag(payload, "can_forward")));
            const query = str(payload, "query");
            if (!std.mem.eql(u8, query, std.mem.span(self.search.as(gtk.Editable).getText()))) {
                const text = try self.allocator.dupeSentinel(u8, query, 0);
                defer self.allocator.free(text);
                self.populating = true;
                self.search.as(gtk.Editable).setText(text);
                self.populating = false;
            }
            if (self.directory == null) self.directory = try self.arena.allocator().dupe(u8, str(folder, "path"));
            const rows = field(payload, "entries");
            if (rows != .array) return;
            for (rows.array.items) |row| {
                const path = try std.fmt.allocPrint(self.arena.allocator(), "{s}/{s}", .{
                    std.mem.trimEnd(u8, str(folder, "path"), "/"), str(row, "name"),
                });
                const stamp = field(row, "modified_unix_seconds");
                const detail = if (stamp == .integer)
                    try std.fmt.allocPrint(self.arena.allocator(), "{s} · {s}", .{ str(row, "kind"), try self.formatTime(stamp.integer) })
                else
                    str(row, "kind");
                try self.addRow(.{
                    .host = str(folder, "target_id"),
                    .path = path,
                    .local = "",
                    .kind = str(row, "kind"),
                    .id = "",
                    .notification = "",
                }, str(row, "name"), detail, field(row, "size"));
            }
            self.download_next = null;
            self.restoreLocation();
            self.changedBar(null);
            self.setText(str(payload, "notice"));
            if (self.selecting_all) {
                if(self.has_more) return self.browse("more");
                self.selecting_all=false;
                _=self.multi.as(gtk.SelectionModel).selectAll();
            }
            const selected = str(payload, "selected_path");
            if (selected.len != 0 and !self.appending) {
                for (self.rows.items, 0..) |row, i| {
                    if (!std.mem.eql(u8, row.path, selected)) continue;
                    _ = self.multi.as(gtk.SelectionModel).selectItem(@intCast(i), 1);
                    self.table.scrollTo(@intCast(i), null, .flags_select, null);
                    break;
                }
            }
        } else if (std.mem.eql(u8, kind, "history")) {
            const rows = field(payload, "downloads");
            const uploads = field(payload, "uploads");
            const received = field(payload, "received");
            const order = field(payload, "order");
            if (rows != .array or uploads != .array or received != .array or order != .array) return error.InvalidHistory;
            if (order.array.items.len != rows.array.items.len + uploads.array.items.len + received.array.items.len) return error.InvalidHistory;
            var up: usize = 0;
            var down: usize = 0;
            var incoming: usize = 0;
            for (order.array.items) |cursor| {
                const source_kind = str(cursor, "kind");
                const is_received = std.mem.eql(u8, source_kind, "received");
                const is_upload = std.mem.eql(u8, source_kind, "upload");
                if (!is_received and !is_upload and !std.mem.eql(u8, source_kind, "download")) return error.InvalidHistory;
                const entries = if (is_received) received.array.items else if (is_upload) uploads.array.items else rows.array.items;
                const index = if (is_received) &incoming else if (is_upload) &up else &down;
                if (index.* >= entries.len) return error.InvalidHistory;
                try self.addTransfer(entries[index.*], cursor, is_upload, is_received);
                index.* += 1;
            }
            if (self.history_cursor) |old| self.allocator.free(old);
            const next = field(payload, "next");
            self.history_cursor = if (next == .object) try std.json.Stringify.valueAlloc(self.allocator, next, .{}) else null;
            self.more.as(gtk.Widget).setVisible(@intFromBool(self.history_cursor != null));
            self.restoreAttachments();
            self.status.setText(if (self.rows.items.len == 0) "No transfers" else "");
        } else if (std.mem.eql(u8, kind, "download_started")) {
            self.status.setText("");
            self.transfersChanged();
        } else if (std.mem.eql(u8, kind, "downloaded")) {
            if (!self.save_only) self.launch(str(field(payload, "download"), "local_path"), false);
            self.status.setText("Downloaded");
            if (self.download_next) |i| self.downloadNext(i);
        } else if (std.mem.eql(u8, kind, "upload_review")) {
            try self.showUploadReview(field(payload, "review"));
            self.status.setText("");
        } else if (std.mem.eql(u8, kind, "upload_status")) {
            const upload = field(payload, "upload");
            const detail = uploadDetail(upload);
            self.setText(detail);
            // Update the displayed attempt without rebuilding the history table.
            for (self.history_rows.items) |*row| {
                if (!std.mem.eql(u8, row.kind, "upload") or !std.mem.eql(u8, row.id, str(upload, "id"))) continue;
                const notification = str(upload, "notification");
                const rejected = str(upload, "rejected_intent");
                if (!std.mem.eql(u8, notification, row.notification)) row.notification = try self.arena.allocator().dupe(u8, notification);
                if (!std.mem.eql(u8, rejected, row.rejected_intent)) row.rejected_intent = try self.arena.allocator().dupe(u8, rejected);
                try self.formatHistory(row, uploadDetailFromRow(row.*));
                for (self.rows.items, 0..) |*visible, index| {
                    if (!std.mem.eql(u8, visible.id, row.id) or !std.mem.eql(u8, visible.kind, row.kind)) continue;
                    visible.* = row.*;
                    const additions = [_:null]?[*:0]const u8{self.displayLabel(row.*).ptr};
                    const position: c_uint = @intCast(index);
                    const selected = self.selectedIndex() == position;
                    self.list.splice(position, 1, @ptrCast(&additions));
                    if (selected) _ = self.multi.as(gtk.SelectionModel).selectItem(position, 1);
                    break;
                }
                return;
            }
            if (self.history.getActive() != 0) self.refresh();
        } else if (std.mem.eql(u8, kind, "closed")) {
            self.status.setText("");
        }
    }
    fn formatTime(self: *Pane, seconds: i64) ![]const u8 {
        const date = c.g_date_time_new_from_unix_local(seconds) orelse return "";
        defer c.g_date_time_unref(date);
        const formatted = c.g_date_time_format(date, "%Y-%m-%d %H:%M") orelse return "";
        defer c.g_free(formatted);
        return self.arena.allocator().dupe(u8, std.mem.span(formatted));
    }
    fn addTransfer(self: *Pane, item: Value, cursor: Value, upload: bool, received: bool) !void {
        const source = field(item, if (upload) "destination" else "source");
        const stamp = field(cursor, "created_unix_ms");
        const a = self.arena.allocator();
        const when = if (stamp == .integer) try self.formatTime(@divFloor(stamp.integer, 1000)) else "";
        const host = str(item, if (received) "device_name" else "host_name");
        const title = if (!received) str(item, "session_name") else if (std.mem.eql(u8, str(item, "platform"), "ios")) "Received · iOS" else "Received · Android";
        const origin_key = str(item, "codex_origin");
        const row = Row{
            .host = if (received) "local" else str(source, "target_id"),
            .path = if (received) str(item, "local_path") else str(source, "path"),
            .local = str(item, "local_path"),
            .kind = if (received) "received" else if (upload) "upload" else "file",
            .missing = received and flag(item, "missing"),
            .id = if (received) str(item, "attachment_id") else if (upload) str(item, "id") else str(cursor, "download_id"),
            .notification = str(item, "notification"),
            .rejected_intent = str(item, "rejected_intent"),
            .origin = if (origin_key.len == 0 and !upload) "0000000000000000000000000000000000000000000000000000000000000000" else origin_key,
            .host_name = if (host.len > 0) host else str(source, "target_id"),
            .title = if (title.len > 0) title else if (origin_key.len > 0) "Untitled session" else "No session",
            .session = try std.fmt.allocPrint(a, "{s} · {s}", .{
                if (host.len > 0) host else str(source, "target_id"),
                if (title.len > 0) title else if (origin_key.len > 0) "Untitled session" else "No session",
            }),
            .when = when,
        };
        const detail = try std.fmt.allocPrint(a, "{s} · {s} · {s} · {s}", .{ if (received) "Received" else if (upload) uploadDetail(item) else "Downloaded", when, row.host, row.path });
        try self.addRow(row, std.fs.path.basename(row.path), detail, field(item, "size_bytes"));
    }

    fn addRow(self: *Pane, row: Row, name: []const u8, detail: []const u8, size: Value) !void {
        const a = self.arena.allocator();
        var owned = Row{
            .missing = row.missing,
            .host_name = try a.dupe(u8,row.host_name),
            .title = try a.dupe(u8,row.title),
            .origin = try a.dupe(u8, row.origin),
            .session = try a.dupe(u8, row.session),
            .when = row.when,
            .host = try a.dupe(u8, row.host),
            .path = try a.dupe(u8, row.path),
            .local = try a.dupe(u8, row.local),
            .kind = try a.dupe(u8, row.kind),
            .id = try a.dupe(u8, row.id),
            .notification = try a.dupe(u8, row.notification),
            .rejected_intent = try a.dupe(u8, row.rejected_intent),
        };
        const human_size = if (size == .integer) try std.fmt.allocPrint(a, "{d} B", .{size.integer}) else "";
        owned.label = try std.fmt.allocPrintSentinel(a, "{s}\t{s}\t{s}", .{ name, detail, human_size }, 0);
        if (self.history.getActive() != 0) {
            if (row.missing) {
                for (self.attached.items, 0..) |file, index| {
                    if (std.mem.eql(u8, file.id, row.id)) {
                        self.attached.orderedRemove(index).free(self.allocator);
                        break;
                    }
                }
            }
            try self.formatHistory(&owned, if (row.missing) "Missing" else if (std.mem.eql(u8, row.kind, "upload")) uploadDetailFromRow(row) else if (std.mem.eql(u8, row.kind, "received")) "Received" else "↓");
            try self.history_rows.append(a, owned);
            if (!self.matchesHistory(owned)) return;
        }
        try self.rows.append(a, owned);
        self.list.append(self.displayLabel(owned));
    }
    fn uploadDetailFromRow(row: Row) []const u8 {
        return if (row.notification.len == 0) "↑" else row.notification;
    }
    fn formatHistory(self:*Pane,row:*Row,status:[]const u8) !void {
        const a = self.arena.allocator();
        const name = std.fs.path.basename(row.path);
        row.label = try std.fmt.allocPrintSentinel(a,"{s} {s}\t{s}\t{s}\t{s}\t{s}",.{status,name,row.host_name,row.title,row.path,row.when},0);
        row.medium = try std.fmt.allocPrintSentinel(a,"{s} {s}\n{s}\t{s}\t{s}",.{status,name,row.path,row.session,row.when},0);
        row.compact = try std.fmt.allocPrintSentinel(a,"{s} {s}\n{s}\n{s} · {s}",.{status,name,row.session,row.when,row.path},0);
    }
    fn displayLabel(self: *Pane, row: Row) [:0]const u8 {
        if (row.compact.len == 0) return row.label;
        return switch (self.historyLayout) { 3 => row.compact, 2 => row.medium, else => row.label };
    }
    fn matchesHistory(self: *Pane, row: Row) bool {
        const query = std.mem.span(self.history_search.as(gtk.Editable).getText());
        return query.len == 0 or std.ascii.findIgnoreCase(std.fs.path.basenamePosix(row.path), query) != null or std.ascii.findIgnoreCase(row.session, query) != null;
    }
    fn filterHistory(_: *gtk.Editable, self: *Pane) callconv(.c) void {
        if (self.history.getActive() == 0) return;
        self.syncing = true;
        defer {
            self.syncing = false;
            self.restoreAttachments();
        }
        const selected = self.selectedIndex();
        const previous = if (selected < self.rows.items.len) self.rows.items[selected] else null;
        self.rows.ensureTotalCapacity(self.arena.allocator(), self.history_rows.items.len) catch return;
        const empty = [_:null]?[*:0]const u8{};
        self.list.splice(0, self.list.as(gio.ListModel).getNItems(), @ptrCast(&empty));
        self.rows.clearRetainingCapacity();
        for (self.history_rows.items) |row| {
            if (!self.matchesHistory(row)) continue;
            self.rows.appendAssumeCapacity(row);
            self.list.append(self.displayLabel(row));
            if (previous) |old| {
                if (std.mem.eql(u8, row.kind, old.kind) and std.mem.eql(u8, row.id, old.id))
                    _ = self.multi.as(gtk.SelectionModel).selectItem(@intCast(self.rows.items.len - 1), 1);
            }
        }
        self.status.setText(if (self.rows.items.len == 0) "No matching transfers" else "");
        self.updateActions();
    }
    fn canManage(self: *Pane) bool {
        return self.management_enabled and self.task_view.getActive() == 0 and !self.historyActive() and
            self.snapshot != null and self.directory != null and self.request_id == null and self.trash_batch == null and
            self.transfer_id == null and std.mem.eql(u8, self.hostID(), self.listing_host orelse return false);
    }
    fn createClicked(button: *gtk.Button, self: *Pane) callconv(.c) void {
        self.edit(if (button == self.new_folder) .new_folder else .new_file);
    }
    fn countSelected(self: *Pane) usize {
        var count: usize = 0;
        for (self.rows.items, 0..) |_, i| {
            if (self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) != 0) count += 1;
        }
        return count;
    }
    fn blankMenu(click: *gtk.GestureClick, _: c_int, x: f64, y: f64, self: *Pane) callconv(.c) void {
        if (self.canManage() and self.popup == null) self.showMenu(click, x, y, false);
    }
    fn menuButton(self: *Pane, box: *gtk.Box, action: Edit, title: [:0]const u8) void {
        const b = gtk.Button.newWithLabel(title);
        b.as(gtk.Widget).addCssClass("flat");
        b.as(gtk.Widget).setName(@tagName(action));
        if (action == .paste and !self.canPaste()) {
            b.as(gtk.Widget).setSensitive(0);
            b.as(gtk.Widget).setTooltipText("Copy or cut from this Host. Use Upload or Download between Hosts.");
        }
        _ = gtk.Button.signals.clicked.connect(b, *Pane, menuClicked, self, .{});
        box.append(b.as(gtk.Widget));
    }
    fn canPaste(self: *Pane) bool {
        const clip = (Clipboard.value orelse return false).value;
        return std.mem.eql(u8, str(field(clip, "location"), "target_id"), self.hostID());
    }
    fn showMenu(self: *Pane, click: *gtk.GestureClick, x: f64, y: f64, on_row: bool) void {
        if (self.popup != null or self.menu != null) return;
        const widget = click.as(gtk.EventController).getWidget() orelse return;
        const pop = gtk.Popover.new();
        self.popup = pop;
        const box = gtk.Box.new(.vertical, 0);
        if (on_row) {
            if (self.countSelected() == 1) {
                self.menuButton(box, .open, "Open");
                const index = self.selectedIndex();
                if (index < self.rows.items.len and !std.mem.eql(u8, self.hostID(), "local") and std.mem.eql(u8, self.rows.items[index].kind, "file"))
                    self.menuButton(box, .download, "Download To…");
                self.menuButton(box, .rename, "Rename…");
                self.menuButton(box, .properties, "Properties");
            }
            self.menuButton(box, .copy, "Copy");
            self.menuButton(box, .cut, "Cut");
            self.menuButton(box, .paths, "Copy Paths");
            if (std.mem.eql(u8, self.hostID(), "local")) self.menuButton(box, .trash, "Move to Trash…");
        } else {
            self.menuButton(box, .new_folder, "New Folder…");
            self.menuButton(box, .new_file, "New File…");
            self.menuButton(box, .hidden, if (self.hidden.getActive() != 0) "Hide Hidden Files" else "Show Hidden Files");
            self.menuButton(box, .refresh, "Refresh");
        }
        self.menuButton(box, .paste, "Paste");
        self.menuButton(box, .select_all, "Select All");
        const scroll = gtk.ScrolledWindow.new();
        scroll.setPolicy(.never, .automatic);
        scroll.setMaxContentHeight(380);
        scroll.setPropagateNaturalHeight(1);
        scroll.setChild(box.as(gtk.Widget));
        pop.setChild(scroll.as(gtk.Widget));
        pop.as(gtk.Widget).setParent(widget);
        const rect = gdk.Rectangle{ .f_x = @intFromFloat(x), .f_y = @intFromFloat(y), .f_width = 1, .f_height = 1 };
        pop.setPointingTo(&rect);
        _ = gtk.Popover.signals.closed.connect(pop, *Pane, menuClosed, self, .{});
        pop.popup();
    }
    fn menuClosed(pop: *gtk.Popover, self: *Pane) callconv(.c) void {
        self.popup = null;
        pop.as(gtk.Widget).unparent();
    }
    fn menuClicked(button: *gtk.Button, self: *Pane) callconv(.c) void {
        const action = std.meta.stringToEnum(Edit, std.mem.span(button.as(gtk.Widget).getName())) orelse return;
        if (self.popup) |pop| pop.popdown();
        self.edit(action);
    }
    fn edit(self: *Pane, action: Edit) void {
        if (!self.canManage() or self.menu != null) return;
        const count = self.countSelected();
        switch (action) {
            .new_file, .new_folder => self.nameDialog(action, "", ""),
            .rename => {
                if (count != 1) return;
                const name = self.allocator.dupeSentinel(u8, std.fs.path.basenamePosix(self.rows.items[self.selectedIndex()].path), 0) catch return;
                defer self.allocator.free(name);
                self.nameDialog(action, name, "");
            },
            .properties, .calculate_size => if (count == 1) self.manage(action, null, "ask"),
            .open => if (count == 1) self.open(self.selectedIndex()),
            .download => chooseDownload(self.save_button, self),
            .copy, .cut => if (count != 0) self.manage(action, null, "ask"),
            .paste => if (self.canPaste()) self.manage(action, null, "ask") else self.status.setText("Paste requires a selection from this Host. Use Upload or Download."),
            .trash => if (count != 0 and std.mem.eql(u8, self.hostID(), "local")) self.managementDialog("Move selection to Trash?", self.directory.?, .trash),
            .select_all => {
                self.selecting_all = self.has_more;
                if (self.selecting_all) self.browse("more") else _ = self.multi.as(gtk.SelectionModel).selectAll();
            },
            .refresh => self.refresh(),
            .hidden => self.hidden.setActive(@intFromBool(self.hidden.getActive() == 0)),
            .paths => {
                var paths: std.ArrayList(u8) = .empty;
                defer paths.deinit(self.allocator);
                for (self.rows.items, 0..) |row, i| {
                    if (self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) == 0) continue;
                    if (paths.items.len != 0) paths.append(self.allocator, '\n') catch return;
                    paths.appendSlice(self.allocator, row.path) catch return;
                }
                paths.append(self.allocator, 0) catch return;
                self.table.as(gtk.Widget).getClipboard().setText(@ptrCast(paths.items.ptr));
                self.status.setText("Paths copied");
            },
        }
    }
    fn nameDialog(self: *Pane, action: Edit, initial: [:0]const u8, reason: []const u8) void {
        const title: [:0]const u8 = switch (action) {
            .new_file => "New File",
            .new_folder => "New Folder",
            else => "Rename",
        };
        const body = std.fmt.allocPrintSentinel(self.allocator, "{s} · {s}\n{s}", .{ self.hostID(), self.directory orelse return, reason }, 0) catch return;
        defer self.allocator.free(body);
        const dialog = adw.MessageDialog.new(self.window, title, body);
        const entry = gtk.Entry.new();
        self.editor = entry;
        self.editing = action;
        entry.setPlaceholderText("Name");
        entry.as(gtk.Editable).setText(initial);
        entry.setActivatesDefault(1);
        dialog.setExtraChild(entry.as(gtk.Widget));
        dialog.addResponse("apply", if (action == .rename) "Rename" else "Create");
        dialog.setDefaultResponse("apply");
        self.presentEdit(dialog, "cancel");
        _ = entry.as(gtk.Widget).grabFocus();
    }
    fn managementDialog(self: *Pane, title: [:0]const u8, body: []const u8, action: Edit) void {
        const dialog = adw.MessageDialog.new(self.window, title, null);
        const label = gtk.Label.new("");
        const text = self.allocator.dupeSentinel(u8, body, 0) catch return;
        defer self.allocator.free(text);
        label.setText(text);
        label.setSelectable(1);
        label.setWrap(1);
        label.setWrapMode(.char);
        label.setMaxWidthChars(52);
        const box = gtk.Box.new(.vertical, 4);
        box.append(label.as(gtk.Widget));
        dialog.setExtraChild(scrollReview(box));
        switch (action) {
            .paste => {
                dialog.addResponse("keep_both", "Keep Both");
                dialog.addResponse("skip", "Skip");
            },
            .trash => dialog.addResponse("trash", "Move to Trash"),
            .calculate_size => dialog.addResponse("size", "Calculate size"),
            else => {},
        }
        self.presentEdit(dialog, if (action == .refresh) "refresh" else "cancel");
    }
    fn presentEdit(self: *Pane, dialog: *adw.MessageDialog, close: [:0]const u8) void {
        self.menu = dialog;
        dialog.addResponse(close, "Close");
        dialog.setCloseResponse(close);
        _ = adw.MessageDialog.signals.response.connect(dialog, *Pane, editResponse, self, .{});
        dialog.as(gtk.Window).present();
    }
    fn editResponse(dialog: *adw.MessageDialog, result: [*:0]const u8, self: *Pane) callconv(.c) void {
        if (self.menu != dialog) return;
        self.menu = null;
        const entry = self.editor;
        self.editor = null;
        if (!self.canManage()) return;
        const choice = std.mem.span(result);
        if (std.mem.eql(u8, choice, "apply")) {
            const name = std.mem.span((entry orelse return).as(gtk.Editable).getText());
            if (self.submitted_name) |old| self.allocator.free(old);
            self.submitted_name = self.allocator.dupeSentinel(u8, name, 0) catch null;
            self.manage(self.editing orelse return, name, "ask");
        } else if (std.mem.eql(u8, choice, "keep_both") or std.mem.eql(u8, choice, "skip")) {
            self.manage(.paste, null, choice);
        } else if (std.mem.eql(u8, choice, "trash")) {
            self.manage(.trash, null, "ask");
        } else if (std.mem.eql(u8, choice, "size")) {
            self.manage(.calculate_size, null, "ask");
        } else {
            if (std.mem.eql(u8, choice, "refresh")) self.refresh();
            _ = self.table.as(gtk.Widget).grabFocus();
        }
    }
    fn manage(self: *Pane, action: Edit, name: ?[]const u8, conflict: []const u8) void {
        if (!self.canManage()) return;
        var names: std.ArrayList([]const u8) = .empty;
        defer names.deinit(self.allocator);
        if (action != .new_file and action != .new_folder and action != .paste) {
            for (self.rows.items, 0..) |row, i| {
                if (self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) != 0) names.append(self.allocator, std.fs.path.basenamePosix(row.path)) catch return;
            }
        }
        const clip: Value = if (action == .paste) (Clipboard.value orelse return).value else .null;
        self.editing = action;
        self.submitted_generation = Clipboard.generation;
        self.submit(.{ .kind = "manage", .action = @tagName(action), .location = .{ .target_id = self.hostID(), .path = self.directory.? }, .snapshot = self.snapshot.?, .names = names.items, .name = name, .clipboard = clip, .conflict = conflict });
    }
    fn managed(self: *Pane, payload: Value) !void {
        if (self.submitted_name) |old| self.allocator.free(old);
        self.submitted_name = null;
        const action = self.editing orelse return;
        self.editing = null;
        const clip = field(payload, "clipboard");
        const msg = str(payload, "notice");
        const reveal = str(payload, "reveal");
        const conflict = str(payload, "conflict");
        const job = str(payload, "job_id");
        if (clip == .object) {
            const bytes = try std.json.Stringify.valueAlloc(self.allocator, clip, .{});
            defer self.allocator.free(bytes);
            Clipboard.clear();
            Clipboard.value = try std.json.parseFromSlice(Value, std.heap.page_allocator, bytes, .{ .allocate = .alloc_always });
            self.setText(msg);
            self.refreshCut();
        } else if (reveal.len != 0) {
            if (self.reveal_name) |old| self.allocator.free(old);
            self.reveal_name = try self.allocator.dupe(u8, reveal);
            self.refresh();
        } else if (conflict.len != 0) {
            self.managementDialog("Name already exists · apply to all conflicts", conflict, .paste);
        } else if (job.len != 0) {
            const id = try self.allocator.dupe(u8, job);
            errdefer self.allocator.free(id);
            try self.browser_jobs.append(self.allocator, .{
                .id = id,
                .generation = self.submitted_generation,
                .paste = action == .paste,
            });
            self.transfersChanged();
            self.status.setText("Started · see Transfers");
        } else if (action == .properties) {
            self.status.setText("");
            self.managementDialog("Properties", msg, if (flag(payload, "directory")) .calculate_size else .properties);
        } else if (action == .trash and std.mem.eql(u8, self.hostID(), "local")) {
            const paths = field(payload, "trash_paths");
            if (paths != .array or paths.array.items.len == 0) return;
            const data = try std.json.Stringify.valueAlloc(self.allocator, paths, .{});
            defer self.allocator.free(data);
            const batch = try self.allocator.create(TrashBatch);
            errdefer self.allocator.destroy(batch);
            batch.* = .{ .owner = self, .allocator = self.allocator, .paths = try std.json.parseFromSlice([][:0]const u8, self.allocator, data, .{ .allocate = .alloc_always }) };
            self.trash_batch = batch;
            self.status.setText("Moving to Trash…");
            batch.next();
        } else self.setText(msg);
    }
    const TrashBatch = struct {
        owner: ?*Pane,
        allocator: std.mem.Allocator,
        paths: std.json.Parsed([][:0]const u8),
        index: usize = 0,
        fn next(batch: *TrashBatch) void {
            const file = gio.File.newForPath(batch.paths.value[batch.index]);
            defer file.as(gobject.Object).unref();
            file.trashAsync(0, null, finished, batch);
        }
        fn finished(obj: ?*gobject.Object, res: *gio.AsyncResult, ptr: ?*anyopaque) callconv(.c) void {
            const batch: *TrashBatch = @ptrCast(@alignCast(ptr.?));
            const file: *gio.File = @ptrCast(obj.?);
            var failure: ?*glib.Error = null;
            const ok = file.trashFinish(res, &failure) != 0;
            defer if (failure) |e| e.free();
            if (ok) batch.index += 1;
            if (ok and batch.index < batch.paths.value.len and batch.owner != null) return batch.next();
            defer batch.allocator.destroy(batch);
            defer batch.paths.deinit();
            const pane = batch.owner orelse return;
            pane.trash_batch = null;
            pane.updateActions();
            if (!std.mem.eql(u8, pane.hostID(), "local") or !pane.canManage()) return;
            if (ok) {
                pane.refresh();
            } else {
                // Replacing the listing closes its dialog. Defer a partial
                // batch refresh until the user has read the system error.
                pane.status.setText("Move to Trash failed");
                const reason = if (failure) |e| std.mem.span(e.f_message orelse return) else "System trash unavailable";
                const note = std.fmt.allocPrint(batch.allocator, "{s}\n{s}", .{ batch.paths.value[batch.index], reason }) catch return;
                defer batch.allocator.free(note);
                pane.managementDialog("Move to Trash failed", note, .refresh);
            }
        }
    };
    fn refreshCut(self: *Pane) void {
        if (self.historyActive() or self.task_view.getActive() != 0) return;
        const list = self.list.as(gio.ListModel);
        if (list.getNItems() > 0) list.itemsChanged(0, list.getNItems(), list.getNItems());
    }
    fn cutRow(self: *Pane, i: usize) bool {
        if (i >= self.rows.items.len or self.historyActive() or !self.canPaste()) return false;
        const clip = Clipboard.value.?.value;
        if (!flag(clip, "cut") or !std.mem.eql(u8, str(field(clip, "location"), "path"), self.directory orelse return false)) return false;
        const names = field(clip, "names");
        if (names == .array) for (names.array.items) |name| {
            if (name == .string and std.mem.eql(u8, name.string, std.fs.path.basenamePosix(self.rows.items[i].path))) return true;
        };
        return false;
    }
    fn jobReceipt(self: *Pane, row: Value) void {
        if (!flag(row, "dismiss")) return;
        for (self.browser_jobs.items, 0..) |job, i| {
            if (!std.mem.eql(u8, job.id, str(row, "id"))) continue;
            self.allocator.free(self.browser_jobs.swapRemove(i).id);
            if (Clipboard.generation == job.generation and flag(row, "clear_cut")) Clipboard.clear();
            if (!self.canManage() or !std.mem.eql(u8, self.hostID(), str(row, "target_id")) or
                !std.mem.eql(u8, self.directory.?, str(row, "path"))) return;
            if (job.paste) self.refresh();
            self.setText(str(row, "message"));
            return;
        }
    }
    fn setupCell(_: *gtk.SignalListItemFactory, object: *gobject.Object, self: *Pane) callconv(.c) void {
        const item = gobject.ext.cast(gtk.ListItem, object) orelse return;
        const cell = gtk.Label.new("");
        cell.setXalign(0);
        cell.setEllipsize(.end);
        cell.as(gobject.Object).setData("browser-pane", self);
        item.setChild(cell.as(gtk.Widget));
        const click = gtk.GestureClick.new();
        click.as(gtk.GestureSingle).setButton(3);
        click.as(gobject.Object).setData("file-item", item);
        _ = gtk.GestureClick.signals.pressed.connect(click, *Pane, contextMenu, self, .{});
        cell.as(gtk.Widget).addController(click.as(gtk.EventController));
    }
    fn contextMenu(click: *gtk.GestureClick, _: c_int, x: f64, y: f64, self: *Pane) callconv(.c) void {
        if (self.canManage()) {
            const item: *gtk.ListItem = @ptrCast(@alignCast(click.as(gobject.Object).getData("file-item") orelse return));
            const i = item.getPosition();
            if (i >= self.rows.items.len) return;
            const model = self.multi.as(gtk.SelectionModel);
            if (model.isSelected(i) == 0) _ = model.selectItem(i, 1);
            _ = click.as(gtk.Gesture).setState(.claimed);
            return self.showMenu(click, x, y, true);
        }
        if (!self.historyActive() or self.menu != null or self.transfer_id != null) return;
        const item: *gtk.ListItem = @ptrCast(@alignCast(click.as(gobject.Object).getData("file-item") orelse return));
        const i = item.getPosition();
        if (i >= self.rows.items.len) return;
        const row = self.rows.items[i];
        if (row.local.len == 0 or std.mem.eql(u8, row.kind, "received")) return;
        self.menu_index = i;
        const title = self.allocator.dupeSentinel(u8, row.path, 0) catch return;
        defer self.allocator.free(title);
        const dialog = adw.MessageDialog.new(self.window, "History", title);
        self.menu = dialog;
        dialog.addResponse("cancel", "Cancel");
        dialog.addResponse("upload", "Upload to Original Folder…");
        if (std.mem.trim(u8, row.origin, "0").len != 0) dialog.addResponse("switch", "Switch to This Session");
        dialog.setCloseResponse("cancel");
        _ = adw.MessageDialog.signals.response.connect(dialog, *Pane, contextAction, self, .{});
        dialog.as(gtk.Window).present();
    }
    fn contextAction(dialog: *adw.MessageDialog, action: [*:0]const u8, self: *Pane) callconv(.c) void {
        if (self.menu != dialog) return;
        self.menu = null;
        if (!self.historyActive() or self.menu_index >= self.rows.items.len) return;
        const row = self.rows.items[self.menu_index];
        if (std.mem.eql(u8, std.mem.span(action), "upload")) self.submit(.{ .kind = "prepare_upload", .download_id = row.id });
        if (std.mem.eql(u8, std.mem.span(action), "switch")) {
            const draft = @import("main.zig").fileDraft(self) orelse return;
            draft.pick(row.origin, row.session, row.host);
        }
    }
    fn bindCell(_: *gtk.SignalListItemFactory, object: *gobject.Object, data: ?*anyopaque) callconv(.c) void {
        const index = @intFromPtr(data orelse return) - 1;
        const item = gobject.ext.cast(gtk.ListItem, object) orelse return;
        const value = gobject.ext.cast(gtk.StringObject, item.getItem() orelse return) orelse return;
        const widget = item.getChild() orelse return;
        const label = gobject.ext.cast(gtk.Label, widget.as(gobject.Object)) orelse return;
        var fields = std.mem.splitScalar(u8, std.mem.span(value.getString()), '\t');
        var column: usize = 0;
        while (column < index) : (column += 1) _ = fields.next();
        const text = std.heap.page_allocator.dupeSentinel(u8, fields.next() orelse "", 0) catch return;
        defer std.heap.page_allocator.free(text);
        if (widget.as(gobject.Object).getData("browser-pane")) |ptr| {
            const pane:*Pane=@ptrCast(@alignCast(ptr));
            widget.setOpacity(if(pane.cutRow(item.getPosition())) 0.48 else 1.0);
        }
        label.setText(text);
        widget.setTooltipText(text);
    }
    fn icon(name: [:0]const u8, tooltip: [:0]const u8) *gtk.Button {
        const button = gtk.Button.newFromIconName(name);
        button.as(gtk.Widget).setTooltipText(tooltip);
        return button;
    }
    fn flag(object: Value, key: []const u8) bool {
        const value = field(object, key);
        return value == .bool and value.bool;
    }
    pub fn historyActive(self: *Pane) bool {
        return self.history.getActive() != 0 and self.task_view.getActive() == 0;
    }
    pub fn origin(self: *Pane) ?[]const u8 {
        if (self.attached.items.len == 0) return null;
        const key = self.attached.items[0].origin;
        for (self.attached.items) |file| if (!std.mem.eql(u8, key, file.origin)) return null;
        return key;
    }
    fn changedBar(self: *Pane, clear: ?[]const u8) void {
        @import("main.zig").historyBarChanged(self, clear);
    }
    fn selectedIndex(self: *Pane) c_uint {
        if (!self.list_is_history or self.attached.items.len < 2) {
            for (self.rows.items, 0..) |_, i| {
                if (self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) != 0) return @intCast(i);
            }
        }
        return std.math.maxInt(c_uint);
    }
    fn hasFile(self: *Pane, id: []const u8) bool {
        for (self.attached.items) |file| if (std.mem.eql(u8, file.id, id)) return true;
        return false;
    }
    fn restoreAttachments(self: *Pane) void {
        if (self.syncing or !self.list_is_history) return;
        self.syncing = true;
        defer self.syncing = false;
        const model = self.multi.as(gtk.SelectionModel);
        _ = model.unselectAll();
        for (self.rows.items, 0..) |row, i| {
            if (row.origin.len != 0 and self.hasFile(row.id)) _ = model.selectItem(@intCast(i), 0);
        }
        self.updateActions();
    }
    fn historySelection(model: *gtk.SelectionModel, _: c_uint, _: c_uint, self: *Pane) callconv(.c) void {
        if (self.syncing) return;
        if (!self.list_is_history or !self.historyActive()) return self.updateActions();
        var selected: usize = 0;
        var eligible: usize = 0;
        var first: ?c_uint = null;
        for (self.rows.items, 0..) |row, i| {
            if (model.isSelected(@intCast(i)) == 0) continue;
            if (first == null) first = @intCast(i);
            selected += 1;
            if (row.missing or row.local.len == 0) continue;
            eligible += 1;
            if (!self.hasFile(row.id)) {
                const file = Attachment.copy(self.allocator, row) catch continue;
                self.attached.append(self.allocator, file) catch file.free(self.allocator);
            }
        }
        if (eligible == 0 and selected > 0) {
            if (self.attached.items.len != 0) {
                self.restoreAttachments();
                self.status.setText("Choose downloaded copies to quote.");
            } else if (selected > 1) {
                self.syncing = true;
                _ = model.selectItem(first.?, 1);
                self.syncing = false;
            }
            self.updateActions();
            return;
        }
        for (self.rows.items, 0..) |row, i| {
            if (model.isSelected(@intCast(i)) != 0) continue;
            for (self.attached.items, 0..) |file, j| {
                if (std.mem.eql(u8, file.id, row.id)) {
                    self.attached.orderedRemove(j).free(self.allocator);
                    break;
                }
            }
        }
        if (selected != eligible) self.restoreAttachments();
        self.updateActions();
        self.changedBar(null);
    }

    pub fn scrollReview(box: *gtk.Box) *gtk.Widget {
        const scroll = gtk.ScrolledWindow.new();
        scroll.setMinContentHeight(180);
        scroll.setMinContentWidth(380);
        scroll.setChild(box.as(gtk.Widget));
        return scroll.as(gtk.Widget);
    }
    fn searchField(self: *Pane) *gtk.Entry {
        return if (self.history.getActive() != 0) self.history_search else self.search;
    }
    fn submitSearch(_: *gtk.Entry, self: *Pane) callconv(.c) void {
        self.search_button.popdown();
        if (self.rows.items.len != 0) {
            if (self.historyActive()) {
                _ = self.multi.as(gtk.SelectionModel).selectItem(0, 1);
            } else _ = self.multi.as(gtk.SelectionModel).selectItem(0, 1);
        }
        _ = self.table.as(gtk.Widget).grabFocus();
    }
    fn focusSearch(_: *gtk.Widget, self: *Pane) callconv(.c) void {
        _ = self.searchField().as(gtk.Widget).grabFocus();
    }
    fn browserKey(_: *gtk.EventControllerKey, key: c_uint, _: c_uint, mods: gdk.ModifierType, self: *Pane) callconv(.c) c_int {
        if (self.task_view.getActive() != 0 or self.transfer_id != null) return 0;
        if (self.canManage()) {
            if (self.window.getFocus()) |focus| {
                const view = self.table.as(gtk.Widget);
                if (focus == self.root.as(gtk.Widget) or focus == view or focus.isAncestor(view) != 0) {
                    const shortcut: ?Edit = if (mods.control_mask and !mods.alt_mask and !mods.super_mask)
                        (if (mods.shift_mask) switch (key) {
                            gdk.KEY_N, gdk.KEY_n => .new_folder,
                            else => null,
                        } else switch (key) {
                            gdk.KEY_a => .select_all,
                            gdk.KEY_c => .copy,
                            gdk.KEY_x => .cut,
                            gdk.KEY_v => .paste,
                            else => null,
                        })
                    else if (mods.alt_mask and key == gdk.KEY_Return) .properties else if (!mods.alt_mask and !mods.control_mask and !mods.shift_mask and !mods.super_mask)
                        switch (key) {
                            gdk.KEY_F2 => .rename,
                            gdk.KEY_Delete => if (std.mem.eql(u8, self.hostID(), "local")) .trash else null,
                            else => null,
                        }
                    else
                        null;
                    if (shortcut) |action| {
                        self.edit(action);
                        return 1;
                    }
                }
            }
        }
        if (mods.control_mask and !mods.shift_mask and !mods.alt_mask and !mods.super_mask) {
            if (key == gdk.KEY_f) {
                self.search_button.popup();
                return 1;
            }
            if (key == gdk.KEY_l and self.history.getActive() == 0) {
                self.search_button.popdown();
                self.editPath();
                return 1;
            }
        }
        if (key != gdk.KEY_Escape) return 0;
        const focus = self.window.getFocus() orelse return 0;
        const search = self.searchField().as(gtk.Widget);
        const path = self.path.as(gtk.Widget);
        if (focus == search or focus.isAncestor(search) != 0) {
            self.searchField().as(gtk.Editable).setText("");
            self.search_button.popdown();
        } else if (focus == path or focus.isAncestor(path) != 0) {
            self.download_next = null;
            self.restoreLocation();
        } else return 0;
        _ = self.table.as(gtk.Widget).grabFocus();
        return 1;
    }
    fn historyStep(button: *gtk.Button, self: *Pane) callconv(.c) void {
        self.browse(if (button == self.back) "back" else "forward");
    }
    fn searchChanged(_: *gtk.Editable, self: *Pane) callconv(.c) void {
        if (!self.populating) self.browse("filter");
    }
    fn hiddenChanged(_: *gtk.ToggleButton, self: *Pane) callconv(.c) void {
        self.browse("filter");
    }
    fn copyPath(button: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        const path = if (button == self.copy_dir) self.directory orelse return else blk: {
            if (index >= self.rows.items.len) return;
            const row = self.rows.items[index];
            break :blk if (button == self.copy_local) row.local else row.path;
        };
        const text = self.allocator.dupeSentinel(u8, path, 0) catch return;
        defer self.allocator.free(text);
        button.as(gtk.Widget).getClipboard().setText(text);
        self.status.setText("Path copied");
    }
    pub fn hostID(self: *Pane) []const u8 {
        return std.mem.span(self.host.as(gtk.ComboBox).getActiveId() orelse return self.initial_host orelse "");
    }
    pub fn barMode(self: *Pane) []const u8 {
        return if (self.task_view.getActive()!=0) "transfers" else if (self.historyActive()) "history" else "browse";
    }
    fn hostChanged(_: *gtk.ComboBox, self: *Pane) callconv(.c) void {
        if (self.populating) return;
        self.clearRows();
        self.closeDirectory();
        self.has_more = false;
        if (self.listing_host) |old| self.allocator.free(old);
        self.listing_host = null;
        if (self.remote_selection) |old| self.allocator.free(old);
        self.remote_selection = null;
        self.populating = true;
        self.search.as(gtk.Editable).setText("");
        self.populating = false;
        self.back.as(gtk.Widget).setSensitive(0);
        self.forward.as(gtk.Widget).setSensitive(0);
        while (self.crumbs.as(gtk.Widget).getFirstChild()) |child| self.crumbs.remove(child);
        self.addCrumb("/", "/", true);
        self.changedBar(null);
        self.navigate("/");
    }
    fn entered(_: *gtk.Entry, self: *Pane) callconv(.c) void {
        // The path editor disappears after navigation. An empty ColumnView
        // has no row to take focus, so keep keyboard actions on the Pane.
        _ = self.root.as(gtk.Widget).grabFocus();
        self.browse("visit");
    }
    fn orderChanged(_: *gtk.ComboBox, self: *Pane) callconv(.c) void {
        if (!self.populating and self.history.getActive() == 0) self.browse("filter");
    }
    fn currentTask(self: *Pane) Value {
        const parsed = self.tasks orelse return .null;
        const rows = field(parsed.value, "rows");
        const index = self.task_selection.getSelected();
        return if (rows == .array and index < rows.array.items.len) rows.array.items[index] else .null;
    }

    pub fn transfersChanged(self: *Pane) void {
        if (!self.transfers_enabled) return;
        if (self.task_request != null) {
            self.tasks_dirty = true;
            return;
        }
        self.task_request = self.emit(.{ .kind = "transfers" });
    }

    pub fn taskLabel(self: *Pane) ?[*:0]const u8 {
        if (self.task_action != null) return null;
        const row = self.currentTask();
        for (task_keys, self.task_buttons) |key, button| {
            if (flag(row,key)) return button.getLabel();
        }
        return null;
    }
    pub fn taskStatus(self: *Pane) []const u8 {
        return str(self.currentTask(), "phase");
    }
    pub fn runTask(self: *Pane) void {
        if (self.task_view.getActive()==0) return;
        for (task_keys, self.task_buttons) |key, button| {
            if (flag(self.currentTask(),key)) return taskClicked(button,self);
        }
    }
    fn taskClicked(button: *gtk.Button, self: *Pane) callconv(.c) void {
        const row = self.currentTask();
        const id = str(row, "id");
        if (id.len == 0 or self.task_action != null) return;
        for (self.task_buttons, task_commands) |candidate, cmd| {
            if (button != candidate) continue;
            if (std.mem.eql(u8, cmd, "cancel_transfer") and !flag(row,"dismiss")) return self.confirmCancel(id);
            self.task_action = self.emit(.{ .kind = cmd, .id = id });
            self.updateActions();
            return;
        }
    }

    fn showTasks(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.task_selection.setSelected(0);
        self.task_view.setActive(1);
    }

    fn showTransfers(self: *Pane, payload: Value) !void {
        defer if (self.task_view.getActive()!=0) self.changedBar(null);
        const bytes = try std.json.Stringify.valueAlloc(self.allocator, payload, .{});
        defer self.allocator.free(bytes);
        const parsed = try std.json.parseFromSlice(Value, self.allocator, bytes, .{ .allocate = .alloc_always });
        const previous = self.tasks;
        defer if (previous) |old| old.deinit();
        const selected = str(self.currentTask(), "id");
        self.tasks = parsed;
        const items = field(parsed.value, "rows");
        if (items != .array) return;
        const rows = items.array.items;
        const was = self.task_list.as(gio.ListModel).getNItems();
        var chosen: u32 = 0;
        for (rows, 0..) |row, i| {
            self.jobReceipt(row);
            const path = str(row, "path");
            const name = std.fs.path.basenamePosix(path);
            const n = field(row, "bytes");
            const total = field(row, "total");
            const amount = try std.fmt.allocPrint(self.allocator, "{d} B", .{if (n == .integer) n.integer else 0});
            defer self.allocator.free(amount);
            const size = if (total == .integer) try std.fmt.allocPrint(self.allocator, "{s} / {d} B", .{ amount, total.integer }) else try self.allocator.dupe(u8, amount);
            defer self.allocator.free(size);
            const title = try std.fmt.allocPrintSentinel(self.allocator, "{s} {s} · {s}", .{ if (std.mem.startsWith(u8,str(row,"id"),"fm-")) "⧉" else if (flag(row, "upload")) "↑" else "↓", name, if(flag(row,"dismiss")) "Result" else str(row, "phase") }, 0);
            defer self.allocator.free(title);
            if (i == 0) {
                const caption = try std.fmt.allocPrintSentinel(self.allocator, "{d} · {s} · {s}", .{ rows.len, title, size }, 0);
                defer self.allocator.free(caption);
                self.task_link.setLabel(caption);
            }
            const entry = try std.fmt.allocPrintSentinel(self.allocator, "{s}\t{s} {s}\t{s}", .{ title, str(row, "target_id"), str(row, "message"), size }, 0);
            defer self.allocator.free(entry);
            const pos: u32 = @intCast(i);
            if (pos >= was) self.task_list.append(entry) else if (!std.mem.eql(u8, std.mem.span(self.task_list.getString(pos).?), entry)) {
                const replacement = [_:null]?[*:0]const u8{entry.ptr};
                self.task_list.splice(pos, 1, @ptrCast(&replacement));
            }
            if (std.mem.eql(u8, selected, str(row, "id"))) chosen = pos;
        }
        if (was > rows.len) {
            const empty = [_:null]?[*:0]const u8{};
            self.task_list.splice(@intCast(rows.len), was - @as(u32, @intCast(rows.len)), @ptrCast(&empty));
            if (self.history.getActive() != 0 and self.request_id == null) self.refresh();
        }
        if (rows.len > 0) self.task_selection.setSelected(chosen);
        if (self.task_view.getActive() != 0) self.status.setText(if (rows.len == 0) "No active transfers" else "");
        self.updateActions();
    }

    fn updateColumns(self: *Pane) void {
        const history = self.historyActive();
        const wide = history and self.historyLayout == 1;
        const details = self.historyLayout != 3 or self.task_view.getActive() != 0;
        for (self.secondary, 0..) |column, i| column.setVisible(@intFromBool(if (i < 2) details else wide));
        self.secondary[0].setTitle(if (wide) "Host" else if (history) "Host · Session" else "Details");
        self.secondary[1].setTitle(if (wide) "Session" else if (history) "When" else "Size");
        self.secondary[1].setExpand(@intFromBool(wide));
    }
    fn viewChanged(button: *gtk.ToggleButton, self: *Pane) callconv(.c) void {
        if (button.getActive() == 0) return;
        const tasks = button == self.task_view;
        self.updateColumns();
        defer self.changedBar(null);
        if (tasks) {
            self.transfersChanged();
            self.status.setText("");
        } else {
            const history = button == self.history;
            if (self.list_is_history != history) {
                if (history) {
                    if (self.remote_selection) |name| self.allocator.free(name);
                    const index = self.selectedIndex();
                    self.remote_selection = if (index < self.rows.items.len) self.allocator.dupe(u8, std.fs.path.basenamePosix(self.rows.items[index].path)) catch null else null;
                }
                self.list_is_history = history;
                self.clearRows();
                self.refresh();
            }
            if (self.request_id == null) {
                if (history) {
                    self.status.setText(if (self.rows.items.len == 0) "No transfers" else "");
                } else {
                    self.status.setText(if (self.host.as(gtk.ComboBox).getActiveId() == null) "Choose a Host" else "");
                }
            }
        }
        self.updateActions();
    }
    fn refreshClicked(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.refresh();
    }
    fn upClicked(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.navigate(std.fs.path.dirnamePosix(self.directory orelse return) orelse "/");
    }
    fn openWith(_: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        if (index < self.rows.items.len and !self.rows.items[index].missing) self.launchCopy(self.rows.items[index].local, false, true);
    }
    pub fn setPolicy(self: *Pane, policy: Value) void {
        const reason = str(policy, "file_quote_reason");
        const tip = self.allocator.dupeSentinel(u8, reason, 0) catch return;
        defer self.allocator.free(tip);
        self.quote_button.as(gtk.Widget).setTooltipText(if (reason.len == 0) "Insert paths into the draft" else tip);
        self.quote_button.as(gtk.Widget).setSensitive(@intFromBool(reason.len == 0 and flag(policy, "attach")));
        self.offer_upload = flag(policy, "file_upload");
        self.updateActions();
    }
    fn quoteSelected(button: *gtk.Button, self: *Pane) callconv(.c) void {
        const draft = @import("main.zig").fileDraft(self) orelse return;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const a = arena.allocator();
        var paths: std.ArrayList([]const u8) = .empty;
        var ids: std.ArrayList([]const u8) = .empty;
        if (self.historyActive()) {
            for (self.attached.items) |file| {
                paths.append(a, file.path) catch return;
                ids.append(a, file.id) catch return;
            }
        } else {
            if (self.snapshot == null) return;
            for (self.rows.items, 0..) |row, i| {
                if (self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) == 0) continue;
                if (!std.mem.eql(u8, self.hostID(), row.host) or !(std.mem.eql(u8, row.kind, "file") or std.mem.eql(u8, row.kind, "symlink"))) return self.status.setText("Choose files only.");
                paths.append(a, row.path) catch return;
            }
        }
        draft.fileAction(paths.items, ids.items, self.hostID(), button == self.upload_quote);
    }
    fn downloadSelected(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.downloadNext(0);
    }
    fn downloadNext(self: *Pane, from: usize) void {
        self.download_next = null;
        if (self.historyActive() or self.snapshot == null) return;
        for (self.rows.items, 0..) |row, i| {
            if (i < from or self.multi.as(gtk.SelectionModel).isSelected(@intCast(i)) == 0) continue;
            if (!std.mem.eql(u8, self.hostID(), row.host) or !(std.mem.eql(u8, row.kind, "file") or std.mem.eql(u8, row.kind, "symlink"))) continue;
            self.download_next = i + 1;
            self.download(row, null);
            self.save_only = true;
            return;
        }
    }
    fn revealSelected(_: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        if (index < self.rows.items.len and !self.rows.items[index].missing) self.launch(self.rows.items[index].local, true);
    }
    fn remoteSelected(_: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        if (index >= self.rows.items.len or self.history.getActive() == 0) return;
        const row = self.rows.items[index];
        const host = self.allocator.dupeSentinel(u8, row.host, 0) catch return;
        defer self.allocator.free(host);
        const dir = self.allocator.dupeSentinel(u8, std.fs.path.dirnamePosix(row.path) orelse "/", 0) catch return;
        defer self.allocator.free(dir);
        self.populating = true;
        if (self.host.as(gtk.ComboBox).setActiveId(host) == 0) {
            self.populating = false;
            self.status.setText("The original host is unavailable.");
            return;
        }
        self.path.as(gtk.Editable).setText(dir);
        self.populating = false;
        self.reveal_name = self.allocator.dupe(u8, std.fs.path.basenamePosix(row.path)) catch return;
        self.remote_view.setActive(1);
    }
    fn activated(_: *gtk.ColumnView, index: c_uint, self: *Pane) callconv(.c) void {
        if (self.task_view.getActive() == 0 and (!self.historyActive() or self.attached.items.len < 2)) self.open(index);
    }
    fn navigate(self: *Pane, path: []const u8) void {
        const value = self.allocator.dupeSentinel(u8, path, 0) catch return;
        defer self.allocator.free(value);
        self.path.as(gtk.Editable).setText(value);
        self.browse("visit");
    }
    fn open(self: *Pane, index: usize) void {
        if (index >= self.rows.items.len) return;
        const row = self.rows.items[index];
        if (row.missing) return;
        if (std.mem.eql(u8, row.kind, "upload")) {
            self.submit(.{ .kind = "upload_status", .id = row.id });
        } else if (row.local.len != 0) self.launch(row.local, false) else if (std.mem.eql(u8, row.kind, "directory")) {
            self.navigate(row.path);
        } else if (!std.mem.eql(u8, row.kind, "other")) {
            if (std.mem.eql(u8,row.host,"local")) return self.launch(row.path,false);
            self.download(row, null);
        }
    }
    fn resetFolder(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.submit(.{ .kind = "reset_download_directory" });
    }

    fn chooseFolder(_: *gtk.Button, self: *Pane) callconv(.c) void {
        if (self.chooser != null or self.request_id != null) return;
        const picker = gtk.FileChooserNative.new("Download Folder", self.window, .select_folder, "Choose Folder", "Cancel");
        self.chooser = picker.as(gtk.NativeDialog);
        self.chooser.?.setModal(1);
        _ = gtk.NativeDialog.signals.response.connect(self.chooser.?, *Pane, folderChosen, self, .{});
        self.chooser.?.show();
    }

    fn folderChosen(dialog: *gtk.NativeDialog, response: c_int, self: *Pane) callconv(.c) void {
        self.chooser = null;
        defer {
            dialog.destroy();
            dialog.unref();
        }
        if (response != @backingInt(gtk.ResponseType.accept)) return;
        const chooser = gobject.ext.cast(gtk.FileChooser, dialog) orelse return;
        const file = chooser.getFile() orelse return;
        defer file.unref();
        const path = file.getPath() orelse return self.status.setText("Choose a local folder.");
        defer glib.free(path);
        self.submit(.{ .kind = "set_download_directory", .path = std.mem.span(path) });
    }

    fn chooseDownload(_: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        if (index >= self.rows.items.len or self.chooser != null or self.request_id != null) return;
        const name = self.allocator.dupeSentinel(u8, std.fs.path.basenamePosix(self.rows.items[index].path), 0) catch return;
        defer self.allocator.free(name);
        const chooser = gtk.FileChooserNative.new("Download to a New File", self.window, .save, "Download", "Cancel");
        chooser.as(gtk.FileChooser).setCurrentName(name);
        self.chooser = chooser.as(gtk.NativeDialog);
        self.chooser.?.setModal(1);
        _ = gtk.NativeDialog.signals.response.connect(self.chooser.?, *Pane, downloadChosen, self, .{});
        self.chooser.?.show();
    }

    fn downloadChosen(dialog: *gtk.NativeDialog, response: c_int, self: *Pane) callconv(.c) void {
        self.chooser = null;
        defer {
            dialog.destroy();
            dialog.unref();
        }
        const index = self.selectedIndex();
        if (response != @backingInt(gtk.ResponseType.accept) or index >= self.rows.items.len) return;
        const chooser = gobject.ext.cast(gtk.FileChooser, dialog) orelse return;
        const file = chooser.getFile() orelse return;
        defer file.unref();
        const path = file.getPath() orelse return;
        defer glib.free(path);
        self.download(self.rows.items[index], std.mem.span(path));
    }

    fn download(self: *Pane, row: Row, path: ?[]const u8) void {
        const id = glib.uuidStringRandom();
        defer glib.free(id);
        if (path != null and self.transfers_enabled) return self.startTransfer(std.mem.span(id), true, .{
            .kind = "download",
            .transfer_id = std.mem.span(id),
            .save_to = path,
            .background = true,
            .location = .{ .target_id = row.host, .path = row.path },
        });
        self.startTransfer(std.mem.span(id), path != null, .{
            .kind = "download",
            .transfer_id = std.mem.span(id),
            .save_to = path,
            .location = .{ .target_id = row.host, .path = row.path },
        });
    }

    fn startTransfer(self: *Pane, id: []const u8, save_only: bool, command: anytype) void {
        if (self.transfer_id != null) return;
        const token = self.allocator.dupe(u8, id) catch return;
        self.submit(command);
        if (self.request_id == null) {
            self.allocator.free(token);
            return;
        }
        self.transfer_id = token;
        self.save_only = save_only;
        self.status.setText("Transferring…");
        self.updateActions();
    }

    fn cancelTransfer(_: *gtk.Button, self: *Pane) callconv(.c) void {
        self.confirmCancel(self.transfer_id orelse return);
    }

    fn confirmCancel(self: *Pane, id: []const u8) void {
        if (self.cancel_dialog != null or self.cancel_request != null) return;
        self.cancel_id = self.allocator.dupe(u8, id) catch return;
        const dialog = adw.MessageDialog.new(self.window, "Cancel this transfer?", "You will lose the saved progress.");
        self.cancel_dialog = dialog;
        dialog.addResponse("keep", "Keep transfer");
        dialog.addResponse("cancel", "Cancel transfer");
        dialog.setCloseResponse("keep");
        dialog.setDefaultResponse("keep");
        _ = adw.MessageDialog.signals.response.connect(dialog, *Pane, cancelResponse, self, .{});
        dialog.as(gtk.Window).present();
    }

    fn cancelResponse(dialog: *adw.MessageDialog, result: [*:0]const u8, self: *Pane) callconv(.c) void {
        if (self.cancel_dialog != dialog) return;
        self.cancel_dialog = null;
        const token = self.cancel_id orelse return;
        defer self.allocator.free(token);
        self.cancel_id = null;
        if (!std.mem.eql(u8, std.mem.span(result), "cancel")) return;
        if (self.transfer_id == null or !std.mem.eql(u8, self.transfer_id.?, token)) {
            if (self.task_action == null) self.task_action = self.emit(.{ .kind = "cancel_transfer", .id = token });
            self.updateActions();
            return;
        }
        self.cancel_request = self.emit(.{ .kind = "cancel_transfer", .id = token });
        if (self.cancel_request == null) self.status.setText("Host unavailable");
        self.updateActions();
    }

    fn launch(self: *Pane, path: []const u8, reveal: bool) void {
        if (path.len == 0) return;
        self.launchCopy(path, reveal, false);
    }
    fn launchCopy(self: *Pane, path: []const u8, reveal: bool, ask: bool) void {
        launcher.launch(.browser, self.window, path, reveal, ask, path, self, launchCompleted) catch self.status.setText("Could not open the downloaded copy.");
    }
    fn launchCompleted(context: ?*anyopaque, path: []const u8, message: ?[]const u8, cancelled: bool) void {
        if (cancelled) return;
        const self: *Pane = @ptrCast(@alignCast(context orelse return));
        if (message) |reason| {
            const text = std.fmt.allocPrint(self.allocator, "{s} · {s}", .{ reason, path }) catch return;
            defer self.allocator.free(text);
            self.setText(text);
        }
    }
    fn uploadSelected(_: *gtk.Button, self: *Pane) callconv(.c) void {
        if (self.chooser != null or self.review != null) return;
        if (self.history.getActive() != 0) {
            const index = self.selectedIndex();
            if (index < self.rows.items.len and self.rows.items[index].local.len > 0 and !std.mem.eql(u8, self.rows.items[index].kind, "received")) {
                self.submit(.{ .kind = "prepare_upload", .download_id = self.rows.items[index].id });
            }
            return;
        }
        if (self.directory == null or self.hostID().len == 0 or std.mem.eql(u8,self.hostID(),"local")) return;
        const chooser = gtk.FileChooserNative.new("Choose File to Upload", self.window, .open, "Choose", "Cancel");
        self.chooser = chooser.as(gtk.NativeDialog);
        _ = gtk.NativeDialog.signals.response.connect(self.chooser.?, *Pane, uploadFileChosen, self, .{});
        self.chooser.?.show();
    }

    fn uploadFileChosen(dialog: *gtk.NativeDialog, response: c_int, self: *Pane) callconv(.c) void {
        self.chooser = null;
        defer {
            dialog.destroy();
            dialog.unref();
        }
        if (response != @backingInt(gtk.ResponseType.accept)) return;
        const chooser = gobject.ext.cast(gtk.FileChooser, dialog) orelse return;
        const file = chooser.getFile() orelse return;
        defer file.unref();
        const path = file.getPath() orelse return;
        defer glib.free(path);
        const host = self.listing_host orelse return;
        self.submit(.{ .kind = "prepare_local_upload", .path = std.mem.span(path), .directory = .{
            .target_id = host,
            .path = self.directory orelse return,
        } });
    }

    fn showUploadReview(self: *Pane, payload: Value) !void {
        if (self.review != null) return;
        const id = try self.allocator.dupe(u8, str(payload, "id"));
        errdefer self.allocator.free(id);
        const directory = field(payload, "directory");
        const destination = try std.fmt.allocPrintSentinel(self.allocator, "{s} · {s}", .{
            str(directory, "target_id"), str(directory, "path"),
        }, 0);
        defer self.allocator.free(destination);
        const name = try self.allocator.dupeSentinel(u8, str(payload, "filename"), 0);
        defer self.allocator.free(name);
        const box = gtk.Box.new(.vertical, 8);
        const filename = gtk.Entry.new();
        filename.setPlaceholderText("Remote file name");
        filename.as(gtk.Editable).setText(name);
        box.append(filename.as(gtk.Widget));
        if (self.historyActive()) filename.as(gtk.Editable).setEditable(0);
        const dialog = adw.MessageDialog.new(self.window, "Upload a Copy", destination);
        dialog.setExtraChild(box.as(gtk.Widget));
        dialog.addResponse("cancel", "Cancel");
        dialog.addResponse("upload", "Upload");
        dialog.setCloseResponse("cancel");
        dialog.setDefaultResponse("upload");
        self.review = .{
            .dialog = dialog,
            .id = id,
            .filename = filename,
        };
        _ = gtk.Editable.signals.changed.connect(filename.as(gtk.Editable), *Pane, filenameChanged, self, .{});
        _ = adw.MessageDialog.signals.response.connect(dialog, *Pane, uploadReviewResponse, self, .{});
        dialog.as(gtk.Window).present();
    }

    fn filenameChanged(_: *gtk.Editable, self: *Pane) callconv(.c) void {
        const review = if (self.review) |*r| r else return;
        review.dialog.setResponseEnabled("upload", @intFromBool(std.mem.span(review.filename.as(gtk.Editable).getText()).len != 0));
    }

    fn uploadReviewResponse(dialog: *adw.MessageDialog, result: [*:0]const u8, self: *Pane) callconv(.c) void {
        const review = self.review orelse return;
        if (dialog != review.dialog) return;
        self.review = null;
        defer review.destroy(self.allocator);
        if (!std.mem.eql(u8, std.mem.span(result), "upload")) {
            self.submit(.{ .kind = "cancel_upload", .id = review.id });
            return;
        }
        self.startTransfer(review.id, false, .{
            .kind = "confirm_upload",
            .wait = !self.transfers_enabled,
            .id = review.id,
            .filename = std.mem.span(review.filename.as(gtk.Editable).getText()),
        });
    }

    fn retrySelected(_: *gtk.Button, self: *Pane) callconv(.c) void {
        const index = self.selectedIndex();
        if (index >= self.rows.items.len) return;
        const row = self.rows.items[index];
        if (!std.mem.eql(u8, row.kind, "upload")) return;
        if (row.rejected_intent.len != 0) {
            self.submit(.{ .kind = "retry_upload_notification", .id = row.id, .rejected_intent = row.rejected_intent });
        } else if (std.mem.eql(u8, row.notification, "pending") or std.mem.eql(u8, row.notification, "unknown")) {
            self.submit(.{ .kind = "retry_upload_notification", .id = row.id });
        }
    }

    pub fn uploadDetail(upload: Value) []const u8 {
        const phase = str(upload, "phase");
        if (std.mem.eql(u8, phase, "uploading")) return "Uploading… See Transfers.";
        if (std.mem.eql(u8, phase, "published")) {
            const notification = str(upload, "notification");
            if (std.mem.eql(u8, notification, "accepted")) return "Uploaded · session notified";
            if (std.mem.eql(u8, notification, "rejected")) return "Uploaded · notification rejected";
            if (std.mem.eql(u8, notification, "unknown")) return "Uploaded · notification outcome unknown";
            if (std.mem.eql(u8, notification, "pending")) return "Uploaded · notification pending";
            const notice = str(upload, "message");
            return if (notice.len > 0) notice else "Uploaded";
        }
        const message = str(upload, "message");
        return if (message.len != 0) message else "Upload outcome unknown";
    }

    fn loadMore(_: *gtk.Button, self: *Pane) callconv(.c) void {
        if (self.request_id != null) return;
        if (self.has_more) {
            self.browse("more");
        } else if (self.history_cursor) |raw| {
            const parsed = std.json.parseFromSlice(Value, self.allocator, raw, .{}) catch return;
            defer parsed.deinit();
            self.submit(.{ .kind = "history", .before = parsed.value });
        }
    }
};

pub fn field(value: Value, key: []const u8) Value {
    return if (value == .object) value.object.get(key) orelse .null else .null;
}

pub fn str(value: Value, key: []const u8) []const u8 {
    const result = field(value, key);
    return if (result == .string) result.string else "";
}
