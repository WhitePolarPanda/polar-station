//! Native editor composition and selection. Host operations stay in Controller.
const std = @import("std");
const gtk = @import("gtk");
const adw = @import("adw");
const gdk = @import("gdk");
const gobject = @import("gobject");
const glib = @import("glib");
const auxiliary = @import("auxiliary_window.zig");
const preferences = @import("control_center/width_preferences.zig");
const directory_browser = @import("session_directory_window.zig");

pub const State = struct {
    recovery_menu: ?*gtk.MenuButton = null,
    recovery_body: ?*gtk.Box = null,
    tmux_notice:?*gtk.Label=null,
    prepare_tools:?*gtk.Button=null,
    start_server:?*gtk.Button=null,
    normal_scope: ?*gtk.Box = null,
    normal_fields: ?*gtk.Box = null,
    template_row: ?*gtk.Box = null,
    restart: ?RestartReview = null,
    restarting: bool = false,
    conversation_stamp: ?u64 = null,
    history_mode: ?bool = null,
    upgrade_slot: ?*gtk.Box = null,
    detail_cards: ?*gtk.Box = null,
    detail_path: ?*gtk.Label = null,
    detail_status: ?*gtk.Label = null,
    detail_time: ?*gtk.Label = null,
    detail_identity: ?*gtk.Label = null,
    detail_retry: ?*gtk.Button = null,
    command_view: ?*gtk.TextView = null,
    known_rows: ?*gtk.Box = null,
    name_row: ?*gtk.Box = null,
    command_row: ?*gtk.Box = null,
    manual_button: ?*gtk.MenuButton = null,
    manual_popover: ?*gtk.Popover = null,
    manual_draft: ?*gtk.Entry = null,
    manual_apply: ?*gtk.Button = null,
    selection_count: ?*gtk.Label = null,
    history_scroll: ?*gtk.ScrolledWindow = null,
    history_placeholder: ?*gtk.Label = null,
    history_list: ?*gtk.Box = null,
    details_scroll: ?*gtk.ScrolledWindow = null,
    filters: ?*gtk.MenuButton = null,
    new_options: ?*gtk.Box = null,
    resume_options: ?*gtk.Box = null,
    model_fields: ?*gtk.Box = null,
    options_panel: ?*gtk.Box = null,
    inspector: ?*gtk.Stack = null,
    inspector_switcher: ?*gtk.StackSwitcher = null,
    fork_action: ?*gtk.Button = null,
    fork_heading: ?*gtk.Box = null,
    fork_source: ?*gtk.Label = null,
    before_fork_options: bool = false,
    forking: bool = false,
    catalog_revision: ?u64 = null,
    profile_picker: ?*gtk.ComboBoxText = null,
    saved_profile: ?*gtk.Label = null,
    profile_caption: ?*gtk.Label = null,
    model_provider: ?*gtk.ComboBoxText = null,
    model_provider_row: ?*gtk.Box = null,
    original_provider: ?*gtk.Label = null,
    model_picker: ?*gtk.ComboBoxText = null,
    reasoning: ?*gtk.ComboBoxText = null,
    approvals: ?*gtk.ComboBoxText = null,
    sandbox: ?*gtk.ComboBoxText = null,
    context_window: ?*gtk.Entry = null,
    tui_workspace: ?*gtk.CheckButton = null,
    workspace_explicit: bool = false,
    catalog_status: ?*gtk.Label = null,
    catalog_retry: ?*gtk.Button = null,
    catalog_reset: ?*gtk.Button = null,
    template_picker: ?*gtk.ComboBoxText = null,
    template_hash: ?u64 = null,
    template_name: ?*gtk.Entry = null,
    template_menu: ?*gtk.MenuButton = null,
    template_status: ?*gtk.Label = null,
    preferences_store: ?preferences.Preferences = null,
};

const RestartReview = struct {
    heading: *gtk.Label,
    scope: *gtk.Label,
    options: *gtk.Expander,
    confirmation: *gtk.Box,
    details: *gtk.Box,
    title: *gtk.Label,
    thread: *gtk.Label,
    directory: *gtk.Label,
    versions: *gtk.Label,
    retry: *gtk.Button,
    wait: *gtk.CheckButton,
    interrupt: *gtk.CheckButton,
    server: *gtk.CheckButton,
    affected: *gtk.Label,
};

fn label(text: [*:0]const u8) *gtk.Label {
    const value = gtk.Label.new(text);
    value.setXalign(0);
    return value;
}
pub fn sessionRowLabel(allocator: std.mem.Allocator, title: []const u8, subtitle: ?[]const u8) !*gtk.Box {
    const copy = gtk.Box.new(.vertical, 1);
    copy.as(gtk.Widget).setHexpand(1);
    copy.as(gtk.Widget).setValign(.center);
    const title_z = try allocator.dupeSentinel(u8, title, 0);
    defer allocator.free(title_z);
    const primary = label(title_z);
    primary.setEllipsize(.end);
    primary.setMaxWidthChars(1);
    primary.as(gtk.Widget).addCssClass("heading");
    copy.append(primary.as(gtk.Widget));
    if (subtitle) |detail| {
        const detail_z = try allocator.dupeSentinel(u8, detail, 0);
        defer allocator.free(detail_z);
        const secondary = label(detail_z);
        secondary.setEllipsize(.end);
        secondary.setMaxWidthChars(1);
        secondary.as(gtk.Widget).addCssClass("caption");
        secondary.as(gtk.Widget).addCssClass("dim-label");
        copy.append(secondary.as(gtk.Widget));
    }
    return copy;
}

pub fn sessionRowContent(self: anytype, icon: [:0]const u8, title: []const u8, subtitle: ?[]const u8, terminals: anytype) !*gtk.Box {
    const row = gtk.Box.new(.horizontal, 6);
    row.as(gtk.Widget).setHexpand(1);
    row.as(gtk.Widget).setValign(.center);
    row.append(gtk.Image.newFromIconName(icon).as(gtk.Widget));
    self.appendTabLocations(row, terminals);
    const copy = try sessionRowLabel(self.allocator, title, subtitle);
    row.append(copy.as(gtk.Widget));
    return row;
}

fn margins(widget: *gtk.Widget, n: c_int) void {
    widget.setMarginStart(n);
    widget.setMarginEnd(n);
    widget.setMarginTop(n);
    widget.setMarginBottom(n);
}
fn field(caption: *gtk.Label, control: *gtk.Widget) *gtk.Box {
    const row = gtk.Box.new(.horizontal, 12);
    caption.as(gtk.Widget).setSizeRequest(130, -1);
    caption.setXalign(1);
    caption.as(gtk.Widget).addCssClass("dim-label");
    caption.setMnemonicWidget(control);
    control.setHexpand(1);
    row.append(caption.as(gtk.Widget));
    row.append(control);
    return row;
}
fn labelled(caption: *gtk.Label, control: *gtk.Widget) *gtk.Box {
    const column = gtk.Box.new(.vertical, 5);
    caption.as(gtk.Widget).addCssClass("dim-label");
    caption.setMnemonicWidget(control);
    column.append(caption.as(gtk.Widget));
    column.append(control);
    column.as(gtk.Widget).setHexpand(1);
    return column;
}
fn entry(placeholder: [:0]const u8) *gtk.Entry {
    const value = gtk.Entry.new();
    value.setPlaceholderText(placeholder);
    value.setActivatesDefault(1);
    return value;
}
fn button(text: [:0]const u8) *gtk.Button {
    return gtk.Button.newWithLabel(text);
}
fn clicked(comptime C: type, widget: *gtk.Button, callback: anytype, self: *C) void {
    _ = gtk.Button.signals.clicked.connect(widget, *C, callback, self, .{});
}
fn menu(text: [:0]const u8, child: *gtk.Widget) *gtk.MenuButton {
    const value = gtk.MenuButton.new();
    value.setLabel(text);
    const popover = gtk.Popover.new();
    margins(child, 12);
    popover.setChild(child);
    value.setPopover(popover);
    return value;
}

pub fn create(comptime C: type, self: *C) void {
    const window = auxiliary.create(self.app);
    window.as(gtk.Window).setTitle("Add Session");
    window.as(gtk.Window).setIconName("com.polarealm.PolarStation");
    window.as(gtk.Window).setModal(0);
    window.as(gtk.Window).setHideOnClose(1);
    window.as(gtk.Window).setTransientFor(self.host_window.as(gtk.Window));
    self.editor.preferences_store = preferences.Preferences.init(self.allocator) catch null;
    const root = gtk.Box.new(.vertical, 0);
    const header = gtk.Box.new(.vertical, 10);
    margins(header.as(gtk.Widget), 16);
    const title_row = gtk.Box.new(.horizontal, 8);
    const restart_heading = label("Restart Codex");
    restart_heading.as(gtk.Widget).addCssClass("heading");
    restart_heading.as(gtk.Widget).setVisible(0);
    title_row.append(restart_heading.as(gtk.Widget));
    const kinds = gtk.StringList.new(null);
    for ([_][:0]const u8{ "Shell", "Command", "Codex · Agent", "Claude · Agent" }) |kind| kinds.append(kind);
    const kind = gtk.DropDown.new(kinds.as(@import("gio").ListModel), null);
    title_row.append(kind.as(gtk.Widget));
    const spacer = gtk.Box.new(.horizontal, 0);
    spacer.as(gtk.Widget).setHexpand(1);

    const mode_bar = gtk.Box.new(.horizontal, 8);
    const new = button("New");
    const resume_button = button("Resume");
    new.as(gtk.Widget).addCssClass("flat");
    resume_button.as(gtk.Widget).addCssClass("flat");
    mode_bar.append(new.as(gtk.Widget));
    mode_bar.append(resume_button.as(gtk.Widget));

    const modes = gtk.StringList.new(null);
    modes.append("New");
    modes.append("Resume");
    const mode = gtk.DropDown.new(modes.as(@import("gio").ListModel), null);
    mode.as(gtk.Widget).setVisible(0);
    root.append(mode.as(gtk.Widget));
    const scope = gtk.Box.new(.horizontal, 8);

    const machine = gtk.DropDown.new(null, null);
    machine.as(gtk.Widget).setSizeRequest(145, -1);
    scope.append(machine.as(gtk.Widget));
    const recovery = gtk.Box.new(.vertical, 8);
    self.editor.recovery_body = recovery;
    const recover_scroll = gtk.ScrolledWindow.new();
    recover_scroll.setChild(recovery.as(gtk.Widget));
    recover_scroll.as(gtk.Widget).setSizeRequest(480, 390);
    const recover_menu = menu("Recover…", recover_scroll.as(gtk.Widget));
    self.editor.recovery_menu = recover_menu;
    scope.append(recover_menu.as(gtk.Widget));
    const notice = label("");
    notice.as(gtk.Widget).addCssClass("warning");
    notice.as(gtk.Widget).setVisible(0);
    self.editor.tmux_notice = notice;
    scope.append(notice.as(gtk.Widget));
    const prepare=gtk.Button.newWithLabel("Prepare tools");prepare.as(gtk.Widget).setVisible(0);
    self.editor.prepare_tools=prepare;scope.append(prepare.as(gtk.Widget));
    _=gtk.Button.signals.clicked.connect(prepare,*C,C.prepareToolsClicked,self,.{});
    _=gobject.Object.signals.notify.connect(window.as(gobject.Object),*C,C.editorBecameActive,self,.{.detail="is-active"});
    const appserver = gtk.Box.new(.horizontal, 8);
    appserver.as(gtk.Widget).setHexpand(1);
    const appserver_label = label("App server");
    appserver.append(appserver_label.as(gtk.Widget));
    const appserver_row = gtk.Box.new(.horizontal, 8);
    appserver_row.as(gtk.Widget).setHexpand(1);
    const endpoint = gtk.DropDown.new(null, null);
    endpoint.as(gtk.Widget).setHexpand(1);
    appserver_row.append(endpoint.as(gtk.Widget));
    const start_server=gtk.Button.newFromIconName("system-shutdown-symbolic");start_server.as(gtk.Widget).setVisible(0);
    self.editor.start_server=start_server;appserver_row.append(start_server.as(gtk.Widget));
    _=gtk.Button.signals.clicked.connect(start_server,*C,C.startLocalCodexClicked,self,.{});

    const status = label("");
    status.setEllipsize(.end);
    status.setMaxWidthChars(14);
    status.as(gtk.Widget).setSizeRequest(88, -1);
    status.as(gtk.Widget).addCssClass("dim-label");
    const manage = gtk.Button.newFromIconName("emblem-system-symbolic");
    manage.as(gtk.Widget).setTooltipText("Manage app servers");
    appserver_row.append(status.as(gtk.Widget));
    appserver_row.append(manage.as(gtk.Widget));
    appserver.append(appserver_row.as(gtk.Widget));
    scope.append(appserver.as(gtk.Widget));
    title_row.append(spacer.as(gtk.Widget));
    title_row.append(mode_bar.as(gtk.Widget));
    header.append(title_row.as(gtk.Widget));
    header.append(scope.as(gtk.Widget));
    self.editor.normal_scope = scope;
    const restart_scope = label("");
    restart_scope.as(gtk.Widget).addCssClass("dim-label");
    restart_scope.as(gtk.Widget).setVisible(0);
    header.append(restart_scope.as(gtk.Widget));
    root.append(header.as(gtk.Widget));
    root.append(gtk.Separator.new(.horizontal).as(gtk.Widget));

    const history = gtk.Box.new(.vertical, 8);
    history.as(gtk.Widget).setVexpand(1);
    margins(history.as(gtk.Widget), 16);
    const toolbar = gtk.Box.new(.horizontal, 8);
    const search = entry("Search conversations");
    search.setActivatesDefault(0);
    search.as(gtk.Widget).setHexpand(1);
    toolbar.append(search.as(gtk.Widget));
    const filter_body = gtk.Box.new(.vertical, 8);
    const archived = gtk.CheckButton.newWithLabel("Archived");
    const subagents = gtk.CheckButton.newWithLabel("Include subagents");
    filter_body.append(archived.as(gtk.Widget));
    filter_body.append(subagents.as(gtk.Widget));
    const filters = menu("Filters", filter_body.as(gtk.Widget));
    toolbar.append(filters.as(gtk.Widget));
    const split = gtk.Paned.new(.horizontal);
    split.setPosition(340);
    split.setShrinkStartChild(0);
    split.setShrinkEndChild(0);
    split.setResizeStartChild(0);
    split.as(gtk.Widget).setVexpand(1);
    const table = gtk.Box.new(.vertical, 6);
    table.as(gtk.Widget).setSizeRequest(280, -1);
    table.append(toolbar.as(gtk.Widget));
    const headings = gtk.Box.new(.horizontal, 12);
    margins(headings.as(gtk.Widget), 8);
    const name_header = label("Conversation");
    name_header.as(gtk.Widget).setHexpand(1);
    headings.append(name_header.as(gtk.Widget));
    table.append(headings.as(gtk.Widget));
    const rows = gtk.ListBox.new();
    const history_placeholder = label("No conversations found");
    rows.setPlaceholder(history_placeholder.as(gtk.Widget));
    rows.setSelectionMode(.single);
    rows.setActivateOnSingleClick(0);
    rows.as(gtk.Widget).addCssClass("data-table");
    const history_scroll = gtk.ScrolledWindow.new();
    history_scroll.setPolicy(.never, .automatic);
    history_scroll.setChild(rows.as(gtk.Widget));
    history_scroll.as(gtk.Widget).setVexpand(1);
    table.append(history_scroll.as(gtk.Widget));
    const more = button("Retry loading");
    more.as(gtk.Widget).setVisible(0);
    more.as(gtk.Widget).setHalign(.center);
    table.append(more.as(gtk.Widget));
    split.setStartChild(table.as(gtk.Widget));
    const details = label("Select a conversation to see its details");
    details.setWrap(1);
    details.setWrapMode(.word_char);
    details.setLines(2);
    details.setEllipsize(.end);
    details.setSelectable(1);
    details.setYalign(0);
    const detail_body = gtk.Box.new(.vertical, 12);
    margins(detail_body.as(gtk.Widget), 16);
    details.as(gtk.Widget).addCssClass("title-3");
    const title_line = gtk.Box.new(.horizontal, 12);
    details.as(gtk.Widget).setHexpand(1);
    details.setMaxWidthChars(1);
    title_line.append(details.as(gtk.Widget));
    const detail_status = label("");
    detail_status.as(gtk.Widget).addCssClass("accent");
    title_line.append(detail_status.as(gtk.Widget));
    detail_body.append(title_line.as(gtk.Widget));
    const upgrade_slot = gtk.Box.new(.vertical, 0);
    upgrade_slot.as(gtk.Widget).setVisible(0);
    detail_body.append(upgrade_slot.as(gtk.Widget));
    self.editor.upgrade_slot = upgrade_slot;
    const detail_path = label("");
    detail_path.setEllipsize(.middle); detail_path.setSelectable(1);
    detail_path.setMaxWidthChars(1); detail_path.as(gtk.Widget).setHexpand(1);
    const path_line = gtk.Box.new(.horizontal, 8);
    path_line.append(gtk.Image.newFromIconName("folder-symbolic").as(gtk.Widget));
    path_line.append(detail_path.as(gtk.Widget));
    const copy_path = gtk.Button.newFromIconName("edit-copy-symbolic");
    copy_path.as(gtk.Widget).setTooltipText("Copy directory");
    _ = gtk.Button.signals.clicked.connect(copy_path, *gtk.Label, copyDirectory, detail_path, .{});
    path_line.append(copy_path.as(gtk.Widget));
    detail_body.append(path_line.as(gtk.Widget));
    const detail_time = label("");
    detail_body.append(detail_time.as(gtk.Widget));
    const meta_line = gtk.Box.new(.horizontal, 8);
    meta_line.append(label("Thread ID").as(gtk.Widget));
    self.editor.detail_path = detail_path;
    self.editor.detail_status = detail_status;
    self.editor.detail_time = detail_time;
    const copy_id = button("Copy ID");
    copy_id.as(gtk.Widget).setHalign(.start);
    copy_id.as(gtk.Widget).setSensitive(0);
    const detail_identity = label("");
    detail_identity.setSelectable(1);
    detail_identity.setWrap(1);
    detail_identity.setWrapMode(.char);
    detail_identity.setMaxWidthChars(1);
    detail_identity.as(gtk.Widget).setHexpand(1);
    detail_identity.as(gtk.Widget).addCssClass("monospace");
    detail_identity.as(gtk.Widget).addCssClass("caption");
    self.editor.detail_identity = detail_identity;
    meta_line.append(detail_identity.as(gtk.Widget));
    meta_line.append(copy_id.as(gtk.Widget));
    detail_body.append(meta_line.as(gtk.Widget));
    const detail_scroll = gtk.ScrolledWindow.new();
    detail_scroll.setPolicy(.never, .automatic);
    const cards = gtk.Box.new(.vertical, 12);
    margins(cards.as(gtk.Widget), 16);
    detail_scroll.setChild(detail_body.as(gtk.Widget));
    detail_scroll.as(gtk.Widget).setVexpand(1);
    detail_body.append(gtk.Separator.new(.horizontal).as(gtk.Widget));
    detail_body.append(cards.as(gtk.Widget));
    self.editor.detail_cards = cards;
    const detail_retry = button("Retry details");
    detail_retry.as(gtk.Widget).setVisible(0);
    clicked(C, detail_retry, C.historyDetailRetryClicked, self);
    detail_body.append(detail_retry.as(gtk.Widget));
    self.editor.detail_retry = detail_retry;
    const resume_options = gtk.Box.new(.vertical, 12);
    margins(resume_options.as(gtk.Widget), 16);
    const resume_scroll = gtk.ScrolledWindow.new();
    resume_scroll.setPolicy(.never, .automatic);
    resume_scroll.setChild(resume_options.as(gtk.Widget));
    const inspector = gtk.Stack.new();
    _ = inspector.addTitled(detail_scroll.as(gtk.Widget), "conversation", "Conversation");
    _ = inspector.addTitled(resume_scroll.as(gtk.Widget), "options", "Options");
    inspector.as(gtk.Widget).setVexpand(1);
    const switcher = gtk.StackSwitcher.new();
    switcher.setStack(inspector);
    switcher.as(gtk.Widget).setHalign(.start);
    margins(switcher.as(gtk.Widget), 10);
    const fork_action = button("Fork with new provider…");
    fork_action.as(gtk.Widget).setHalign(.end);
    margins(fork_action.as(gtk.Widget), 10);
    clicked(C, fork_action, C.sessionForkClicked, self);
    const inspector_box = gtk.Box.new(.vertical, 0);
    inspector_box.as(gtk.Widget).setSizeRequest(360, -1);
    inspector_box.append(switcher.as(gtk.Widget));
    inspector_box.append(inspector.as(gtk.Widget));
    inspector_box.append(fork_action.as(gtk.Widget));
    self.editor.resume_options = resume_options;
    self.editor.inspector = inspector;
    self.editor.inspector_switcher = switcher;
    self.editor.fork_action = fork_action;
    split.setEndChild(inspector_box.as(gtk.Widget));
    history.append(split.as(gtk.Widget));
    root.append(history.as(gtk.Widget));

    const body = gtk.Box.new(.vertical, 14);
    margins(body.as(gtk.Widget), 16);
    const normal_fields = gtk.Box.new(.vertical, 14);
    self.editor.normal_fields = normal_fields;
    body.append(normal_fields.as(gtk.Widget));
    const name = entry("Session name");
    const name_label = label("Session name");
    const name_row = labelled(name_label, name.as(gtk.Widget));
    name_row.as(gtk.Widget).setHexpand(0);
    name_row.as(gtk.Widget).setSizeRequest(218, -1);
    const directory = entry("Working directory");
    const directory_label = label("Working directory");
    const directory_controls = gtk.Box.new(.horizontal, 8);
    directory.as(gtk.Widget).setHexpand(1);
    directory_controls.append(directory.as(gtk.Widget));
    const browse = button("Browse");
    directory_controls.append(browse.as(gtk.Widget));
    const directory_row = labelled(directory_label, directory_controls.as(gtk.Widget));
    const start_row = gtk.Box.new(.horizontal, 14);
    start_row.append(name_row.as(gtk.Widget));
    start_row.append(directory_row.as(gtk.Widget));
    normal_fields.append(start_row.as(gtk.Widget));
    self.session_directory = directory_browser.Browser.create(
        self.allocator, self, C.sessionDirectoryNavigate, C.sessionDirectorySelected, C.sessionDirectoryRetry,
    ) catch null;
    if (self.session_directory) |browser| normal_fields.append(browser.root.as(gtk.Widget));
    const known_rows = gtk.Box.new(.vertical, 4);
    known_rows.as(gtk.Widget).setVisible(0);
    normal_fields.append(known_rows.as(gtk.Widget));
    self.editor.known_rows = known_rows;
    const command = entry("Command");
    const command_label = label("Command");
    const command_view = gtk.TextView.new();
    command_view.setWrapMode(.word_char); command_view.setMonospace(1);
    self.editor.command_view = command_view;
    const command_scroll = gtk.ScrolledWindow.new();
    command_scroll.setChild(command_view.as(gtk.Widget));
    command_scroll.as(gtk.Widget).setSizeRequest(-1, 120);
    const command_row = field(command_label, command_scroll.as(gtk.Widget));
    command.as(gtk.Widget).setVisible(0);
    normal_fields.append(command.as(gtk.Widget));
    _ = gtk.TextBuffer.signals.changed.connect(command_view.getBuffer(), *gtk.Entry, commandBufferChanged, command, .{});
    _ = gtk.Editable.signals.changed.connect(command.as(gtk.Editable), *gtk.TextBuffer, commandEntryChanged, command_view.getBuffer(), .{});
    normal_fields.append(command_row.as(gtk.Widget));
    const auto_restart = gtk.CheckButton.newWithLabel("Automatically restart command after server loss");
    normal_fields.append(auto_restart.as(gtk.Widget));
    const manual = gtk.Expander.new("Session UUID");
    manual.setExpanded(1);
    const resume_id = entry("Original agent session ID");
    const resume_label = label("Claude session UUID");
    const manual_content = gtk.Box.new(.vertical, 4);
    manual_content.append(resume_label.as(gtk.Widget));
    manual_content.append(resume_id.as(gtk.Widget));
    manual.setChild(manual_content.as(gtk.Widget));
    normal_fields.append(manual.as(gtk.Widget));
    const advanced = gtk.Expander.new("Options");
    const advanced_body = gtk.Box.new(.vertical, 8);
    margins(advanced_body.as(gtk.Widget), 8);
    const yolo = gtk.CheckButton.newWithLabel("YOLO · Skip approvals and sandbox");
    const local_cli = gtk.CheckButton.newWithLabel("Open CLI on this Station Host");
    const provider = gtk.ComboBoxText.new();
    const original_provider = label("");
    const model_picker = gtk.ComboBoxText.new();
    const reasoning = gtk.ComboBoxText.new();
    reasoning.append("", "Default reasoning");
    for ([_][:0]const u8{ "minimal", "low", "medium", "high", "xhigh" }) |effort| reasoning.append(effort, effort);
    const approvals = gtk.ComboBoxText.new();
    approvals.append("", "Use saved or default setting");
    approvals.append("on-request", "Ask as needed");
    approvals.append("on-failure", "Ask on failure");
    approvals.append("never", "Never ask");
    const sandbox = gtk.ComboBoxText.new();
    sandbox.append("", "Use saved or default setting");
    sandbox.append("read-only", "Read only");
    sandbox.append("workspace-write", "Workspace write");
    sandbox.append("danger-full-access", "Full access");
    const context_window = entry("Model default");
    const workspace = gtk.CheckButton.newWithLabel("Codex TUI Workspace");
    const fork_heading = gtk.Box.new(.vertical, 8);
    const fork_source = label("");
    fork_source.setEllipsize(.end);
    fork_source.as(gtk.Widget).addCssClass("dim-label");
    const fork_title = label("Fork with new provider");
    fork_title.as(gtk.Widget).addCssClass("title-3");
    const fork_description = label("Copy the selected history into a new conversation.");
    fork_description.setWrap(1);
    fork_heading.append(fork_source.as(gtk.Widget));
    fork_heading.append(fork_title.as(gtk.Widget));
    fork_heading.append(fork_description.as(gtk.Widget));
    fork_heading.as(gtk.Widget).setVisible(0);
    resume_options.append(fork_heading.as(gtk.Widget));
    self.editor.fork_heading = fork_heading;
    self.editor.fork_source = fork_source;
    const catalog_status = label("");
    catalog_status.setWrap(1);
    catalog_status.as(gtk.Widget).addCssClass("dim-label");
    const catalog_retry = button("Retry");
    const catalog_reset = button("");
    catalog_reset.as(gtk.Widget).setVisible(0);
    const catalog_row = gtk.Box.new(.horizontal, 6);
    catalog_row.append(catalog_status.as(gtk.Widget));
    catalog_row.append(catalog_retry.as(gtk.Widget));
    catalog_row.append(catalog_reset.as(gtk.Widget));
    const template_picker = gtk.ComboBoxText.new();
    const template_name = entry("Template name");
    const template_save = button("Save Template");
    const template_form = gtk.Box.new(.vertical, 6);
    margins(template_form.as(gtk.Widget), 8);
    template_form.append(template_name.as(gtk.Widget));
    template_form.append(template_save.as(gtk.Widget));
    const template_menu = menu("Save as template…", template_form.as(gtk.Widget));
    const template_row = gtk.Box.new(.horizontal, 8);
    self.editor.template_row = template_row;
    template_row.append(template_picker.as(gtk.Widget));
    template_row.append(template_menu.as(gtk.Widget));
    const template_status = label("");
    template_status.setWrap(1);
    template_status.as(gtk.Widget).addCssClass("dim-label");
    const options_panel = gtk.Box.new(.vertical, 9);
    options_panel.append(template_row.as(gtk.Widget));
    options_panel.append(template_status.as(gtk.Widget));
    self.editor.template_picker = template_picker;
    self.editor.template_name = template_name;
    self.editor.template_menu = template_menu;
    self.editor.template_status = template_status;
    const provider_value = gtk.Box.new(.vertical, 0);
    provider_value.append(provider.as(gtk.Widget));
    provider_value.append(original_provider.as(gtk.Widget));
    const provider_row = labelled(label("Model provider"), provider_value.as(gtk.Widget));
    provider_row.as(gtk.Widget).setSizeRequest(154, -1);
    const profile = gtk.ComboBoxText.new();
    const profile_value = gtk.Box.new(.vertical, 0);
    const saved_profile = label("");
    const profile_caption = label("Profile");
    profile_value.append(profile.as(gtk.Widget));
    profile_value.append(saved_profile.as(gtk.Widget));
    self.editor.profile_picker = profile;
    self.editor.saved_profile = saved_profile;
    self.editor.profile_caption = profile_caption;
    const model_row = gtk.FlowBox.new();
    model_row.setSelectionMode(.none);
    model_row.setMinChildrenPerLine(1);
    model_row.setMaxChildrenPerLine(2);
    model_row.setHomogeneous(1);
    model_row.setColumnSpacing(14);
    model_row.setRowSpacing(8);
    const identity_fields = gtk.Box.new(.horizontal, 14);
    identity_fields.setHomogeneous(1);
    identity_fields.append(provider_row.as(gtk.Widget));
    identity_fields.append(labelled(profile_caption, profile_value.as(gtk.Widget)).as(gtk.Widget));
    const model_choices = gtk.Box.new(.horizontal, 14);
    model_choices.setHomogeneous(1);
    model_choices.append(labelled(label("Model"), model_picker.as(gtk.Widget)).as(gtk.Widget));
    model_choices.append(labelled(label("Reasoning"), reasoning.as(gtk.Widget)).as(gtk.Widget));
    for ([_]*gtk.Box{ identity_fields, model_choices }) |pair| {
        pair.as(gtk.Widget).setSizeRequest(356, -1);
        pair.as(gtk.Widget).setHexpand(1);
        model_row.insert(pair.as(gtk.Widget), -1);
    }
    const model_fields = gtk.Box.new(.vertical, 7);
    model_fields.append(model_row.as(gtk.Widget));
    model_fields.append(catalog_row.as(gtk.Widget));
    const advanced_grid = gtk.Grid.new();
    advanced_grid.setColumnSpacing(12);
    advanced_grid.setRowSpacing(8);
    advanced_grid.setColumnHomogeneous(1);
    advanced_grid.attach(labelled(label("Approvals"), approvals.as(gtk.Widget)).as(gtk.Widget), 0, 0, 1, 1);
    advanced_grid.attach(labelled(label("Sandbox"), sandbox.as(gtk.Widget)).as(gtk.Widget), 1, 0, 1, 1);
    advanced_grid.attach(labelled(label("Context window"), context_window.as(gtk.Widget)).as(gtk.Widget), 0, 1, 2, 1);
    advanced_body.append(advanced_grid.as(gtk.Widget));
    advanced_body.append(workspace.as(gtk.Widget));
    self.editor.model_provider = provider;
    self.editor.model_provider_row = provider_row;
    self.editor.original_provider = original_provider;
    self.editor.model_picker = model_picker;
    self.editor.reasoning = reasoning;
    self.editor.approvals = approvals;
    self.editor.sandbox = sandbox;
    self.editor.context_window = context_window;
    self.editor.tui_workspace = workspace;
    self.editor.catalog_status = catalog_status;
    self.editor.catalog_retry = catalog_retry;
    self.editor.catalog_reset = catalog_reset;
    advanced_body.append(yolo.as(gtk.Widget));
    advanced_body.append(local_cli.as(gtk.Widget));
    advanced.setChild(advanced_body.as(gtk.Widget));
    options_panel.append(advanced.as(gtk.Widget));
    const new_options = gtk.Box.new(.vertical, 13);
    new_options.append(model_fields.as(gtk.Widget));
    new_options.append(options_panel.as(gtk.Widget));
    self.editor.new_options = new_options;
    self.editor.model_fields = model_fields;
    self.editor.options_panel = options_panel;
    const body_scroll = gtk.ScrolledWindow.new();
    body_scroll.setPolicy(.never, .automatic);
    body_scroll.setPropagateNaturalHeight(1);
    body_scroll.setChild(body.as(gtk.Widget));
    body_scroll.as(gtk.Widget).setVexpand(1);
    root.append(body_scroll.as(gtk.Widget));
    const restart_title = label("Terminal startup review");
    restart_title.as(gtk.Widget).addCssClass("title-3");
    const restart_details = gtk.Box.new(.vertical, 10);
    const restart_thread = label("");
    restart_thread.setSelectable(1);
    restart_thread.setEllipsize(.end);
    const restart_directory = label("");
    restart_directory.setSelectable(1);
    restart_directory.setEllipsize(.middle);
    const restart_versions = label("");
    restart_versions.setWrap(1);
    const restart_retry = button("Refresh");
    restart_retry.as(gtk.Widget).setHalign(.start);
    clicked(C, restart_retry, C.sessionRestartRefresh, self);
    const restart_server = gtk.CheckButton.newWithLabel("Restart shared App Server");
    _ = gtk.CheckButton.signals.toggled.connect(restart_server, *C, C.sessionRestartAppServer, self, .{});
    const affected = label("");
    affected.setWrap(1);
    affected.as(gtk.Widget).addCssClass("dim-label");
    const wait = gtk.CheckButton.newWithLabel("Wait for current turn");
    const interrupt = gtk.CheckButton.newWithLabel("Interrupt this turn");
    interrupt.setGroup(wait);
    _ = gtk.CheckButton.signals.toggled.connect(interrupt, *C, C.sessionRestartInterrupt, self, .{});
    const turn_options = gtk.Box.new(.horizontal, 10);
    turn_options.append(wait.as(gtk.Widget));
    turn_options.append(interrupt.as(gtk.Widget));
    restart_details.append(restart_title.as(gtk.Widget));
    restart_details.append(restart_thread.as(gtk.Widget));
    restart_details.append(restart_directory.as(gtk.Widget));
    restart_details.append(restart_versions.as(gtk.Widget));
    const restart_confirmation = gtk.Box.new(.vertical, 10);
    restart_confirmation.append(restart_server.as(gtk.Widget));
    restart_confirmation.append(affected.as(gtk.Widget));
    restart_confirmation.append(turn_options.as(gtk.Widget));
    restart_confirmation.append(label("Restarts in the existing Pane and resumes the same thread.").as(gtk.Widget));
    const restart_options = gtk.Expander.new("Options");
    _ = gobject.Object.signals.notify.connect(restart_options.as(gobject.Object), *C, C.sessionRestartOptionsChanged, self, .{ .detail = "expanded" });
    for ([_]*gtk.Widget{ restart_details.as(gtk.Widget), restart_options.as(gtk.Widget), restart_confirmation.as(gtk.Widget), restart_retry.as(gtk.Widget) }) |widget| widget.setVisible(0);
    body.append(restart_details.as(gtk.Widget));
    body.append(new_options.as(gtk.Widget));
    body.append(restart_options.as(gtk.Widget));
    body.append(restart_confirmation.as(gtk.Widget));
    body.append(restart_retry.as(gtk.Widget));
    self.editor.restart = .{
        .heading = restart_heading, .scope = restart_scope, .options = restart_options,
        .confirmation = restart_confirmation, .details = restart_details, .title = restart_title,
        .thread = restart_thread, .directory = restart_directory, .versions = restart_versions,
        .retry = restart_retry, .wait = wait, .interrupt = interrupt, .server = restart_server, .affected = affected,
    };
    const error_label = label("");
    error_label.setWrap(1);
    error_label.as(gtk.Widget).addCssClass("error");
    error_label.as(gtk.Widget).setMarginStart(16);
    error_label.as(gtk.Widget).setMarginEnd(16);
    root.append(error_label.as(gtk.Widget));
    root.append(gtk.Separator.new(.horizontal).as(gtk.Widget));
    const footer = gtk.Box.new(.horizontal, 10);
    margins(footer.as(gtk.Widget), 12);
    const manual_body = gtk.Box.new(.vertical, 12);
    const manual_draft = entry("Codex Thread ID");
    const manual_caption = label("Codex Thread ID");
    manual_caption.setMnemonicWidget(manual_draft.as(gtk.Widget));
    manual_body.append(manual_caption.as(gtk.Widget));
    manual_draft.setActivatesDefault(0);
    manual_draft.as(gtk.Widget).setSizeRequest(330, -1);
    manual_body.append(manual_draft.as(gtk.Widget));
    const manual_actions = gtk.Box.new(.horizontal, 8);
    manual_actions.as(gtk.Widget).setHalign(.end);
    const manual_cancel = button("Cancel");
    const manual_apply = button("Use ID");
    manual_actions.append(manual_cancel.as(gtk.Widget));
    manual_actions.append(manual_apply.as(gtk.Widget));
    manual_body.append(manual_actions.as(gtk.Widget));
    const manual_button = menu("Open using ID…", manual_body.as(gtk.Widget));
    manual_button.as(gtk.Widget).setHalign(.start);
    table.append(manual_button.as(gtk.Widget));
    const target = label("");
    target.setWrap(1);
    target.setWrapMode(.word_char);
    target.setMaxWidthChars(42);
    target.as(gtk.Widget).setHexpand(1);
    target.as(gtk.Widget).addCssClass("dim-label");
    footer.append(target.as(gtk.Widget));
    const selection_count = label("");
    selection_count.as(gtk.Widget).addCssClass("dim-label");
    selection_count.as(gtk.Widget).setVisible(0);
    footer.append(selection_count.as(gtk.Widget));
    const cancel = button("Cancel");
    const submit = button("New & Open");
    submit.as(gtk.Widget).addCssClass("suggested-action");
    footer.append(cancel.as(gtk.Widget));
    footer.append(submit.as(gtk.Widget));
    for ([_]*gtk.Widget{
        manual_button.as(gtk.Widget),
        cancel.as(gtk.Widget), submit.as(gtk.Widget),
    }) |action| action.setValign(.center);
    root.append(footer.as(gtk.Widget));

    self.editor.name_row = name_row;
    self.editor.command_row = command_row;
    self.editor.manual_button = manual_button;
    self.editor.manual_popover = manual_button.getPopover();
    self.editor.manual_draft = manual_draft;
    self.editor.manual_apply = manual_apply;
    self.editor.selection_count = selection_count;
    self.editor.history_scroll = history_scroll;
    self.editor.history_list = table;
    self.editor.details_scroll = detail_scroll;
    self.editor.filters = filters;
    self.session_create_window = window;
    self.session_create_target = target;
    self.session_create_name = name;
    self.session_create_name_label = name_label;
    self.session_create_directory = directory;
    self.session_create_directory_row = directory_row;
    self.session_create_directory_label = directory_label;
    self.session_create_command = command;
    self.session_create_command_label = command_label;
    self.session_create_auto_restart = auto_restart;
    self.session_create_machine = machine;
    self.session_create_type = kind;
    self.session_create_mode = mode;
    self.session_create_mode_bar = mode_bar;
    self.session_create_new_button = new;
    self.session_create_resume_button = resume_button;
    self.session_create_endpoint = endpoint;
    self.session_appserver_field = appserver;
    self.session_create_appserver_label = appserver_label;
    self.session_create_appserver_row = appserver_row;
    self.session_endpoint_status = status;
    self.session_history_box = history;
    self.session_history_rows = rows;
    self.editor.history_placeholder = history_placeholder;
    self.session_history_details = details;
    self.session_history_copy = copy_id;
    self.session_history_search = search;
    self.session_history_more = more;
    self.session_history_archived = archived;
    self.session_history_subagents = subagents;
    self.session_manual_id = manual;
    self.session_create_resume_id = resume_id;
    self.session_create_resume_label = resume_label;
    self.session_create_advanced = advanced;
    self.session_create_yolo = yolo;
    self.session_create_local_cli = local_cli;
    self.session_create_browse = browse;
    self.session_editor_body = body;
    self.session_editor_scroll = body_scroll;
    self.session_create_error = error_label;
    self.session_create_submit = submit;
    self.session_create_cancel = cancel;
    inline for (.{ .{ new, C.sessionNewModeClicked }, .{ resume_button, C.sessionResumeModeClicked }, .{ manage, C.sessionManageConnectionsClicked }, .{ browse, C.sessionDirectoryBrowseClicked }, .{ more, C.historyMoreClicked }, .{ copy_id, C.historyCopyClicked }, .{ cancel, C.sessionCreateCancelClicked }, .{ submit, C.sessionCreateSubmitClicked }, .{ manual_apply, C.historyManualApply }, .{ manual_cancel, C.historyManualCancel } }) |pair| clicked(C, pair[0], pair[1], self);
    inline for (.{ name, directory, command, resume_id }) |value| _ = gtk.Editable.signals.changed.connect(value.as(gtk.Editable), *C, C.sessionCreateChanged, self, .{});
    _ = gtk.Editable.signals.changed.connect(manual_draft.as(gtk.Editable), *C, C.historyManualChanged, self, .{});
    inline for (.{ machine, kind, mode }) |value| _ = gobject.Object.signals.notify.connect(value.as(gobject.Object), *C, C.sessionCreateChoiceChanged, self, .{ .detail = "selected" });
    _ = gobject.Object.signals.notify.connect(endpoint.as(gobject.Object), *C, C.sessionCreateEndpointChanged, self, .{ .detail = "selected" });
    _ = gtk.Editable.signals.changed.connect(search.as(gtk.Editable), *C, C.historySearchChanged, self, .{});
    _ = gtk.Entry.signals.activate.connect(search, *C, C.historySearchActivated, self, .{});
    inline for (.{ archived, subagents }) |value| _ = gtk.CheckButton.signals.toggled.connect(value, *C, C.historyFilterChanged, self, .{});
    inline for (.{ local_cli, yolo, auto_restart }) |value| _ = gtk.CheckButton.signals.toggled.connect(value, *C, C.sessionCreateLocalCLIChanged, self, .{});
    inline for (.{ provider, profile, model_picker, reasoning, approvals, sandbox }) |value| _ = gtk.ComboBox.signals.changed.connect(value.as(gtk.ComboBox), *C, C.sessionRunChoiceChanged, self, .{});
    _ = gtk.Editable.signals.changed.connect(context_window.as(gtk.Editable), *C, C.sessionCreateChanged, self, .{});
    _ = gtk.CheckButton.signals.toggled.connect(workspace, *C, C.sessionWorkspaceChanged, self, .{});
    clicked(C, catalog_retry, C.sessionCatalogRetry, self);
    clicked(C, catalog_reset, C.sessionCatalogReset, self);
    _ = gtk.ComboBox.signals.changed.connect(template_picker.as(gtk.ComboBox), *C, C.sessionTemplatePicked, self, .{});
    clicked(C, template_save, C.sessionTemplateSave, self);
    _ = gtk.Adjustment.signals.value_changed.connect(history_scroll.getVadjustment(), *C, C.historyViewportChanged, self, .{});
    _ = gtk.Adjustment.signals.changed.connect(history_scroll.getVadjustment(), *C, C.historyViewportChanged, self, .{});
    _ = gtk.ListBox.signals.row_selected.connect(rows, *C, C.historyRowSelected, self, .{});
    rows.as(gtk.Widget).setFocusable(1);
    const history_keys = gtk.EventControllerKey.new();
    history_keys.as(gtk.EventController).setPropagationPhase(.capture);
    _ = gtk.EventControllerKey.signals.key_pressed.connect(history_keys, *C, C.sessionCreateKeyPressed, self, .{});
    rows.as(gtk.Widget).addController(history_keys.as(gtk.EventController));
    _ = gtk.ListBox.signals.row_activated.connect(rows, *C, C.historyRowActivated, self, .{});
    _ = gobject.Object.signals.notify.connect(advanced.as(gobject.Object), *C, C.editorOptionsChanged, self, .{ .detail = "expanded" });
    _ = gtk.Window.signals.close_request.connect(window.as(gtk.Window), *C, C.sessionCreateCloseRequested, self, .{});
    const keys = gtk.EventControllerKey.new();
    _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *C, C.sessionCreateKeyPressed, self, .{});
    window.as(gtk.Widget).addController(keys.as(gtk.EventController));
    window.as(gtk.Window).setDefaultWidget(submit.as(gtk.Widget));
    window.setContent(root.as(gtk.Widget));
}

pub fn saveSize(self: anytype) void {
    const history = self.editor.history_mode orelse return;
    const window = self.session_create_window orelse return;
    if (window.as(gtk.Widget).getVisible() == 0) return;
    if (self.editor.preferences_store) |*store| {
        const maximized = window.as(gtk.Window).isMaximized() != 0;
        if (!maximized) store.saveEditorSize(history, .{ window.as(gtk.Widget).getWidth(), window.as(gtk.Widget).getHeight() }) catch {};
        store.saveEditorMaximized(maximized) catch {};
    }
    // GTK unmaps the native maximized state on hide; restore saved geometry
    // on the next presentation, while mode switches keep the live allocation.
    self.editor.history_mode = null;
}
pub fn resize(self: anytype, history: bool, _: bool) void {
    const configured = self.editor.history_mode != null;
    const entering_history = history and !(self.editor.history_mode orelse false);
    self.editor.history_mode = history;
    if (entering_history) _ = self.session_history_rows.?.as(gtk.Widget).grabFocus();
    if (configured) return;
    var size: [2]c_int = undefined;
    var available: [2]c_int = .{ 1280, 800 };
    if (self.host_window.as(gtk.Native).getSurface()) |surface| if (self.host_window.as(gtk.Widget).getDisplay().getMonitorAtSurface(surface)) |monitor| {
        var geometry: gdk.Rectangle = undefined; monitor.getGeometry(&geometry);
        available = .{ geometry.f_width, geometry.f_height };
    };
    const golden_width = @min(@max(800, @divTrunc(available[0] * 618, 1000)), @divTrunc((available[1] - 64) * 1618, 1000));
    size = .{ golden_width, @divTrunc(golden_width * 1000, 1618) };
    if (self.editor.preferences_store) |*store| if (store.loadEditorSize(true)) |saved| { size = saved; };
    size[0] = @min(@max(size[0], 800), available[0] - 32);
    size[1] = @min(@max(size[1], 494), available[1] - 64);
    self.session_create_window.?.as(gtk.Widget).setSizeRequest(@min(800, available[0] - 32), @min(494, available[1] - 64));
    self.session_create_window.?.as(gtk.Window).setDefaultSize(size[0], size[1]);
    if (self.editor.preferences_store) |*store| if (store.editorMaximized()) { self.session_create_window.?.as(gtk.Window).maximize(); };
}

pub fn appendThread(self: anytype, thread: anytype, legacy_label: ?[]const u8, terminals: anytype, placement: u64) void {
    const allocator = self.allocator;
    const metadata_json = std.json.Stringify.valueAlloc(allocator, .{ thread, terminals, placement }, .{}) catch return;
    defer allocator.free(metadata_json);
    var index: c_int = 0;
    var existing_row: ?*gtk.ListBoxRow = null;
    while (self.session_history_rows.?.getRowAtIndex(index)) |existing| : (index += 1) {
        if (!std.mem.eql(u8, std.mem.span(existing.as(gtk.Widget).getName()), thread.thread_id)) continue;
        if (existing.getChild()) |content| if (content.getLastChild()) |marker| {
            if (gobject.ext.cast(gtk.Label, marker)) |metadata| {
                if (std.mem.eql(u8, std.mem.span(metadata.getLabel()), metadata_json)) return;
            }
        };
        existing_row = existing;
        break;
    }
    const row = existing_row orelse gtk.ListBoxRow.new();
    const id = allocator.dupeSentinel(u8, thread.thread_id, 0) catch return;
    defer allocator.free(id);
    row.as(gtk.Widget).setName(id);
    const content = gtk.Box.new(.horizontal, 12);
    margins(content.as(gtk.Widget), 8);
    content.as(gtk.Widget).setMarginTop(4);
    content.as(gtk.Widget).setMarginBottom(4);
    content.as(gtk.Widget).setSizeRequest(-1, 24);
    const selected = gtk.CheckButton.new();
    if (self.historyAlreadyAssigned(terminals)) {
        selected.as(gtk.Widget).setTooltipText("Already in this Tab");
    }
    content.append(selected.as(gtk.Widget));
    _ = gtk.CheckButton.signals.toggled.connect(selected, @TypeOf(self), @TypeOf(self.*).historySelectionChanged, self, .{});
    const project = std.fs.path.basename(thread.cwd);
    const title = sessionRowContent(self, "chat-message-new-symbolic", thread.display_name, project, terminals) catch return;
    title.as(gtk.Widget).setSizeRequest(-1, 28);
    content.as(gtk.Widget).addCssClass("card");
    content.append(title.as(gtk.Widget));
    if (std.mem.eql(u8, thread.history_mode orelse "", "legacy")) {
        if (legacy_label) |text| {
            const badge_text = allocator.dupeSentinel(u8, text, 0) catch return;
            defer allocator.free(badge_text);
            const badge = label(badge_text);
            badge.as(gtk.Widget).addCssClass("warning");
            badge.as(gtk.Widget).addCssClass("caption");
            content.append(badge.as(gtk.Widget));
        }
    }
    const date = glib.DateTime.newFromUnixLocal(thread.recency_at orelse thread.updated_at);
    defer if (date) |v| v.unref();
    const time = if (date) |v| v.format("%m-%d %H:%M") else null;
    defer if (time) |v| glib.free(v);
    const updated = if (time) |v| v else "Unknown";
    const date_label = label(updated);
    date_label.as(gtk.Widget).setVisible(0);
    content.append(date_label.as(gtk.Widget));
    const details_z = allocator.dupeSentinel(u8, metadata_json, 0) catch return;
    defer allocator.free(details_z);
    const metadata = label(details_z);
    metadata.as(gtk.Widget).setVisible(0);
    content.append(metadata.as(gtk.Widget));
    row.setChild(content.as(gtk.Widget));
    if (existing_row == null) self.session_history_rows.?.append(row.as(gtk.Widget));
}

pub fn setRestartMode(self: anytype, restarting: bool) void {
    const review = self.editor.restart.?;
    const options = self.editor.new_options.?.as(gtk.Widget);
    const body = self.session_editor_body.?;
    self.session_create_configuring = true;
    defer self.session_create_configuring = false;
    const options_in_restart = review.options.getChild() == options;
    if (restarting and !options_in_restart) {
        showHistoryOptions(self, false);
        _ = options.as(gobject.Object).ref();
        body.remove(options);
        review.options.setChild(options);
        options.as(gobject.Object).unref();
    } else if (!restarting and options_in_restart) {
        _ = options.as(gobject.Object).ref();
        review.options.setChild(null);
        body.insertChildAfter(options, self.editor.normal_fields.?.as(gtk.Widget));
        options.as(gobject.Object).unref();
    }
    self.editor.normal_scope.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.editor.normal_fields.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_create_type.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_create_mode_bar.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_editor_scroll.?.as(gtk.Widget).setVisible(1);
    self.session_history_box.?.as(gtk.Widget).setVisible(0);
    review.heading.as(gtk.Widget).setVisible(@intFromBool(restarting));
    review.scope.as(gtk.Widget).setVisible(0);
    review.options.setExpanded(0);
    for ([_]*gtk.Widget{ review.details.as(gtk.Widget), review.options.as(gtk.Widget), review.confirmation.as(gtk.Widget), review.retry.as(gtk.Widget) }) |widget| widget.setVisible(0);
    self.editor.template_row.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_create_yolo.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_create_local_cli.?.as(gtk.Widget).setVisible(@intFromBool(!restarting));
    self.session_create_advanced.?.setLabel(if (restarting) "Advanced" else "Options");
    self.session_create_advanced.?.setExpanded(0);
    self.session_create_window.?.as(gtk.Window).setTitle(if (restarting) "Restart Codex" else "Add Session");
}

pub fn showHistoryOptions(self: anytype, history: bool) void {
    const new = self.editor.new_options orelse return;
    const resume_panel = self.editor.resume_options.?;
    const parent = if (history) resume_panel else new;
    const previous = if (history) new else resume_panel;
    for ([_]*gtk.Box{ self.editor.model_fields.?, self.editor.options_panel.? }) |child| {
        const widget = child.as(gtk.Widget);
        if (widget.getParent() != parent.as(gtk.Widget)) {
            _ = widget.as(gobject.Object).ref();
            previous.remove(widget);
            parent.append(widget);
            widget.as(gobject.Object).unref();
        }
    }
    self.session_create_advanced.?.setLabel(if (history) "Advanced" else "Options");
    self.session_editor_scroll.?.as(gtk.Widget).setVisible(@intFromBool(!history));
}

pub fn upgradeCard(self: anytype, notice: anytype) void {
    const card = gtk.Box.new(.vertical, 8);
    card.as(gtk.Widget).addCssClass("card");
    const owned_title = self.allocator.dupeSentinel(u8, notice.title, 0) catch return;
    defer self.allocator.free(owned_title);
    const heading = label(owned_title);
    heading.setWrap(1);
    heading.as(gtk.Widget).addCssClass("heading");
    heading.as(gtk.Widget).addCssClass(if (std.mem.eql(u8, notice.state, "success")) "success" else if (std.mem.eql(u8, notice.state, "pending")) "accent" else if (std.mem.eql(u8, notice.state, "failed") or std.mem.eql(u8, notice.state, "unknown")) "error" else "warning");
    const header = gtk.Box.new(.horizontal, 8);
    margins(header.as(gtk.Widget), 8);
    header.as(gtk.Widget).setMarginBottom(0);
    heading.as(gtk.Widget).setHexpand(1);
    header.append(heading.as(gtk.Widget));
    card.append(header.as(gtk.Widget));
    const message = self.allocator.dupeSentinel(u8, notice.message, 0) catch return;
    defer self.allocator.free(message);
    const body = label(message);
    body.setWrap(1);
    body.setWrapMode(.word_char);
    margins(body.as(gtk.Widget), 8);
    body.as(gtk.Widget).setMarginTop(0);
    card.append(body.as(gtk.Widget));
    if (notice.action) |action| {
        const caption = self.allocator.dupeSentinel(u8, action, 0) catch return;
        defer self.allocator.free(caption);
        const control = button(caption);
        control.as(gtk.Widget).setValign(.center);
        const tooltip = self.allocator.dupeSentinel(u8, notice.accessibility, 0) catch return;
        defer self.allocator.free(tooltip);
        control.as(gtk.Widget).setTooltipText(tooltip);
        if (notice.check_only) {
            clicked(@TypeOf(self.*), control, @TypeOf(self.*).historyDetailRetryClicked, self);
        } else {
            clicked(@TypeOf(self.*), control, @TypeOf(self.*).historyUpgradeClicked, self);
        }
        header.append(control.as(gtk.Widget));
    }
    const slot = self.editor.upgrade_slot orelse return;
    slot.append(card.as(gtk.Widget));
    slot.as(gtk.Widget).setVisible(1);
}

pub fn detailCard(self: anytype, title: [:0]const u8, text: []const u8) void {
    const card = gtk.Box.new(.vertical, 8);
    card.as(gtk.Widget).addCssClass("card");
    const heading = label(title);
    heading.as(gtk.Widget).addCssClass("heading");
    margins(heading.as(gtk.Widget), 12);
    card.append(heading.as(gtk.Widget));
    const owned = self.allocator.dupeSentinel(u8, text, 0) catch return;
    defer self.allocator.free(owned);
    const body = label(owned);
    body.setWrap(1); body.setWrapMode(.word_char); body.setSelectable(1);
    margins(body.as(gtk.Widget), 12);
    card.append(body.as(gtk.Widget));
    if (std.mem.eql(u8, title, "Opening preview")) {
        body.setLines(4); body.setEllipsize(.end);
        const expand = button("Show more");
        expand.as(gtk.Widget).setHalign(.start);
        _ = gtk.Button.signals.clicked.connect(expand, *gtk.Label, expandPreview, body, .{});
        card.append(expand.as(gtk.Widget));
    }
    self.editor.detail_cards.?.append(card.as(gtk.Widget));
}
pub fn clearDetails(self: anytype) void {
    if (self.editor.detail_retry) |retry| retry.as(gtk.Widget).setVisible(0);
    if (self.editor.upgrade_slot) |slot| {
        while (slot.as(gtk.Widget).getFirstChild()) |child| slot.remove(child);
        slot.as(gtk.Widget).setVisible(0);
    }
    const cards = self.editor.detail_cards orelse return;
    while (cards.as(gtk.Widget).getFirstChild()) |child| cards.remove(child);
}
pub fn showMetadata(self: anytype, json: []const u8) void {
    const Metadata = struct { display_name: []const u8, cwd: []const u8, status: []const u8, thread_id: []const u8, preview: ?[]const u8 = null, updated_at: i64 = 0, recency_at: ?i64 = null };
    const parsed = std.json.parseFromSlice(Metadata, self.allocator, json, .{ .ignore_unknown_fields = true }) catch return;
    defer parsed.deinit();
    const value = parsed.value;
    const title = self.allocator.dupeSentinel(u8, value.display_name, 0) catch return;
    defer self.allocator.free(title);
    self.session_history_details.?.setLabel(title);
    self.session_history_details.?.as(gtk.Widget).setTooltipText(title);
    const cwd = self.allocator.dupeSentinel(u8, value.cwd, 0) catch return;
    defer self.allocator.free(cwd);
    self.editor.detail_path.?.setLabel(cwd);
    self.editor.detail_path.?.as(gtk.Widget).setTooltipText(cwd);
    const status = self.allocator.dupeSentinel(u8, value.status, 0) catch return;
    defer self.allocator.free(status);
    self.editor.detail_status.?.setLabel(status);
    const date = glib.DateTime.newFromUnixLocal(value.recency_at orelse value.updated_at);
    defer if (date) |v| v.unref();
    const time = if (date) |v| v.format(if (value.recency_at != null) "Last activity %Y-%m-%d %H:%M" else "Updated %Y-%m-%d %H:%M") else null;
    defer if (time) |v| glib.free(v);
    self.editor.detail_time.?.setLabel(if (time) |v| v else "Unknown update time");
    clearDetails(self);
    if (value.preview) |preview| if (!std.mem.eql(u8, preview, value.display_name) and preview.len > 0) detailCard(self, "Opening preview", preview);
}

fn copyDirectory(_: *gtk.Button, value: *gtk.Label) callconv(.c) void {
    value.as(gtk.Widget).getClipboard().setText(value.getText());
}
fn expandPreview(control: *gtk.Button, body: *gtk.Label) callconv(.c) void {
    const expanded = body.getLines() == -1;
    body.setLines(if (expanded) 4 else -1);
    body.setEllipsize(if (expanded) .end else .none);
    control.setLabel(if (expanded) "Show more" else "Show less");
}

fn commandBufferChanged(buffer: *gtk.TextBuffer, value: *gtk.Entry) callconv(.c) void {
    var start: gtk.TextIter = undefined; var end: gtk.TextIter = undefined;
    buffer.getBounds(&start, &end);
    const text = buffer.getText(&start, &end, 1);
    defer glib.free(text);
    if (!std.mem.eql(u8, std.mem.span(text), std.mem.span(value.as(gtk.Editable).getText()))) value.as(gtk.Editable).setText(text);
}
fn commandEntryChanged(value: *gtk.Editable, buffer: *gtk.TextBuffer) callconv(.c) void {
    var start: gtk.TextIter = undefined; var end: gtk.TextIter = undefined;
    buffer.getBounds(&start, &end);
    const text = buffer.getText(&start, &end, 1);
    defer glib.free(text);
    if (!std.mem.eql(u8, std.mem.span(text), std.mem.span(value.getText()))) buffer.setText(value.getText(), -1);
}

pub fn resetDetails(self: anytype) void {
    clearDetails(self);
    inline for (.{self.editor.detail_path, self.editor.detail_status, self.editor.detail_time}) |value| {
        if (value) |field_label| field_label.setLabel("");
    }
}
