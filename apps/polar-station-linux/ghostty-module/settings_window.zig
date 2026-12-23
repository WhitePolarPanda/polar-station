//! Process-owned Settings content. Rust owns persistence and validation;
//! this adapter owns only native controls and typed user intent.
const auxiliary = @import("auxiliary_window.zig");
const std = @import("std");
const gobject = @import("gobject");
const theme = @import("theme.zig");
const gtk = @import("gtk");
const Application = @import("../class/application.zig").Application;
const settings = @import("settings.zig");
const voice_settings = @import("voice_settings.zig");

pub const Action = union(enum) {
    reload,
    appearance: settings.Appearance,
    theme_selection: settings.Theme,
    chat_send_mode: []const u8,
    attention: settings.Attention,
    tmux_status_bar: []const []const u8,
    preview_tmux_status_bar,
    monitoring: settings.Monitoring,
    session_summary: settings.SessionSummary,
    test_summary: settings.SessionSummary,
    inspect_codex_notify,
    open_workspace_font,
    open_connections,
    open_resources,
    open_voice_input,
    open_voice_account,
    open_voice_test,
    open_codex,
    open_connectors,
    voice_changed,
    voice_observed,
    voice_shortcuts,
    dictate_recover: []const u8,
    dictate_deleted: []const u8,
};
pub const ActionFn = *const fn (?*anyopaque, Action) void;

const ThemeChoice = struct { owner: *Panel, index: usize };
pub const Panel = struct {
    edit_lease:@import("settings_edit.zig").Lease,
    voice: ?*voice_settings.Panel = null,
    prompt_editor: ?*@import("settings_text_editor.zig").Panel = null,
    pages: ?*gtk.Stack = null,
    theme_projection: ?settings.ThemeProjection = null,
    tmux_fields: ?std.json.Parsed(settings.TmuxStatusView) = null,
    tmux_toggles: std.ArrayListUnmanaged(*gtk.ToggleButton) = .empty,
    tmux_preview: ?*gtk.Label = null,
    tmux_purpose: ?*gtk.Entry = null,
    tmux_purpose_dirty: bool = false,
    tmux_save: ?*gtk.Button = null,
    tmux_warning: ?*gtk.Label = null,
    tmux_supported: bool = false,
    tmux_preview_binding: ?[]u8 = null,
    tmux_preview_revision: u64 = 0,
    tmux_preview_request: ?[]u8 = null,
    tmux_preview_reply: ?std.json.Parsed(settings.TmuxPreviewReply) = null,
    appearance_value: settings.Appearance = .{},
    rendering: bool = false,
    theme_follow: ?*gtk.CheckButton = null,
    theme_preview_css: [6]?*gtk.CssProvider = @splat(null),
    theme_buttons: [6]?*gtk.Button = @splat(null),
    theme_contexts: [6]ThemeChoice = undefined,
    theme_list: std.ArrayListUnmanaged([:0]u8) = .empty,
    theme_dropdown: ?*gtk.DropDown = null,
    theme_error: ?*gtk.Label = null,
    chat_modified: bool = false,
    allocator: std.mem.Allocator,
    app: *Application,
    action_fn: ActionFn,
    action_context: ?*anyopaque,
    content: ?*gtk.Box = null,
    state: ?*gtk.Label = null,
    rebase:?*gtk.Button=null,
    adaptive_width: ?*gtk.ToggleButton = null,
    interface_text_scale: ?*gtk.SpinButton = null,
    chat_message_cache: ?*gtk.SpinButton = null,
    chat_presentation_cache: ?*gtk.SpinButton = null,
    width: ?*gtk.SpinButton = null,
    layout_visible: ?*gtk.ToggleButton = null,
    inbox_visible: ?*gtk.ToggleButton = null,
    send_on_approve: ?*gtk.ToggleButton = null,
    save_width: ?*gtk.Button = null,
    monitoring_enabled: ?*gtk.ToggleButton = null,
    monitoring_codex_titles: ?*gtk.ToggleButton = null,
    monitoring_quiet_period: ?*gtk.SpinButton = null,
    save_monitoring: ?*gtk.Button = null,
    summary_enabled: ?*gtk.ToggleButton = null,
    summary_model: ?*gtk.Entry = null,
    summary_timeout: ?*gtk.SpinButton = null,
    summary_quiet_period: ?*gtk.SpinButton = null,
    save_summary: ?*gtk.Button = null,
    test_summary: ?*gtk.Button = null,
    provider_result: ?*gtk.Label = null,
    codex_notify_status: ?*gtk.Label = null,
    inspect_codex_notify: ?*gtk.Button = null,
    notifications_enabled: ?*gtk.ToggleButton = null,
    save_notifications: ?*gtk.Button = null,
    backend_available: bool = false,

    fn voiceAction(context: ?*anyopaque, shortcut: bool) void {
        const self: *Panel = @ptrCast(@alignCast(context orelse return));
        self.action_fn(self.action_context, if (shortcut) .voice_shortcuts else .voice_changed);
    }
    pub fn init(allocator: std.mem.Allocator, app: *Application, action_fn: ActionFn, context: ?*anyopaque) Panel {
        return .{ .allocator = allocator, .app = app, .action_fn = action_fn, .action_context = context,.edit_lease=.init(allocator) };
    }
    pub fn deinit(self: *Panel) void {
        self.edit_lease.deinit();
        self.releaseTmuxPreview();
        if (self.tmux_fields) |fields| fields.deinit();
        self.tmux_toggles.deinit(self.allocator);
        const voice=self.voice;self.voice=null;
        if(voice) |panel| panel.destroy();
        if (self.content) |content| content.as(gobject.Object).unref();
        for (self.theme_preview_css) |provider| if (provider) |css| css.unref();
        for (self.theme_list.items) |name| self.allocator.free(name);
        self.theme_list.deinit(self.allocator);
        self.* = undefined;
    }
    pub fn voicePanel(self: *Panel) ?*voice_settings.Panel {
        self.ensureContent();
        return self.voice;
    }
    fn voiceObserved(context: ?*anyopaque) void {
        const self: *Panel = @ptrCast(@alignCast(context orelse return));
        self.action_fn(self.action_context, .voice_observed);
    }
    pub fn embed(self:*Panel, projection:?*const settings.Projection, page:[:0]const u8) ?auxiliary.ContentLease {
        self.ensureContent();
        if(projection) |value| self.render(value);
        self.pages.?.setVisibleChildName(page);
        return auxiliary.ContentLease.borrow(self.content.?.as(gtk.Widget));
    }
    pub fn setBackendAvailable(self: *Panel, available: bool) void {
        self.backend_available = available;
        if(!available) self.edit_lease.disconnected();
        if (!available) self.clearTmuxPreview();
        if (self.content != null) self.applyBackendAvailability();
    }
    pub fn render(self: *Panel, projection: *const settings.Projection) void {
        self.rendering = true;
        defer self.rendering = false;
        self.appearance_value = projection.appearance;
        self.theme_projection = projection.theme_projection;
        self.chat_modified = std.mem.eql(u8, projection.appearance.chat_send_mode, "modified_enter");
        self.ensureContent();
        self.theme_follow.?.setActive(@intFromBool(std.mem.eql(u8, projection.appearance.theme.mode, "system")));
        if (projection.theme_projection) |themes| {
            for (themes.choices, 0..) |choice, i| {
                if (i >= 6) break;
                const markup = std.fmt.allocPrintSentinel(self.allocator, "<b>{s}</b>\n<span foreground=\"{s}\" background=\"{s}\">  $ codex             </span>\n<span foreground=\"{s}\">━━</span> <span foreground=\"{s}\">━━</span> <span foreground=\"{s}\">━━</span>", .{ choice.name, choice.foreground, choice.background, choice.accent, choice.selection_background, choice.foreground }, 0) catch continue;
                defer self.allocator.free(markup);
                const label_widget: *gtk.Label = @ptrCast(self.theme_buttons[i].?.getChild().?);
                label_widget.setMarkup(markup);
                const selected_theme = std.mem.eql(u8, projection.appearance.theme.mode, "preset") and std.mem.eql(u8, projection.appearance.theme.preset, choice.id);
                const preview_css = std.fmt.allocPrintSentinel(self.allocator, "button {{ background-image: none; background-color: {s}; color: {s}; border: 2px solid {s}; border-radius: 8px; }} button:hover {{ border-color: {s}; }}", .{ choice.background, choice.foreground, if (selected_theme) choice.accent else choice.surface, choice.accent }, 0) catch continue;
                defer self.allocator.free(preview_css);
                self.theme_preview_css[i].?.loadFromString(preview_css);
            }
        }
        var selected: c_uint = 0;
        if (projection.appearance.theme.terminal_theme) |name| for (self.theme_list.items, 0..) |candidate, i| {
            if (std.mem.eql(u8, name, candidate)) {
                selected = @intCast(i + 1);
                break;
            }
        };
        self.theme_dropdown.?.setSelected(selected);
        self.edit_lease.observe(projection.revision);
        self.rebase.?.as(gtk.Widget).setVisible(@intFromBool(self.edit_lease.canRebase()));
        const rebase_label=self.allocator.dupeSentinel(u8,self.edit_lease.rebaseLabel(), 0) catch return;
        defer self.allocator.free(rebase_label);self.rebase.?.setLabel(rebase_label);
        if(self.edit_lease.replaces(.appearance)) {
        const adaptive = projection.appearance.layout_map_width == null;
        self.adaptive_width.?.setActive(@intFromBool(adaptive));
        self.chat_message_cache.?.setValue(@floatFromInt(projection.appearance.lgp_cache.message_mib));
        self.chat_presentation_cache.?.setValue(@floatFromInt(projection.appearance.lgp_cache.presentation_mib));
        self.interface_text_scale.?.setValue(@floatFromInt(projection.appearance.interface_text_scale_percent));
        self.width.?.setValue(@floatFromInt(projection.appearance.layout_map_width orelse 300));
        self.layout_visible.?.setActive(@intFromBool(projection.appearance.layout_map_visible));
        self.inbox_visible.?.setActive(@intFromBool(projection.appearance.inbox_visible));
        self.send_on_approve.?.setActive(@intFromBool(std.mem.eql(u8, projection.appearance.terminal_delivery_mode, "send")));
        }
        if(self.edit_lease.replaces(.monitoring)) {
        self.monitoring_enabled.?.setActive(@intFromBool(projection.monitoring.enabled));
        self.monitoring_codex_titles.?.setActive(@intFromBool(projection.monitoring.codex_title_detection));
        self.monitoring_quiet_period.?.setValue(@floatFromInt(projection.monitoring.quiet_period_ms / 1000));
        }
        if(self.edit_lease.replaces(.session_summary)) {
        self.summary_enabled.?.setActive(@intFromBool(projection.session_summary.enabled));
        setEntry(self.allocator, self.summary_model.?, projection.session_summary.model orelse "") catch {};
        self.summary_timeout.?.setValue(@floatFromInt(projection.session_summary.timeout_ms / 1000));
        self.summary_quiet_period.?.setValue(@floatFromInt(projection.session_summary.quiet_period_ms / 1000));
        }
        if(self.edit_lease.replaces(.attention)) self.notifications_enabled.?.setActive(@intFromBool(projection.attention.system_notifications_enabled));
        self.tmux_supported = if (self.tmux_fields) |fields|
            projection.tmux_status_bar != null and fields.value.fields.len == self.tmux_toggles.items.len
        else false;
        if (self.edit_lease.replaces(.tmux_status_bar)) {
            if (self.tmux_fields) |fields| for (fields.value.fields[0..self.tmux_toggles.items.len], self.tmux_toggles.items) |field, button| {
                const saved = projection.tmux_status_bar orelse &.{};
                const enabled = for (saved) |id| {
                    if (std.mem.eql(u8, id, field.id)) break true;
                } else false;
                button.setActive(@intFromBool(enabled));
            };
        }
        self.refreshTmuxPreview();
        if (projection.tmux_status_warning) |warning| self.showTmuxWarning(warning);
        self.applyBackendAvailability();
        setLabel(self.allocator, self.theme_error.?, "") catch {};
        self.state.?.as(gtk.Widget).setVisible(0);
    }
    pub fn showProviderResult(self:*Panel, message:[]const u8) void {
        if (self.provider_result) |result| {
            setLabel(self.allocator,result,message) catch return;
            result.as(gtk.Widget).setVisible(1);
        }
    }
    pub fn showError(self: *Panel, message: []const u8) void {
        if (self.state) |label_widget| {
            setLabel(self.allocator, label_widget, message) catch {};
            label_widget.as(gtk.Widget).setVisible(1);
        }
    }

    pub fn renderCodexNotifyStatus(self: *Panel, status: settings.CodexNotifyStatus) void {
        self.ensureContent();
        const status_text = switch (status) {
            .missing => "Codex notify: Missing",
            .configured => "Codex notify: Configured",
            .conflict => "Codex notify: Conflict (existing command preserved)",
            .invalid => "Codex notify: Invalid TOML",
            .unsafe => "Codex notify: Unsafe path",
            .unsupported => "Codex notify: Unsupported target",
        };
        setLabel(self.allocator, self.codex_notify_status.?, status_text) catch {};
    }

    fn selectedTmuxFields(self: *Panel, out: *std.ArrayListUnmanaged([]const u8)) !void {
        const fields = self.tmux_fields orelse return;
        for (fields.value.fields[0..self.tmux_toggles.items.len], self.tmux_toggles.items) |field, button| {
            if (button.getActive() != 0) try out.append(self.allocator, field.id);
        }
    }

    fn refreshTmuxPreview(self: *Panel) void {
        const preview = self.tmux_preview orelse return;
        const facts = self.tmuxFacts();
        if (self.tmux_purpose) |entry| {
            entry.as(gtk.Widget).setSensitive(@intFromBool(self.tmux_supported and self.backend_available and facts != null));
        }
        if (!self.tmux_supported) {
            preview.setText("tmux Status Bar settings are unavailable.");
            return;
        }
        if (self.tmux_preview_binding == null) {
            preview.setText("Select a tmux pane to preview.");
            return;
        }
        if (self.tmux_preview_request != null) {
            preview.setText("Loading preview…");
            return;
        }
        if (facts == null) {
            preview.setText("Preview unavailable for this pane.");
            return;
        }
        var fields: std.ArrayListUnmanaged([]const u8) = .empty;
        defer fields.deinit(self.allocator);
        self.selectedTmuxFields(&fields) catch return;
        const view = settings.tmuxStatusView(self.allocator, fields.items, facts, self.tmuxPurposeDraft()) catch return;
        defer view.deinit();
        const line = if (fields.items.len == 0) "Status bar hidden"
            else if (view.value.preview.len == 0) "No selected fields available."
            else view.value.preview;
        setLabel(self.allocator, preview, line) catch {};
    }

    pub fn tmuxPreviewRoot(self: *const Panel) ?*gtk.Root {
        const preview = (self.tmux_preview orelse return null).as(gtk.Widget);
        return if (preview.getMapped() != 0) preview.getRoot() else null;
    }

    fn releaseTmuxPreview(self: *Panel) void {
        if (self.tmux_preview_binding) |binding| self.allocator.free(binding);
        if (self.tmux_preview_request) |request| self.allocator.free(request);
        if (self.tmux_preview_reply) |reply| reply.deinit();
        self.tmux_preview_binding = null;
        self.tmux_preview_request = null;
        self.tmux_preview_reply = null;
    }

    pub fn clearTmuxPreview(self: *Panel) void {
        if (self.tmux_preview_binding == null) return;
        self.releaseTmuxPreview();
        self.resetTmuxPurpose("");
        self.refreshTmuxPreview();
    }

    pub fn beginTmuxPreview(self: *Panel, binding: []const u8, request: []const u8, revision: u64) !void {
        const owned_binding = try self.allocator.dupe(u8, binding);
        errdefer self.allocator.free(owned_binding);
        const owned_request = try self.allocator.dupe(u8, request);
        if (self.tmux_preview_binding == null or !std.mem.eql(u8, self.tmux_preview_binding.?, binding)) {
            self.resetTmuxPurpose("");
        }
        self.releaseTmuxPreview();
        self.tmux_preview_binding = owned_binding;
        self.tmux_preview_revision = revision;
        self.tmux_preview_request = owned_request;
        self.refreshTmuxPreview();
    }

    pub fn finishTmuxPreview(self: *Panel, request: []const u8, reply: ?std.json.Parsed(settings.TmuxPreviewReply)) void {
        if (self.tmux_preview_request) |active| {
            if (std.mem.eql(u8, active, request)) {
                self.allocator.free(active);
                self.tmux_preview_request = null;
                self.tmux_preview_reply = reply;
                if (self.tmuxFacts() != null) {
                    const saved = self.savedTmuxPurpose();
                    const draft = self.tmuxPurposeDraft();
                    if (draft == null or std.mem.eql(u8, std.mem.trim(u8, draft.?, " "), saved)) {
                        self.resetTmuxPurpose(saved);
                    }
                }
                self.refreshTmuxPreview();
                return;
            }
        }
        if (reply) |stale| stale.deinit();
    }

    fn tmuxFacts(self: *const Panel) ?std.json.Value {
        return if (self.tmux_preview_reply) |reply| reply.value.response.result.tmux_status_facts else null;
    }

    fn savedTmuxPurpose(self: *const Panel) []const u8 {
        const facts = self.tmuxFacts() orelse return "";
        if (facts != .object) return "";
        const value = facts.object.get("purpose") orelse return "";
        return if (value == .string) value.string else "";
    }

    pub fn tmuxPurposeDraft(self: *const Panel) ?[]const u8 {
        if (!self.tmux_purpose_dirty) return null;
        const widget = self.tmux_purpose orelse return null;
        return text(widget);
    }

    fn resetTmuxPurpose(self: *Panel, value: []const u8) void {
        const widget = self.tmux_purpose orelse return;
        const was_rendering = self.rendering;
        self.rendering = true;
        defer self.rendering = was_rendering;
        setEntry(self.allocator, widget, value) catch return;
        self.tmux_purpose_dirty = false;
    }

    fn tmuxPurposeChanged(_: *gtk.Editable, self: *Panel) callconv(.c) void {
        if (self.rendering) return;
        self.tmux_purpose_dirty = !std.mem.eql(u8, text(self.tmux_purpose.?), self.savedTmuxPurpose());
        self.edit_lease.edit(.tmux_status_bar);
        self.refreshTmuxPreview();
    }

    fn tmuxPreviewShown(_: *gtk.Widget, self: *Panel) callconv(.c) void {
        self.action_fn(self.action_context, .preview_tmux_status_bar);
    }

    fn tmuxPreviewHidden(_: *gtk.Widget, self: *Panel) callconv(.c) void {
        self.clearTmuxPreview();
    }

    fn tmuxChanged(_: *gtk.ToggleButton, self: *Panel) callconv(.c) void {
        if (self.rendering) return;
        self.edit_lease.edit(.tmux_status_bar);
        self.refreshTmuxPreview();
    }

    fn saveTmuxClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (!self.tmux_supported) return;
        var fields: std.ArrayListUnmanaged([]const u8) = .empty;
        defer fields.deinit(self.allocator);
        self.selectedTmuxFields(&fields) catch return;
        self.showTmuxWarning("");
        self.action_fn(self.action_context, .{ .tmux_status_bar = fields.items });
    }

    fn showTmuxWarning(self: *Panel, message: []const u8) void {
        const warning = self.tmux_warning orelse return;
        setLabel(self.allocator, warning, message) catch return;
        warning.as(gtk.Widget).setVisible(@intFromBool(message.len != 0));
    }

    fn ensureContent(self: *Panel) void {
        if (self.content != null) return;
        const shell=gtk.Box.new(.vertical,8);
        _=shell.as(gobject.Object).refSink();
        const state_label=label("Loading Settings…","caption");
        state_label.as(gtk.Widget).setVisible(0);
        shell.append(state_label.as(gtk.Widget));
        const rebase=gtk.Button.new();self.rebase=rebase;
        rebase.as(gtk.Widget).setVisible(0);shell.append(rebase.as(gtk.Widget));
        connect(rebase,Panel,rebaseClicked,self);
        _=gtk.Widget.signals.unmap.connect(shell.as(gtk.Widget),*Panel,hidden,self,.{});
        _=gtk.Widget.signals.map.connect(shell.as(gtk.Widget),*Panel,contentMapped,self,.{});
        const scroll = gtk.ScrolledWindow.new();
        scroll.as(gtk.Widget).setVexpand(1);
        const body = gtk.Stack.new();
        self.pages = body;
        body.setVhomogeneous(0);body.setHhomogeneous(0);
        const appearance_page = gtk.Box.new(.vertical, 14);
        setMargins(body.as(gtk.Widget), 18);

        const themes = section("Theme");
        const follow = gtk.CheckButton.newWithLabel("Follow system appearance");
        self.theme_follow = follow;
        @import("form_controls.zig").wrapCheck(follow);
        _ = gtk.CheckButton.signals.toggled.connect(follow, *Panel, themeFollowChanged, self, .{});
        themes.append(follow.as(gtk.Widget));
        const swatches=gtk.FlowBox.new();swatches.setSelectionMode(.none);
        swatches.setMinChildrenPerLine(1);swatches.setMaxChildrenPerLine(2);
        swatches.setHomogeneous(1);swatches.setRowSpacing(8);swatches.setColumnSpacing(8);
        for (0..6) |index| {
                const button = gtk.Button.new();
                const preview_css = gtk.CssProvider.new();
                self.theme_preview_css[index] = preview_css;
                button.as(gtk.Widget).getStyleContext().addProvider(preview_css.as(gtk.StyleProvider), gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 20);
                const swatch = gtk.Label.new("Loading theme…");
                swatch.setLines(3);swatch.setWrap(1);swatch.setWrapMode(.word_char);
                button.setChild(swatch.as(gtk.Widget));
                button.as(gtk.Widget).setHexpand(1);
                button.as(gtk.Widget).setSizeRequest(-1, 88);
                self.theme_buttons[index] = button;
                self.theme_contexts[index] = .{ .owner = self, .index = index };
                _ = gtk.Button.signals.clicked.connect(button, *ThemeChoice, themeChosen, &self.theme_contexts[index], .{});
                swatches.insert(button.as(gtk.Widget),-1);
        }
        themes.append(swatches.as(gtk.Widget));
        const advanced = gtk.Expander.new(null);
        advanced.setLabelWidget(label("Advanced terminal colors","caption").as(gtk.Widget));
        self.theme_list = theme.themeNames(self.allocator) catch .empty;
        var names: std.ArrayListUnmanaged(?[*:0]const u8) = .empty;
        defer names.deinit(self.allocator);
        names.append(self.allocator, "Same as application") catch {};
        for (self.theme_list.items) |name| names.append(self.allocator, name.ptr) catch {};
        names.append(self.allocator, null) catch {};
        const dropdown = gtk.DropDown.newFromStrings(@ptrCast(names.items.ptr));
        @import("form_controls.zig").wrapDropDown(dropdown);
        dropdown.setEnableSearch(1);
        self.theme_dropdown = dropdown;
        _ = gobject.Object.signals.notify.connect(dropdown, *Panel, terminalThemeChanged, self, .{ .detail = "selected" });
        advanced.setChild(dropdown.as(gtk.Widget));
        themes.append(advanced.as(gtk.Widget));
        self.theme_error = gtk.Label.new("");
        self.theme_error.?.setWrap(1);
        themes.append(self.theme_error.?.as(gtk.Widget));
        appearance_page.append(themes.as(gtk.Widget));
        const appearance = section("Appearance");
        const adaptive = toggle("Adaptive Control Center width", true);
        const interface_text_scale = gtk.SpinButton.newWithRange(80, 200, 10);
        const width = gtk.SpinButton.newWithRange(200, 390, 1);
        const save_width = gtk.Button.newWithLabel("Save Appearance");
        appendRow(appearance, adaptive.as(gtk.Widget), width.as(gtk.Widget), save_width.as(gtk.Widget));
        appendRow(appearance, label("Interface text size (%)", "caption").as(gtk.Widget), interface_text_scale.as(gtk.Widget), null);
        const layout_visible = toggle("Show Layout", true);
        const inbox_visible = toggle("Show Inbox", false);
        appearance.append(label("Use Layout and Inbox buttons in each Workspace to change panel visibility.","caption").as(gtk.Widget));
        layout_visible.as(gtk.Widget).setVisible(0);
        inbox_visible.as(gtk.Widget).setVisible(0);
        const send_on_approve = toggle("Approve inserts and presses Return", false);
        appearance.append(send_on_approve.as(gtk.Widget));
        const chat_message_cache = gtk.SpinButton.newWithRange(16, 2048, 16);
        const chat_presentation_cache = gtk.SpinButton.newWithRange(1, 256, 1);
        appearance.append(label("Chat memory — in memory only", "caption").as(gtk.Widget));
        appendRow(appearance, label("Messages and index (MiB)", "caption").as(gtk.Widget), chat_message_cache.as(gtk.Widget), null);
        appendRow(appearance, label("Rendered content (MiB)", "caption").as(gtk.Widget), chat_presentation_cache.as(gtk.Widget), null);
        appearance_page.append(appearance.as(gtk.Widget));
        _ = body.addTitled(appearance_page.as(gtk.Widget), "appearance", "Appearance");

        const monitoring = section("Session monitoring");
        const summaries = section("Automatic summaries");
        const notify = section("Codex Notify");
        const monitoring_enabled = toggle("Monitor tmux Sessions", true);
        const monitoring_codex_titles = toggle("Use Codex pane-title signals", true);
        const monitoring_quiet_period = gtk.SpinButton.newWithRange(1, 30, 1);
        const save_monitoring = gtk.Button.newWithLabel("Save Monitoring");
        monitoring.append(monitoring_enabled.as(gtk.Widget));
        monitoring.append(monitoring_codex_titles.as(gtk.Widget));
        appendRow(monitoring, label("Analyze after quiet (seconds)", "caption").as(gtk.Widget), monitoring_quiet_period.as(gtk.Widget), save_monitoring.as(gtk.Widget));
        const summary_enabled = toggle("Use Adam summaries", false);
        const model = gtk.Entry.new();
        model.setPlaceholderText("No text profile selected");
        model.as(gtk.Editable).setEditable(0);
        model.as(gtk.Widget).setVisible(0);
        const selected_profile = label("No text profile selected","caption");
        selected_profile.setWrap(1);
        selected_profile.setWrapMode(.word_char);
        selected_profile.setXalign(0);
        const summary_profiles = gtk.Box.new(.vertical, 4);
        const timeout = gtk.SpinButton.newWithRange(1, 60, 1);
        const quiet_period = gtk.SpinButton.newWithRange(1, 30, 1);
        const save_summary = gtk.Button.newWithLabel("Save");
        const test_summary = gtk.Button.newWithLabel("Test Provider");
        summaries.append(summary_enabled.as(gtk.Widget));
        summaries.append(selected_profile.as(gtk.Widget));
        summaries.append(summary_profiles.as(gtk.Widget));
        summaries.append(model.as(gtk.Widget));
        appendRow(summaries, label("Timeout (seconds)", "caption").as(gtk.Widget), timeout.as(gtk.Widget), save_summary.as(gtk.Widget));
        summaries.append(test_summary.as(gtk.Widget));
        const result_label=label("","caption");result_label.setWrap(1);result_label.setXalign(0);
        result_label.as(gtk.Widget).setVisible(0);summaries.append(result_label.as(gtk.Widget));self.provider_result=result_label;
        const codex_notify_status = label("Codex notify: Not checked", "caption");
        const inspect_codex_notify = gtk.Button.newWithLabel("Check Codex Notify");
        appendRow(notify, codex_notify_status.as(gtk.Widget), inspect_codex_notify.as(gtk.Widget), null);
        notify.append(label("Legacy configuration only. Notifications use the app server.", "caption").as(gtk.Widget));
        _ = body.addTitled(monitoring.as(gtk.Widget), "monitoring", "Session monitoring");
        _ = body.addTitled(summaries.as(gtk.Widget), "summaries", "Automatic summaries");
        _ = body.addTitled(notify.as(gtk.Widget), "codex_notify", "Codex Notify");

        const notifications = section("Notifications");
        const notifications_enabled = toggle("Show generic system notifications for urgent attention", false);
        const save_notifications = gtk.Button.newWithLabel("Save Notifications");
        appendRow(notifications, notifications_enabled.as(gtk.Widget), save_notifications.as(gtk.Widget), null);
        notifications.append(label("Terminal output is never copied into a notification.", "caption").as(gtk.Widget));
        const codex_sessions = gtk.Button.newWithLabel("All Codex sessions…");
        connect(codex_sessions, Panel, codexClicked, self);
        notifications.append(codex_sessions.as(gtk.Widget));
        const connectors = gtk.Button.newWithLabel("Monitoring sources and connectors…");
        connect(connectors, Panel, connectorsClicked, self);
        notifications.append(connectors.as(gtk.Widget));
        _ = body.addTitled(notifications.as(gtk.Widget), "notifications", "Notifications");

        const tmux = section("tmux Status Bar");
        self.tmux_preview = label("Loading Settings…", "monospace");
        _ = gtk.Widget.signals.map.connect(self.tmux_preview.?.as(gtk.Widget), *Panel, tmuxPreviewShown, self, .{});
        _ = gtk.Widget.signals.unmap.connect(self.tmux_preview.?.as(gtk.Widget), *Panel, tmuxPreviewHidden, self, .{});
        tmux.append(self.tmux_preview.?.as(gtk.Widget));
        tmux.append(label("Save updates open panes in this workspace and sets the default for new sessions.", "caption").as(gtk.Widget));
        const purpose = gtk.Entry.new();
        purpose.setPlaceholderText("Task or purpose for this pane");
        purpose.setMaxLength(128);
        purpose.as(gtk.Widget).setSensitive(0);
        self.tmux_purpose = purpose;
        _ = gtk.Editable.signals.changed.connect(purpose.as(gtk.Editable), *Panel, tmuxPurposeChanged, self, .{});
        tmux.append(purpose.as(gtk.Widget));
        self.tmux_save = gtk.Button.newWithLabel("Save");
        connect(self.tmux_save.?, Panel, saveTmuxClicked, self);
        tmux.append(self.tmux_save.?.as(gtk.Widget));
        self.tmux_warning = label("", "caption");
        self.tmux_warning.?.setWrap(1);
        self.tmux_warning.?.as(gtk.Widget).setVisible(0);
        tmux.append(self.tmux_warning.?.as(gtk.Widget));
        self.tmux_fields = settings.tmuxStatusView(self.allocator, &.{}, null, null) catch null;
        if (self.tmux_fields) |fields| for (fields.value.fields) |field| {
            const title = self.allocator.dupeSentinel(u8, field.label, 0) catch break;
            defer self.allocator.free(title);
            self.tmux_toggles.ensureUnusedCapacity(self.allocator, 1) catch break;
            const button = gtk.ToggleButton.new();
            button.as(gtk.Button).setLabel(title);
            @import("form_controls.zig").wrapCaption(button.as(gtk.Button).getChild());
            self.tmux_toggles.appendAssumeCapacity(button);
            _ = gtk.ToggleButton.signals.toggled.connect(button, *Panel, tmuxChanged, self, .{});
            tmux.append(button.as(gtk.Widget));
        };
        _ = body.addTitled(tmux.as(gtk.Widget), "tmux_status_bar", "tmux Status Bar");

        const connections = section("Connections");
        const open_connections = gtk.Button.newWithLabel("Open Connections…");
        connections.append(open_connections.as(gtk.Widget));
        _ = body.addTitled(connections.as(gtk.Widget), "connections", "Connections");
        const resources = section("Resources");
        const open_resources = gtk.Button.newWithLabel("Open Resources…");
        resources.append(open_resources.as(gtk.Widget));
        _ = body.addTitled(resources.as(gtk.Widget), "resources", "Resources");
        self.voice = voice_settings.Panel.create() catch null;
        if (self.voice) |panel| {
            if (self.prompt_editor) |editor| panel.attachTextEditor(editor);
            panel.summary_entry = model;
            panel.summary_label = selected_profile;
            _ = gtk.Editable.signals.changed.connect(model.as(gtk.Editable), *voice_settings.Panel, voice_settings.Panel.summaryChanged, panel, .{});
            panel.summary_rows = summary_profiles;
            panel.callback = voiceAction;
            panel.observations_changed = voiceObserved;
            panel.callback_context = self;
            _ = body.addTitled(panel.root.as(gtk.Widget), "voice", "Voice");
        }
        scroll.setChild(body.as(gtk.Widget));
        shell.append(scroll.as(gtk.Widget));
        connect(save_width, Panel, saveWidthClicked, self);
        connect(save_monitoring, Panel, saveMonitoringClicked, self);
        connect(save_summary, Panel, saveSummaryClicked, self);
        connect(test_summary, Panel, testSummaryClicked, self);
        connect(inspect_codex_notify, Panel, inspectCodexNotifyClicked, self);
        connect(save_notifications, Panel, saveNotificationsClicked, self);
        connect(open_connections, Panel, connectionsClicked, self);
        connect(open_resources, Panel, resourcesClicked, self);
        self.content = shell;
        self.state = state_label;
        self.adaptive_width = adaptive;
        self.interface_text_scale = interface_text_scale;
        self.chat_message_cache = chat_message_cache;
        self.chat_presentation_cache = chat_presentation_cache;
        self.width = width;
        self.save_width = save_width;
        self.layout_visible = layout_visible;
        self.inbox_visible = inbox_visible;
        self.send_on_approve = send_on_approve;
        self.monitoring_enabled = monitoring_enabled;
        self.monitoring_codex_titles = monitoring_codex_titles;
        self.monitoring_quiet_period = monitoring_quiet_period;
        self.save_monitoring = save_monitoring;
        self.summary_enabled = summary_enabled;
        self.summary_model = model;
        self.summary_timeout = timeout;
        self.summary_quiet_period = quiet_period;
        self.save_summary = save_summary;
        self.test_summary = test_summary;
        self.codex_notify_status = codex_notify_status;
        self.inspect_codex_notify = inspect_codex_notify;
        self.notifications_enabled = notifications_enabled;
        self.save_notifications = save_notifications;
        for ([_]*gtk.SpinButton{interface_text_scale,width,chat_message_cache,chat_presentation_cache}) |field| trackEdit(self,.appearance,field.as(gtk.Editable),gtk.Editable.signals.changed);
        for ([_]*gtk.ToggleButton{adaptive,layout_visible,inbox_visible,send_on_approve}) |field| trackEdit(self,.appearance,field,gtk.ToggleButton.signals.toggled);
        for ([_]*gtk.ToggleButton{monitoring_enabled,monitoring_codex_titles}) |field| trackEdit(self,.monitoring,field,gtk.ToggleButton.signals.toggled);
        trackEdit(self,.monitoring,monitoring_quiet_period.as(gtk.Editable),gtk.Editable.signals.changed);
        trackEdit(self,.session_summary,summary_enabled,gtk.ToggleButton.signals.toggled);
        trackEdit(self,.session_summary,model.as(gtk.Editable),gtk.Editable.signals.changed);
        for ([_]*gtk.SpinButton{timeout,quiet_period}) |field| trackEdit(self,.session_summary,field.as(gtk.Editable),gtk.Editable.signals.changed);
        trackEdit(self,.attention,notifications_enabled,gtk.ToggleButton.signals.toggled);
    }

    pub fn themeError(self: *Panel, message: []const u8) void {
        self.ensureContent();
        const value = std.fmt.allocPrint(self.allocator, "Cannot load theme: {s}. Previous colors retained.", .{message}) catch return;
        defer self.allocator.free(value);
        setLabel(self.allocator, self.theme_error.?, value) catch {};
    }
    fn applyBackendAvailability(self: *Panel) void {
        for (self.theme_buttons) |candidate| if (candidate) |button| button.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and self.theme_projection != null));
        if (self.theme_follow) |follow| follow.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and self.theme_projection != null));
        if (self.theme_dropdown) |dropdown| dropdown.as(gtk.Widget).setSensitive(@intFromBool(self.backend_available and self.theme_projection != null));
        const tmux_enabled = @intFromBool(self.backend_available and self.tmux_supported);
        if (self.tmux_save) |button| button.as(gtk.Widget).setSensitive(tmux_enabled);
        for (self.tmux_toggles.items) |button| button.as(gtk.Widget).setSensitive(tmux_enabled);
        const enabled = @intFromBool(self.backend_available);
        inline for (.{ self.save_width, self.save_monitoring, self.save_summary, self.test_summary, self.inspect_codex_notify, self.save_notifications }) |candidate| {
            if (candidate) |button| button.as(gtk.Widget).setSensitive(enabled);
        }
        if (!self.backend_available) self.showError("Background unavailable — Settings remain open. Reconnect to save.");
    }

    fn summaryValue(self: *Panel) settings.SessionSummary {
        const model_text = text(self.summary_model.?);
        return .{
            .enabled = self.summary_enabled.?.getActive() != 0,
            .model = if (model_text.len == 0) null else model_text,
            .timeout_ms = @as(u64, @intCast(self.summary_timeout.?.getValueAsInt())) * 1000,
            .quiet_period_ms = @as(u64, @intCast(self.summary_quiet_period.?.getValueAsInt())) * 1000,
        };
    }
};

fn rebaseClicked(_: *gtk.Button,self:*Panel) callconv(.c) void {
    self.edit_lease.rebase();self.action_fn(self.action_context,.reload);
}
fn trackEdit(panel:*Panel,comptime edit_section:@import("settings_edit.zig").Section,widget:anytype,comptime signal:anytype) void {
    const Handler=struct {
        fn changed(_: @TypeOf(widget),self:*Panel) callconv(.c) void {
            if(!self.rendering) self.edit_lease.edit(edit_section);
        }
    };
    _=signal.connect(widget,*Panel,Handler.changed,panel,.{});
}

fn contentMapped(_: *gtk.Widget,self:*Panel) callconv(.c) void {
    if(self.voice) |panel| panel.readAccount();
}
fn hidden(_: *gtk.Widget, self: *Panel) callconv(.c) void {
    if (self.voice) |panel| panel.cancelTests();
}
fn saveWidthClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    const layout_visible = self.layout_visible.?.getActive() != 0;
    const inbox_visible = self.inbox_visible.?.getActive() != 0;
    self.action_fn(self.action_context, .{ .appearance = .{
        .layout_map_width = if (self.adaptive_width.?.getActive() != 0) null else @intCast(self.width.?.getValueAsInt()),
        .interface_text_scale_percent = @intCast(self.interface_text_scale.?.getValueAsInt()),
        .layout_map_visible = layout_visible,
        .inbox_visible = inbox_visible,
        .inbox_width = null,
        .terminal_delivery_mode = if (self.send_on_approve.?.getActive() != 0) "send" else "insert",
        .lgp_cache = .{ .message_mib = @intCast(self.chat_message_cache.?.getValueAsInt()), .presentation_mib = @intCast(self.chat_presentation_cache.?.getValueAsInt()) },
        .chat_send_mode = if (self.chat_modified) "modified_enter" else "enter",
    } });
}
fn saveSummaryClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .{ .session_summary = self.summaryValue() });
}
fn saveMonitoringClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .{ .monitoring = .{
        .enabled = self.monitoring_enabled.?.getActive() != 0,
        .codex_title_detection = self.monitoring_codex_titles.?.getActive() != 0,
        .quiet_period_ms = @as(u64, @intCast(self.monitoring_quiet_period.?.getValueAsInt())) * 1000,
    } });
}
fn testSummaryClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.showProviderResult("Checking provider…");
    self.action_fn(self.action_context, .{ .test_summary = self.summaryValue() });
}
fn inspectCodexNotifyClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .inspect_codex_notify);
}
fn saveNotificationsClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .{ .attention = .{ .system_notifications_enabled = self.notifications_enabled.?.getActive() != 0 } });
}
fn workspaceFontClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .open_workspace_font);
}
fn connectionsClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .open_connections);
}
fn resourcesClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .open_resources);
}

fn section(title: [*:0]const u8) *gtk.Box {
    const box = gtk.Box.new(.vertical, 8);
    box.as(gtk.Widget).addCssClass("card");
    setMargins(box.as(gtk.Widget), 12);
    box.append(label(title, "heading").as(gtk.Widget));
    return box;
}
fn appendRow(box: *gtk.Box, first: *gtk.Widget, second: *gtk.Widget, third: ?*gtk.Widget) void {
    const row = gtk.Box.new(.vertical, 8);
    first.setHexpand(1);
    row.append(first);
    row.append(second);
    if (third) |value| row.append(value);
    box.append(row.as(gtk.Widget));
}
fn toggle(title: [*:0]const u8, active: bool) *gtk.ToggleButton {
    const value = gtk.ToggleButton.new();
    value.as(gtk.Button).setChild(label(title, "caption").as(gtk.Widget));
    value.setActive(@intFromBool(active));
    return value;
}
fn text(value: *gtk.Entry) []const u8 {
    return std.mem.span(value.as(gtk.Editable).getText());
}
fn setEntry(allocator: std.mem.Allocator, target: *gtk.Entry, value: []const u8) !void {
    const owned = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(owned);
    target.as(gtk.Editable).setText(owned);
}
fn label(text_value: [*:0]const u8, class: [*:0]const u8) *gtk.Label {
    const value = gtk.Label.new(text_value);
    value.setXalign(0);
    value.setWrap(1);value.setWrapMode(.word_char);
    value.as(gtk.Widget).addCssClass(class);
    return value;
}
fn setLabel(allocator: std.mem.Allocator, target: *gtk.Label, value: []const u8) !void {
    const owned = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(owned);
    target.setLabel(owned);
}
fn setMargins(widget: *gtk.Widget, value: c_int) void {
    widget.setMarginTop(value);
    widget.setMarginBottom(value);
    widget.setMarginStart(value);
    widget.setMarginEnd(value);
}
fn connect(button: *gtk.Button, comptime Context: type, callback: *const fn (*gtk.Button, *Context) callconv(.c) void, context: *Context) void {
    if(button.getChild()) |child| if(gobject.ext.cast(gtk.Label,child.as(gobject.Object))) |caption| {caption.setWrap(1);caption.setWrapMode(.word_char);};
    _ = gtk.Button.signals.clicked.connect(button, *Context, callback, context, .{});
}

fn codexClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .open_codex);
}
fn connectorsClicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
    self.action_fn(self.action_context, .open_connectors);
}

fn themeChosen(_: *gtk.Button, context: *ThemeChoice) callconv(.c) void {
    const self = context.owner;
    if (self.rendering or !self.backend_available) return;
    const projected = self.theme_projection orelse return;
    if (context.index >= projected.choices.len) return;
    var selection = self.appearance_value.theme;
    selection.mode = "preset";
    selection.preset = projected.choices[context.index].id;
    selection.terminal_theme = null;
    self.action_fn(self.action_context, .{ .theme_selection = selection });
}
fn themeFollowChanged(button: *gtk.CheckButton, self: *Panel) callconv(.c) void {
    if (self.rendering or !self.backend_available) return;
    var selection = self.appearance_value.theme;
    selection.mode = if (button.getActive() != 0) "system" else "preset";
    self.action_fn(self.action_context, .{ .theme_selection = selection });
}
fn terminalThemeChanged(dropdown: *gtk.DropDown, _: *gobject.ParamSpec, self: *Panel) callconv(.c) void {
    if (self.rendering or !self.backend_available) return;
    const selected = dropdown.getSelected();
    if (selected > self.theme_list.items.len) return;
    var selection = self.appearance_value.theme;
    selection.terminal_theme = if (selected == 0) null else self.theme_list.items[selected - 1];
    self.action_fn(self.action_context, .{ .theme_selection = selection });
}
