//! Native Voice controls over the shared local Host contract. No provider here.

const global = @import("../../../global.zig");
const std = @import("std");
const gtk = @import("gtk");
const glib = @import("glib");
const gio = @import("gio");
const gdk = @import("gdk");
const gobject = @import("gobject");
const domain = @import("dictate.zig");
const c = @import("polar_station_c");
const a = std.heap.c_allocator;
const Value = std.json.Value;
const field = domain.field;
const string = domain.string;
const boolean = domain.boolean;
fn eq(x: []const u8, y: []const u8) bool {
    return std.mem.eql(u8, x, y);
}
fn number(v: Value, k: []const u8) i64 {
    const f = field(v, k);
    return if (f == .integer) f.integer else 0;
}
fn label(text: [:0]const u8) *gtk.Label {
    const v = gtk.Label.new(text);
    v.setWrap(1);v.setWrapMode(.word_char);
    v.setXalign(0);
    return v;
}
fn setText(v: *gtk.Label, text: []const u8) void {
    const z = a.dupeSentinel(u8, text, 0) catch return;
    defer a.free(z);
    v.setText(z);
}

const wrapCaption=@import("form_controls.zig").wrapCaption;

fn setEditorText(editor: *gtk.TextView, text: []const u8) void {
    const value = a.dupeSentinel(u8, text, 0) catch return;
    defer a.free(value);
    editor.getBuffer().setText(value, @intCast(text.len));
}



pub const Panel = struct {
    edit_lease:@import("settings_edit.zig").Lease,
    rendering_settings:bool=false,
    rebase: *gtk.Button,
    prompt_editor: ?*@import("settings_text_editor.zig").Panel = null,
    root: *gtk.Box,
    sections: *gtk.Stack,
    instructions: *gtk.Box,
    summaries: std.StringHashMapUnmanaged(*gtk.Label) = .empty,
    account_setup: *gtk.Box,
    microphone_setup: *gtk.Box,
    service_setup: *gtk.Box,
    observations_changed: ?*const fn (?*anyopaque) void = null,
    checking_account: bool = false,
    account_error: ?[]u8 = null,
    account_connected: ?bool = null,
    direct_asr: bool = false,
    setup_trial_verified: bool = false,
    service_available: ?bool = null,
    actual_device_count: usize = 1,
    input_available: ?bool = null,
    status: *gtk.Label,
    root_status:*gtk.Label,
    account: *gtk.Label,
    transcription_mode: *gtk.Box,
    profile_rows: *gtk.Box = undefined,
    profile_hint: *gtk.Label = undefined,
    profile_result: *gtk.Label = undefined,
    profile_revision: i64 = -1,
    profile_fields: [5]*gtk.Entry = undefined,
    editing_rows: *gtk.Box = undefined,
    service_rows: *gtk.Box = undefined,
    summary_rows: ?*gtk.Box = null,
    summary_entry: ?*gtk.Entry = null,
    summary_label: ?*gtk.Label = null,
    profile_gateway: *gtk.CheckButton = undefined,
    remove_key: *gtk.CheckButton = undefined,
    service_editor: *gtk.Expander = undefined,
    service_target: *gtk.Label = undefined,
    connection_fields: *gtk.Box = undefined,
    save_connection: *gtk.Button = undefined,
    profile_inputs: *gtk.Box = undefined,
    catalog: ?std.json.Parsed(Value) = null,
    service_generation: u64 = 0,
    profile_adapter: *gtk.DropDown = undefined,
    adapter_ids: [3][]const u8 = undefined,
    adapter_count: usize = 0,
    service_from_choice: bool = false,
    profile_wav: *gtk.CheckButton = undefined,
    shortcut_mode: *gtk.Label,
    output_mode:*gtk.Box,
    retention_enabled:*gtk.CheckButton,
    retention_days:*gtk.SpinButton,
    cleanup_confirmation:@import("dictate_cleanup.zig").Confirmation=.{},
    cleanup_preview:?std.json.Parsed(Value)=null,
    context: *gtk.CheckButton,
    reference_hint: *gtk.Label,
    devices: *gtk.DropDown,
    learning:?std.json.Parsed(Value)=null,
    learning_enabled:?*gtk.CheckButton=null,
    learning_rows:?*gtk.Box=null,
    learning_updating:bool=false,

    device_names: *gtk.StringList,
    test_editor: *gtk.TextView,
    glossary: *gtk.TextView,
    meter: *gtk.LevelBar,
    usage: *gtk.Label,
    next_cleanup:*gtk.Label,
    cleanup_requested:bool=false,
    import_issues:*gtk.Box,
    playback_controls: *gtk.MediaControls,
    player: ?*gtk.MediaFile = null,
    playback_id: ?[]u8 = null,
    playback_generation: u64 = 0,
    local_pcm: std.ArrayListUnmanaged(u8) = .empty,
    speech: ?*c.DictateSpeech,
    incoming: *glib.AsyncQueue,
    outgoing: *glib.AsyncQueue,
    thread: ?std.Thread = null,
    config: ?std.json.Parsed(Value) = null,
    updating_mode: bool = false,

    mode_saving: bool = false,
    device_ids: std.ArrayListUnmanaged([:0]u8) = .empty,
    audio: ?*c.PolarStationAudio = null,
    listing: ?*c.PolarStationAudio = null,
    test_id: ?[]u8 = null,
    pending_test: ?[]u8 = null,
    test_upload: bool = false,
    audio_events: u8 = 0,
    stopped: bool = false,
    callback: ?*const fn (?*anyopaque, bool) void = null,
    callback_context: ?*anyopaque = null,
    const PromptJob = enum { none, read, save };
    const Job = struct { edit_section:?@import("settings_edit.zig").Section=null, edit_id:?[]u8=null, prompt: PromptJob = .none, request: []u8, result: [*c]u8 = null, transcribe: bool = false, local_pcm: ?[]u8 = null, playback_generation: u64 = 0 };
    fn setStatus(self: *Panel, text: []const u8) void {
        setText(self.status, text);
        setText(self.root_status,text);
        self.root_status.as(gtk.Widget).setVisible(@intFromBool(text.len != 0));
        self.updateEditControls();
    }
    pub fn create() !*Panel {
        const self = try a.create(Panel);
        const root = gtk.Box.new(.vertical, 12);
        const sections = gtk.Stack.new();
        sections.setVhomogeneous(0);
        sections.setHhomogeneous(0);
        const output = preferencePage(sections, "output");
        const transcription = preferencePage(sections, "transcription");
        const text_processing = preferencePage(sections, "text_processing");
        const services = preferencePage(sections, "ai_services");
        const shortcuts = preferencePage(sections, "shortcut");
        const language = preferencePage(sections, "terminology");
        const learning_box = preferencePage(sections, "learning");
        const instructions = preferencePage(sections, "instructions");
        const retention = preferencePage(sections, "retention");
        const account_setup = gtk.Box.new(.vertical, 8);
        const microphone_setup = gtk.Box.new(.vertical, 8);
        const service_setup = gtk.Box.new(.vertical, 8);
        for ([_]*gtk.Box{ account_setup, microphone_setup, service_setup }) |section|
            _ = section.as(gobject.Object).refSink();
        const status = label("Voice: checking local Host…");
        service_setup.append(status.as(gtk.Widget));
        const account = label("Account not checked");
        account_setup.append(account.as(gtk.Widget));
        self.* = .{ .sections=sections, .instructions=instructions, .root_status=label(""), .edit_lease=.init(a), .reference_hint=label(""), .next_cleanup=label("Checking retention schedule…"),.import_issues=gtk.Box.new(.vertical,6),.output_mode=gtk.Box.new(.vertical, 4),.retention_enabled=gtk.CheckButton.newWithLabel("Automatically clean up completed history and audio"),.retention_days=gtk.SpinButton.newWithRange(1,4294967295,1), .shortcut_mode = label(""), .transcription_mode = gtk.Box.new(.vertical, 4), .rebase = gtk.Button.newWithLabel(""), .root = root, .account_setup = account_setup, .microphone_setup = microphone_setup, .service_setup = service_setup, .status = status, .account = account, .context = gtk.CheckButton.newWithLabel(""), .device_names = gtk.StringList.new(null), .devices = gtk.DropDown.new(null, null), .test_editor = gtk.TextView.new(), .glossary = gtk.TextView.new(), .meter = gtk.LevelBar.newForInterval(0, 1), .usage = label("Saved audio usage: checking…"), .playback_controls = gtk.MediaControls.new(null), .speech = c.polar_station_dictate_speech_new(), .incoming = glib.AsyncQueue.new(), .outgoing = glib.AsyncQueue.new() };
        root.append(sections.as(gtk.Widget));
        root.append(self.root_status.as(gtk.Widget));
        self.root_status.as(gtk.Widget).setVisible(0);
        root.append(self.rebase.as(gtk.Widget));
        _ = gtk.Button.signals.clicked.connect(self.rebase, *Panel, rebaseClicked, self, .{});
        self.rebase.as(gtk.Widget).setVisible(0);
        _=gtk.TextBuffer.signals.changed.connect(self.glossary.getBuffer(),*Panel,glossaryChanged,self,.{});
        _=gtk.CheckButton.signals.toggled.connect(self.context,*Panel,voiceToggled,self,.{});
        _=gobject.Object.signals.notify.connect(self.devices,*Panel,deviceChanged,self,.{.detail="selected"});
        _=gtk.CheckButton.signals.toggled.connect(self.retention_enabled,*Panel,retentionToggled,self,.{});
        _=gtk.Editable.signals.changed.connect(self.retention_days.as(gtk.Editable),*Panel,retentionChanged,self,.{});
        @import("form_controls.zig").wrapDropDown(self.devices);
        self.device_names.append("System default");
        button(account_setup, "Sign in / Switch account", signIn, self);
        button(account_setup, "Cancel sign-in", cancelLogin, self);
        button(account_setup, "Recheck", refresh, self);
        shortcuts.append(self.shortcut_mode.as(gtk.Widget));
        button(shortcuts, "Open system settings…", shortcut, self);
        shortcuts.append(label("GNOME: Apps → Polar Station → Global Shortcuts. Tap to start and tap again to finish, or hold to record and release to finish.").as(gtk.Widget));
        microphone_setup.append(label("Microphone access is managed by your desktop audio service. Choose System default or a fixed input and run the local test. A missing fixed input stops capture.").as(gtk.Widget));
        try self.device_ids.append(a, try a.dupeSentinel(u8, "", 0));
        self.devices.setModel(self.device_names.as(gio.ListModel));
        microphone_setup.append(self.devices.as(gtk.Widget));
        button(microphone_setup, "Save microphone", saveField(.microphone), self);
        self.profile_rows = gtk.Box.new(.vertical, 4);
        transcription.append(self.profile_rows.as(gtk.Widget));
        self.profile_hint = label("");
        self.profile_result = label("");
        transcription.append(self.profile_hint.as(gtk.Widget));
        button(transcription, "AI services", manageServices, self);
        self.editing_rows = gtk.Box.new(.vertical, 4);
        text_processing.append(self.editing_rows.as(gtk.Widget));
        button(text_processing, "AI services", manageServices, self);
        self.service_rows = gtk.Box.new(.vertical, 6);
        services.append(self.service_rows.as(gtk.Widget));
        const editor = gtk.Expander.new("Add connection or profile");
        self.service_editor = editor;
        const form = gtk.Box.new(.vertical, 6);
        editor.setChild(form.as(gtk.Widget));
        services.append(editor.as(gtk.Widget));
        self.service_target = label("");
        form.append(self.service_target.as(gtk.Widget));
        self.connection_fields = gtk.Box.new(.vertical, 6);
        form.append(self.connection_fields.as(gtk.Widget));
        self.profile_inputs = gtk.Box.new(.vertical, 6);
        self.profile_adapter = gtk.DropDown.new(null, null);
        self.setAdapters(.null);
        self.profile_inputs.append(self.profile_adapter.as(gtk.Widget));
        for ([_][:0]const u8{ "Profile name", "Base URL including /v1", "Model or alias", "API key (optional)", "Connection name" }, 0..) |caption, index| {
            const entry = gtk.Entry.new();
            entry.setPlaceholderText(caption);
            if (index == 3) entry.setVisibility(0);
            self.profile_fields[index] = entry;
        }
        for ([_]usize{ 4, 1, 3 }) |index| self.connection_fields.append(self.profile_fields[index].as(gtk.Widget));
        self.profile_gateway = gtk.CheckButton.newWithLabel("External gateway (otherwise direct)");
        self.remove_key = gtk.CheckButton.newWithLabel("Remove the key for this version");
        self.connection_fields.append(self.profile_gateway.as(gtk.Widget));
        self.connection_fields.append(self.remove_key.as(gtk.Widget));
        button(form, "Check models", profileTest, self);
        self.save_connection = gtk.Button.newWithLabel("Save connection");
        _ = gtk.Button.signals.clicked.connect(self.save_connection, *Panel, connectionSave, self, .{});
        self.connection_fields.append(self.save_connection.as(gtk.Widget));
        form.append(self.profile_inputs.as(gtk.Widget));
        for ([_]usize{ 0, 2 }) |index| self.profile_inputs.append(self.profile_fields[index].as(gtk.Widget));
        self.profile_wav = gtk.CheckButton.newWithLabel("Upload WAV instead of WebM (ASR)");
        self.profile_inputs.append(self.profile_wav.as(gtk.Widget));
        button(self.profile_inputs, "Save profile", profileSave, self);
        button(form, "Cancel", profileCancel, self);
        services.append(self.profile_result.as(gtk.Widget));
        self.resetProfile();
        transcription.append(self.transcription_mode.as(gtk.Widget));
        output.append(self.output_mode.as(gtk.Widget));
        transcription.append(self.context.as(gtk.Widget));
        transcription.append(self.reference_hint.as(gtk.Widget));

        language.append(label("Write one preferred spelling per line. Separate other spellings with a vertical bar (|).").as(gtk.Widget));
        const glossary_scroll = gtk.ScrolledWindow.new();
        glossary_scroll.setMinContentHeight(100); glossary_scroll.setMaxContentHeight(180);
        glossary_scroll.setPolicy(.never, .automatic); self.glossary.setWrapMode(.word_char);
        glossary_scroll.setChild(self.glossary.as(gtk.Widget)); language.append(glossary_scroll.as(gtk.Widget));
        language.append(label("Polar Station | polarstation | 波拉站").as(gtk.Widget));
        const actions = gtk.Box.new(.horizontal, 8);
        language.append(actions.as(gtk.Widget));
        button(actions, "Apply", saveField(.glossary), self);
        button(actions, "Discard", discardTerminology, self);
        const enabled=gtk.CheckButton.newWithLabel("Learn corrections after successful Send");self.learning_enabled=enabled;
        _=gtk.CheckButton.signals.toggled.connect(enabled,*Panel,learningEnabled,self,.{});learning_box.append(enabled.as(gtk.Widget));
        learning_box.append(label("Learns from edits to Dictate drafts after a successful Send in Polar Station.").as(gtk.Widget));
        const rows=gtk.Box.new(.vertical,8);self.learning_rows=rows;
        const rules_scroll=gtk.ScrolledWindow.new();rules_scroll.setMaxContentHeight(160);rules_scroll.setPropagateNaturalHeight(1);rules_scroll.setChild(rows.as(gtk.Widget));learning_box.append(rules_scroll.as(gtk.Widget));
        button(learning_box,"Refresh learned rules",learningRefresh,self);button(learning_box,"Clear learned rules",learningClear,self);

        button(transcription, "Apply", saveField(.context), self);
        output.append(label("Applies to the next recording. Hold the microphone button to choose an output.").as(gtk.Widget));
        const test_row = gtk.Box.new(.vertical, 8);
        service_setup.append(test_row.as(gtk.Widget));
        button(test_row, "Test mic", localTest, self);
        test_row.append(label("Up to 10 seconds. Audio stays on this computer.").as(gtk.Widget));
        button(test_row, "Transcription test", transcriptionTest, self);
        button(test_row, "Stop test", stopTest, self);
        service_setup.append(self.meter.as(gtk.Widget));
        service_setup.append(self.playback_controls.as(gtk.Widget));
        button(service_setup, "Stop playback", stopPlayback, self);
        self.test_editor.setWrapMode(.word_char);
        self.test_editor.as(gtk.Widget).setSizeRequest(-1, 100);
        service_setup.append(self.test_editor.as(gtk.Widget));
        button(service_setup, "Copy test text", copyTest, self);
        service_setup.append(label("Test text stays here. Test recordings are marked Test and can be recovered below.").as(gtk.Widget));
        retention.append(label("History and storage · retention starts when a result is inserted, copied or explicitly accepted.").as(gtk.Widget));
        retention.append(self.retention_enabled.as(gtk.Widget));
        retention.append(label("Keep completed records for days").as(gtk.Widget));retention.append(self.retention_days.as(gtk.Widget));
        button(retention,"Apply",saveRetention,self);
        button(retention,"Clean up by rules…",previewCleanup,self);
        retention.append(label("Pending, unresolved, uncertain and pinned records are kept. Eligible audio and history text are deleted together.").as(gtk.Widget));
        retention.append(self.import_issues.as(gtk.Widget));
        retention.append(self.usage.as(gtk.Widget));
        retention.append(self.next_cleanup.as(gtk.Widget));
        service_setup.append(label("Diagnostics: built-in Opus/WebM encoder · 1-second durable saves · long-form transcription segments · no shell PATH dependencies.").as(gtk.Widget));
        button(service_setup, "Copy diagnostics", copyDiagnostics, self);
        inline for(.{self.context,self.retention_enabled,enabled}) |control| @import("form_controls.zig").wrapCheck(control);
        self.thread = try std.Thread.spawn(.{}, worker, .{self});
        self.reload();
        self.enumerateDevices();
        return self;
    }
    fn setAdapters(self: *Panel, allowed: Value) void {
        const names = gtk.StringList.new(null);
        defer names.unref();
        self.adapter_count = 0;
        self.service_from_choice = allowed == .array;
        inline for (.{ "audio_transcriptions", "responses", "chat_completions" },
            .{ "Audio Transcriptions", "Responses", "Chat Completions" }) |id, title| {
            var include = allowed != .array;
            if (allowed == .array) for (allowed.array.items) |item| {
                if (item == .string and eq(item.string, id)) include = true;
            };
            if (include) {
                self.adapter_ids[self.adapter_count] = id;
                self.adapter_count += 1;
                names.append(title);
            }
        }
        self.profile_adapter.setModel(names.as(gio.ListModel));
    }
    fn adapterIndex(self: *Panel, adapter: []const u8) ?u32 {
        for (self.adapter_ids[0..self.adapter_count], 0..) |id, index| {
            if (eq(id, adapter)) return @intCast(index);
        }
        return null;
    }
    pub fn selectSection(self: *Panel, name: []const u8, adapters: Value) void {
        const key = a.dupeSentinel(u8, name, 0) catch return;
        defer a.free(key);
        self.setAdapters(adapters);
        self.resetProfile();
        self.sections.setVisibleChildName(key);
        if (eq(name,"transcription") or eq(name,"text_processing") or eq(name,"ai_services")) self.loadServices();
        self.root_status.as(gtk.Widget).setVisible(0);
        if (eq(name, "retention")) {
            self.send(.{ .op = "usage" });
            self.send(.{ .op = "cleanup_preview" });
            self.send(.{ .op = "import_issues", .offset = 0, .limit = 25 });
        }
    }

    pub fn bindSummary(self: *Panel, key: []const u8, target: *gtk.Label) void {
        const entry = self.summaries.getOrPut(a, key) catch return;
        if (!entry.found_existing) {
            entry.key_ptr.* = a.dupe(u8, key) catch { _ = self.summaries.remove(key); return; };
            entry.value_ptr.* = label("");
            _ = entry.value_ptr.*.as(gobject.Object).refSink();
        }
        if (!entry.found_existing) self.refreshSummaries();
        _ = entry.value_ptr.*.as(gobject.Object).bindProperty("label", target.as(gobject.Object), "label", .{ .sync_create = true });
    }

    pub fn refreshSummaries(self: *Panel) void {
        if (self.summaries.count() == 0) return;
        const config = if (self.config) |v| field(v.value, "payload") else Value.null;
        const binding = @import("main.zig").voiceShortcutBinding();
        const preferences = if (self.learning) |v| field(field(v.value,"payload"),"preferences") else Value.null;
        const name = self.device_names.getString(self.devices.getSelected());
        const input: ?[]const u8 = if (self.input_available) |available| (if (available) "available" else "missing") else null;
        const facts = .{
            .host = @import("main.zig").voiceHostStatus(),
            .voice = .{ .microphone = "not_required", .input_device = input,
                .input_name = if (name) |n| @as(?[]const u8,std.mem.span(n)) else null,
                .external_input_permission = @import("main.zig").voiceExternalAccess(),
                .direct_asr = self.direct_asr, .account_signed_in = self.account_connected, .service_available = self.service_available,
                .setup_trial_verified = self.setup_trial_verified },
            .output = field(config,"output_mode"), .transcription = field(config,"transcription_mode"),
            .shortcut = binding, .retention = field(config,"retention"),
            .learning = if (preferences == .object) @as(?bool,!boolean(preferences,"disabled")) else null,
        };
        const raw = std.json.Stringify.valueAlloc(a, facts, .{}) catch return;
        defer a.free(raw);
        const result = c.polar_station_voice_menu_values(raw.ptr, raw.len) orelse return;
        defer c.polar_station_desktop_string_free(result);
        const parsed = std.json.parseFromSlice(Value, a, std.mem.span(result), .{}) catch return;
        defer parsed.deinit();
        var items = self.summaries.iterator();
        while (items.next()) |item| {
            const value = string(parsed.value,item.key_ptr.*);
            if (!eq(std.mem.span(item.value_ptr.*.getText()), value)) setText(item.value_ptr.*, value);
        }
    }

    fn preferencePage(stack: *gtk.Stack, name: [:0]const u8) *gtk.Box {
        const page = gtk.Box.new(.vertical, 10);
        _ = stack.addNamed(page.as(gtk.Widget), name);
        return page;
    }

    fn copyDiagnostics(_: *gtk.Button, self: *Panel) callconv(.c) void {
        const config = if (self.config) |value| field(value.value, "payload") else .null;
        const text = std.fmt.allocPrint(a, "Polar Station Voice\nEncoder: built-in Opus/WebM\nMaximum: 600s; durable blocks: 1s\nCleanup: {s}; context: {s}\nAudio device: {s}\nAccount/audio/transcript are excluded.", .{ if (boolean(config, "cleanup")) "enabled" else "disabled", if (boolean(config, "context")) "enabled" else "disabled", if (string(config, "microphone").len == 0) "system default" else "fixed input" }) catch return;
        defer a.free(text);
        copyText(text);
        self.setStatus("Diagnostics copied without account details, audio or text");
    }
    fn button(box: *gtk.Box, title: [:0]const u8, comptime f: anytype, self: *Panel) void {
        const b = gtk.Button.newWithLabel(title);
        wrapCaption(b.getChild());
        _ = gtk.Button.signals.clicked.connect(b, *Panel, f, self, .{});
        box.append(b.as(gtk.Widget));
    }
    pub fn destroy(self: *Panel) void {
        if (self.account_error) |old| a.free(old);
        self.stopped = true;self.closeDialogs();
        if(self.learning) |*value| value.deinit();
        self.cancelTests();
        if (self.listing) |audio| c.polar_station_dictate_audio_free(audio);
        self.incoming.push(self);
        if (self.thread) |t| t.join();
        while (glib.Source.removeByUserData(self) != 0) {}
        while (self.outgoing.tryPop()) |raw| freeJob(@ptrCast(@alignCast(raw)));
        self.incoming.unref();
        self.outgoing.unref();
        c.polar_station_dictate_speech_free(self.speech);
        if(self.cleanup_preview)|*v|v.deinit();
        if (self.catalog) |*v| v.deinit();
        if (self.config) |*v| v.deinit();
        if (self.test_id) |v| a.free(v);
        for (self.device_ids.items) |v| a.free(v);
        self.device_ids.deinit(a);
        if (self.local_pcm.items.len > 0) @memset(self.local_pcm.items, 0);
        self.local_pcm.deinit(a);
        var summaries = self.summaries.iterator();
        while (summaries.next()) |item| {
            a.free(item.key_ptr.*);
            item.value_ptr.*.as(gobject.Object).unref();
        }
        self.summaries.deinit(a);
        self.edit_lease.deinit();
        self.device_names.unref();
        for ([_]*gtk.Box{ self.account_setup, self.microphone_setup, self.service_setup }) |section|
            section.as(gobject.Object).unref();
        a.destroy(self);
    }
    pub fn readAccount(self: *Panel) void { self.send(.{ .op = "voice_status" }); }
    pub fn recheckAccount(self: *Panel) void {
        if (self.checking_account) return;
        self.checking_account = true;
        self.send(.{ .op = "voice_refresh" });
        if (self.observations_changed) |changed| changed(self.callback_context);
    }
    pub fn attachTextEditor(self: *Panel, editor: *@import("settings_text_editor.zig").Panel) void {
        if (self.prompt_editor != null) return;
        self.prompt_editor = editor;
        editor.transport_context = self;
        editor.transport = promptRequest;
        self.instructions.append(editor.root.as(gtk.Widget));
    }
    fn promptRequest(context: ?*anyopaque, settings_value: ?Value) void {
        const self: *Panel = @ptrCast(@alignCast(context orelse return));
        if (settings_value) |value| self.sendTagged(.{ .op="voice_settings_update", .settings=value }, .save)
        else self.sendTagged(.{ .op="voice_settings" }, .read);
    }
    fn send(self: *Panel, value: anytype) void { self.sendTagged(value, .none); }
    fn sendTagged(self: *Panel, value: anytype, prompt: PromptJob) void {
        const request = std.json.Stringify.valueAlloc(a, value, .{}) catch return;
        const job = a.create(Job) catch {
            a.free(request);
            return;
        };
        job.* = .{ .request = request, .prompt = prompt, .playback_generation = self.playback_generation };
        self.incoming.push(job);
    }
    fn updateEditControls(self:*Panel) void {
        const title=a.dupeSentinel(u8,self.edit_lease.rebaseLabel(), 0) catch return;defer a.free(title);
        self.rebase.setLabel(title);
        wrapCaption(self.rebase.getChild());
        self.rebase.as(gtk.Widget).setVisible(@intFromBool(self.edit_lease.canRebase()));
    }
    fn rebaseClicked(_: *gtk.Button,self:*Panel) callconv(.c) void {self.edit_lease.rebase();self.reload();}
    fn glossaryChanged(_: *gtk.TextBuffer,self:*Panel) callconv(.c) void {if(!self.rendering_settings) self.edit_lease.edit(.voice_terms);}
    fn voiceToggled(_: *gtk.CheckButton,self:*Panel) callconv(.c) void {if(!self.rendering_settings) self.edit_lease.edit(.voice_context);}
    fn deviceChanged(_: *gtk.DropDown,_:*gobject.ParamSpec,self:*Panel) callconv(.c) void {if(!self.rendering_settings) self.edit_lease.edit(.voice);}
    fn retentionToggled(_: *gtk.CheckButton,self:*Panel) callconv(.c) void {if(!self.rendering_settings) self.edit_lease.edit(.voice_retention);}
    fn retentionChanged(_: *gtk.Editable,self:*Panel) callconv(.c) void {if(!self.rendering_settings) self.edit_lease.edit(.voice_retention);}
    fn sendEdited(self:*Panel,section:@import("settings_edit.zig").Section,value:anytype) void {
        var arena=std.heap.ArenaAllocator.init(a);defer arena.deinit();
        const id=std.fmt.allocPrint(arena.allocator(),"voice-edit-{x}",.{@import("station_random.zig").int(u128)}) catch return;
        const revision=self.edit_lease.begin(section,id) orelse return;
        var queued=false;defer if(!queued) self.edit_lease.failed(id);
        const bytes=std.json.Stringify.valueAlloc(arena.allocator(),value,.{}) catch return;
        var parsed=std.json.parseFromSlice(Value,arena.allocator(),bytes,.{.allocate=.alloc_always}) catch return;
        const settings_value=parsed.value.object.getPtr("settings") orelse return;
        settings_value.object.put(arena.allocator(), "revision",.{.integer=std.math.cast(i64,revision) orelse return}) catch return;
        const request=std.json.Stringify.valueAlloc(a,parsed.value,.{}) catch return;
        const owned_id=a.dupe(u8,id) catch {a.free(request);return;};
        const job=a.create(Job) catch {a.free(request);a.free(owned_id);return;};
        job.*=.{.request=request,.edit_id=owned_id,.edit_section=section,.playback_generation=self.playback_generation};
        queued=true;self.incoming.push(job);
    }
    fn renderLearning(self:*Panel,payload:Value) void {
        self.learning_updating=true;defer self.learning_updating=false;
        const preferences=field(payload,"preferences");
        if(self.learning_enabled) |enabled| enabled.setActive(@intFromBool(!boolean(preferences,"disabled")));
        const rows=self.learning_rows orelse return;
        while(rows.as(gtk.Widget).getFirstChild()) |child| rows.remove(child);
        const rules=field(preferences,"rules");if(rules!=.array)return;
        for(rules.array.items,0..) |rule,index| {
            const replacement=field(rule,"replacement");
            const text=std.fmt.allocPrint(a,"{s} → {s} · {s}",.{string(replacement,"from"),string(replacement,"to"),string(rule,"reason")}) catch continue;defer a.free(text);
            const row=gtk.Box.new(.vertical,8);const title=label("");setText(title,text);title.as(gtk.Widget).setHexpand(1);row.append(title.as(gtk.Widget));
            if(boolean(rule,"retired")){row.append(label("Retired").as(gtk.Widget));}
            else {const disable=gtk.Button.newWithLabel("Disable");disable.as(gobject.Object).setData("rule-index",@ptrFromInt(index+1));_=gtk.Button.signals.clicked.connect(disable,*Panel,learningRetire,self,.{});row.append(disable.as(gtk.Widget));}
            rows.append(row.as(gtk.Widget));
        }
    }
    fn learningUpdate(self:*Panel,retire:?usize,clear:bool) void {
        const state=if(self.learning) |value| field(value.value,"payload") else return;
        const enabled=self.learning_enabled orelse return;
        self.send(.{.op="refine_learning_update",.revision=number(field(state,"preferences"),"revision"),.enabled=enabled.getActive()!=0,.retire=retire,.clear=clear});
    }
    fn learningEnabled(_: *gtk.CheckButton,self:*Panel) callconv(.c) void {if(!self.learning_updating) self.learningUpdate(null,false);}
    fn learningRefresh(_: *gtk.Button,self:*Panel) callconv(.c) void {self.send(.{.op="refine_learning"});}
    fn learningClear(_: *gtk.Button,self:*Panel) callconv(.c) void {self.learningUpdate(null,true);}
    fn learningRetire(button_:*gtk.Button,self:*Panel) callconv(.c) void {const index=button_.as(gobject.Object).getData("rule-index") orelse return;self.learningUpdate(@intFromPtr(index)-1,false);}

    pub fn loadServices(self: *Panel) void {
        self.send(.{ .op = "ai_services" });
    }
    fn manageServices(_: *gtk.Button, _: *Panel) callconv(.c) void {
        @import("main.zig").openAiServices();
    }
    fn profileCancel(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.resetProfile();
    }
    fn resetProfile(self: *Panel) void {
        self.service_generation +%= 1;
        for (self.profile_fields) |entry| entry.as(gtk.Editable).setText("");
        self.profile_gateway.setActive(0);
        self.profile_adapter.setSelected(0);
        self.profile_wav.setActive(0);
        self.profile_result.setText("");
        self.service_editor.setExpanded(0);
        self.service_target.setText("Save without changing any assignments");
        self.service_target.as(gtk.Widget).setName("");
        self.profile_inputs.as(gtk.Widget).setName("");
        self.connection_fields.as(gtk.Widget).setVisible(1);
        self.profile_inputs.as(gtk.Widget).setVisible(1);
        self.remove_key.setActive(0);
        self.remove_key.as(gtk.Widget).setVisible(0);
    }
    fn profileTest(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.submitProfile("ai_models");
    }
    fn profileSave(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.submitProfile("ai_profile_save");
    }
    fn connectionSave(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.submitProfile("ai_connection_save");
    }
    fn submitProfile(self: *Panel, op: []const u8) void {
        const index = self.profile_adapter.getSelected();
        if (index >= self.adapter_count) return;
        const adapter = self.adapter_ids[index];
        var values: [5][]const u8 = undefined;
        for (self.profile_fields, 0..) |entry, i| values[i] = std.mem.span(entry.as(gtk.Editable).getText());
        const connection = std.mem.span(self.service_target.as(gtk.Widget).getName());
        const previous = std.mem.span(self.profile_inputs.as(gtk.Widget).getName());
        self.send(.{ .op = op, .revision = self.profile_revision, .generation = self.service_generation,
            .connection = if (eq(op,"ai_models") and values[1].len > 0) @as([]const u8,"") else connection,
            .previous = previous, .connection_name = values[4],
            .destination = @as([]const u8, if (self.profile_gateway.getActive()!=0) "gateway" else "direct"),
            .remove_key = self.remove_key.getActive()!=0, .adapter = adapter, .name = values[0],
            .base_url = values[1], .model = values[2], .api_key = values[3],
            .format = @as([]const u8, if (self.profile_wav.getActive()!=0) "wav" else "webm") });
    }
    fn fill(entry: *gtk.Entry, value: []const u8) void {
        const z = a.dupeSentinel(u8, value, 0) catch return;
        defer a.free(z);
        entry.as(gtk.Editable).setText(z);
    }
    fn serviceAction(comptime op: []const u8) *const fn(*gtk.Button,*Panel) callconv(.c) void {
        return struct {
            fn pick(control: *gtk.Button, self: *Panel) callconv(.c) void {
                const key = std.mem.span(control.as(gtk.Widget).getName());
                if (eq(op,"summary")) {
                    if (self.summary_entry) |entry| fill(entry,key);
                } else if (eq(op,"editing") or eq(op,"asr")) {
                    self.send(.{ .op="ai_select", .revision=self.profile_revision, .kind=op, .name=key });
                } else if (eq(op,"ai_disable_connection") or eq(op,"ai_disable_profile")) {
                    self.send(.{ .op=op, .revision=self.profile_revision, .connection=key, .name=key });
                } else {
                    const data = if (self.catalog) |v| field(v.value,"payload") else return;
                    const profile = eq(op,"edit_profile");
                    const rows = field(data, if (profile) "choices" else "connections");
                    if (rows != .array) return;
                    for (rows.array.items) |row| {
                        if (!eq(string(row, if (profile) "name" else "id"), key)) continue;
                        self.resetProfile();
                        const connection = if (profile) string(row,"connection") else key;
                        const z = a.dupeSentinel(u8,connection,0) catch return;
                        defer a.free(z);
                        self.service_target.as(gtk.Widget).setName(z);
                        setText(self.service_target,string(row,"impact"));
                        const edit = eq(op,"edit_connection");
                        self.connection_fields.as(gtk.Widget).setVisible(@intFromBool(edit));
                        self.profile_inputs.as(gtk.Widget).setVisible(@intFromBool(!edit));
                        if (edit) {
                            fill(self.profile_fields[4],string(row,"name"));
                            fill(self.profile_fields[1],string(row,"base_url"));
                            self.profile_gateway.setActive(@intFromBool(eq(string(row,"destination"),"gateway")));
                            self.remove_key.as(gtk.Widget).setVisible(@intFromBool(boolean(row,"has_key")));
                        } else if (profile) {
                            self.profile_inputs.as(gtk.Widget).setName(key);
                            fill(self.profile_fields[0],string(row,"title"));
                            fill(self.profile_fields[2],string(row,"model"));
                            const api = string(row,"adapter");
                            self.profile_adapter.setSelected(self.adapterIndex(api) orelse return);
                            self.profile_wav.setActive(@intFromBool(eq(string(row,"format"),"wav")));
                        }
                        self.service_editor.setExpanded(1);
                        return;
                    }
                }
            }
        }.pick;
    }
    fn action(self: *Panel, box: *gtk.Box, title: []const u8, key: []const u8, comptime op: []const u8) void {
        const z = a.dupeSentinel(u8,key,0) catch return;
        defer a.free(z);
        const caption = a.dupeSentinel(u8,title,0) catch return;
        defer a.free(caption);
        const item = gtk.Button.newWithLabel(caption);
        item.as(gtk.Widget).setName(z);
        wrapCaption(item.getChild());
        _ = gtk.Button.signals.clicked.connect(item,*Panel,serviceAction(op),self,.{});
        box.append(item.as(gtk.Widget));
    }
    fn details(box: *gtk.Box, row: Value, selected: bool, hint: []const u8) ?*gtk.Box {
        const title = std.fmt.allocPrintSentinel(a,"{s}{s}{s}",.{
            if (selected) @as([]const u8,"✓ ") else "",string(row,"label"),
            if (boolean(row,"enabled")) @as([]const u8,"") else " (disabled)"},0) catch return null;
        defer a.free(title);
        const disclosure = gtk.Expander.new(null);
        const caption = label(title);
        disclosure.setLabelWidget(caption.as(gtk.Widget));
        const body = gtk.Box.new(.vertical,4);
        disclosure.setChild(body.as(gtk.Widget));
        box.append(disclosure.as(gtk.Widget));
        const info = label("");
        setText(info,string(row,hint));
        body.append(info.as(gtk.Widget));
        return body;
    }
    pub fn summaryChanged(_: *gtk.Editable, self: *Panel) callconv(.c) void {
        self.refreshSelectedSummary();
    }
    fn refreshSelectedSummary(self: *Panel) void {
        const target = self.summary_label orelse return;
        const entry = self.summary_entry orelse return;
        const model = std.mem.span(entry.as(gtk.Editable).getText());
        if (model.len == 0) return target.setText("No text profile selected");
        const data = if (self.catalog) |v| field(v.value,"payload") else return target.setText("Loading profiles…");
        const choices = field(data,"choices");
        if (choices == .array) for (choices.array.items) |row| {
            if (!eq(model,string(row,"summary_model"))) continue;
            const text = std.fmt.allocPrintSentinel(a,"{s}{s}",.{if (boolean(row,"enabled")) @as([]const u8,"✓ ") else "Disabled · ", string(row,"label")},0) catch return;
            defer a.free(text);
            return target.setText(text);
        };
        target.setText("Selected profile unavailable");
    }
    fn renderProfiles(self: *Panel, payload: Value) void {
        self.refreshSelectedSummary();
        if (number(payload,"revision") < self.profile_revision) return;
        self.profile_revision=number(payload,"revision");
        const choices=field(payload,"choices");
        if (choices != .array) return;
        setText(self.profile_hint,string(payload,"hint"));
        for ([_]?*gtk.Box{ self.profile_rows,self.editing_rows,self.service_rows,self.summary_rows }) |maybe| {
            const box = maybe orelse continue;
            while (box.as(gtk.Widget).getFirstChild()) |child| box.remove(child);
        }
        self.service_rows.append(label("Connections").as(gtk.Widget));
        const connections = field(payload,"connections");
        if (connections == .array) for (connections.array.items) |row| {
            const body = details(self.service_rows,row,false,"impact") orelse continue;
            if (!boolean(row,"enabled")) continue;
            const key = string(row,"id");
            self.action(body,"Add profile",key,"reuse");
            self.action(body,"Edit as new version",key,"edit_connection");
            self.action(body,"Disable connection",key,"ai_disable_connection");
        };
        self.service_rows.append(label("Profiles").as(gtk.Widget));
        inline for (.{ "asr", "editing" }) |kind| {
            const box = if (comptime eq(kind,"asr")) self.profile_rows else self.editing_rows;
            var found = false;
            for (choices.array.items) |choice| {
                if (!eq(string(choice,"kind"),kind)) continue;
                const key=string(choice,"name");
                const selected=eq(key,string(payload,kind));
                found = found or selected;
                const body=details(box,choice,selected,"confirmation") orelse continue;
                const active=boolean(choice,"enabled");
                if (active and !selected) self.action(body,"Use for this purpose",key,kind);
                if (key.len==0) continue;
                if (comptime eq(kind,"editing")) {
                    if (active) if (self.summary_rows) |rows| self.action(rows,string(choice,"label"),string(choice,"summary_model"),"summary");
                }
                if (self.adapterIndex(string(choice,"adapter")) == null) continue;
                const managed=details(self.service_rows,choice,false,"impact") orelse continue;
                if (!active) continue;
                self.action(managed,"Edit as new version",key,"edit_profile");
                self.action(managed,"Disable profile",key,"ai_disable_profile");
            }
            if (!found) box.append(label("Selected profile unavailable").as(gtk.Widget));
        }
        if (self.summary_rows) |rows| {
            self.action(rows,"Clear selection","","summary");
            button(rows,"AI services",manageServices,self);
        }
        self.direct_asr = string(payload,"asr").len>0;
        self.transcription_mode.as(gtk.Widget).setSensitive(@intFromBool(!self.direct_asr));
    }
    fn reload(self: *Panel) void {
        self.loadServices();
        self.send(.{ .op = "transcription_modes" });
        self.send(.{ .op = "shortcut_modes" });
        self.send(.{ .op = "voice_status" });

        self.send(.{ .op = "voice_settings" });

        self.send(.{.op="voice_output_modes"});
        self.send(.{.op="refine_learning"});
    }
    fn worker(self: *Panel) void {
        while (true) {
            const raw = self.incoming.pop();
            if (raw == @as(*anyopaque, @ptrCast(self))) return;
            const job: *Job = @ptrCast(@alignCast(raw));
            job.result = if (job.local_pcm) |pcm| c.polar_station_dictate_local_wav(self.speech, pcm.ptr, pcm.len) else if (job.transcribe) c.polar_station_dictate_speech_transcribe(self.speech, job.request.ptr, job.request.len, null, 0) else c.polar_station_dictate_service_request(self.speech, job.request.ptr, job.request.len);
            self.outgoing.push(job);
            _ = glib.idleAdd(receive, self);
        }
    }
    fn observeFailure(self: *Panel, bytes: []const u8, reason: []const u8) void {
        const parsed = std.json.parseFromSlice(Value, a, bytes, .{}) catch return;
        defer parsed.deinit();
        const op = string(parsed.value, "op");
        if (eq(op, "voice_status") or eq(op, "voice_refresh")) {
            if (eq(op, "voice_refresh")) {
                self.checking_account = false;
                if (self.account_error) |old| a.free(old);
                self.account_error = a.dupe(u8, reason) catch null;
            } else self.service_available = false;
            if (self.observations_changed) |changed| changed(self.callback_context);
        }
    }
    fn freeJob(job: *Job) void {
        @memset(job.request, 0);
        a.free(job.request);
        if(job.edit_id) |id| a.free(id);
        if (job.local_pcm) |pcm| {
            @memset(pcm, 0);
            a.free(pcm);
        }
        if (job.result != null) c.polar_station_desktop_string_free(job.result);
        a.destroy(job);
    }
    fn receive(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Panel = @ptrCast(@alignCast(data orelse return 0));
        while (self.outgoing.tryPop()) |raw| {
            const job: *Job = @ptrCast(@alignCast(raw));
            defer freeJob(job);
            if (job.result == null) {
                if(job.edit_id) |id| self.edit_lease.failed(id);
                if (job.prompt != .none) if (self.prompt_editor) |editor| editor.failed(job.prompt == .save, "Voice client returned no result");
                if (std.mem.indexOf(u8,job.request,"ai_") != null) {
                    setText(self.profile_result,"Voice client returned no result");
                    if (std.mem.indexOf(u8,job.request,"ai_services") == null) self.loadServices();
                }
                self.observeFailure(job.request, "Voice client returned no result");
                self.setStatus("Voice client returned no result");
                continue;
            }
            var response = std.json.parseFromSlice(Value, a, std.mem.span(job.result), .{ .allocate = .alloc_always }) catch {
                if (std.mem.indexOf(u8,job.request,"ai_") != null) {
                    setText(self.profile_result,"Voice client returned invalid JSON");
                    if (std.mem.indexOf(u8,job.request,"ai_services") == null) self.loadServices();
                }
                self.observeFailure(job.request, "Voice client returned invalid JSON");
                if(job.edit_id) |id| self.edit_lease.failed(id);
                if (job.prompt != .none) if (self.prompt_editor) |editor| editor.failed(job.prompt == .save, "Voice client returned invalid JSON");
                continue;
            };
            defer response.deinit();
            if(job.edit_id) |id| {
                const revision=field(field(response.value,"payload"),"revision");
                const accepted=boolean(response.value,"ok") and revision==.integer and revision.integer>=0;
                self.edit_lease.completed(id,accepted,if(accepted) @intCast(revision.integer) else null);
            }
            if (job.prompt != .none) {
                if (boolean(response.value,"ok")) {
                    const payload = field(response.value,"payload");
                    if (self.config) |*config| config.deinit();
                    self.config=std.json.parseFromSlice(Value,a,std.mem.span(job.result),.{.allocate=.alloc_always}) catch null;
                    self.profile_revision=@max(self.profile_revision,number(payload,"revision"));
                    if(number(payload,"revision")>=0) self.edit_lease.observe(@intCast(number(payload,"revision")));
                    if(job.prompt == .save) if(self.callback) |cb| cb(self.callback_context,false);
                }
                if (self.prompt_editor) |editor| editor.receive(job.prompt == .save, response.value);
                continue;
            }
            if (job.transcribe) {
                const pending = self.pending_test orelse continue;
                if (!eq(pending, job.request)) continue;
                a.free(pending);
                self.pending_test = null;
            }
            if (!boolean(response.value, "ok")) {
                if (std.mem.indexOf(u8,job.request,"ai_") != null) {
                    setText(self.profile_result,string(response.value,"error"));
                    if (std.mem.indexOf(u8,job.request,"ai_services") == null) self.loadServices();
                }
                self.observeFailure(job.request, string(response.value, "error"));
                self.setStatus(string(response.value, "error"));
                if(self.mode_saving and std.mem.indexOf(u8,job.request,"voice_transcription_mode_update") != null) {
                    self.mode_saving=false;self.transcription_mode.as(gtk.Widget).setSensitive(1);
                    if(self.config) |config| self.showChoices(self.transcription_mode, string(field(config.value,"payload"),"transcription_mode"));
                }
                continue;
            }
            defer self.refreshSummaries();
            const payload = field(response.value, "payload");
            if (job.transcribe) {
                const input = field(response.value, "input");
                const text = string(input, "text");
                if (text.len > 0) {
                    setEditorText(self.test_editor, text);
                    self.setStatus("Transcription passed. Test text was not inserted elsewhere.");
                    self.send(.{ .op = "get", .id = job.request });
                } else self.setStatus(string(input, "error"));
                continue;
            }
            if (job.local_pcm != null) {
                if (job.playback_generation != self.playback_generation) continue;
                self.openPath(string(payload, "path"));
                continue;
            }
            var request = std.json.parseFromSlice(Value, a, job.request, .{}) catch continue;
            defer request.deinit();
            const op = string(request.value, "op");
            if (eq(op,"ai_models")) {
                if (number(request.value,"generation") != self.service_generation) continue;
                setText(self.profile_result,string(payload,"message"));
            } else if (std.mem.startsWith(u8,op,"ai_")) {
                if ((eq(op,"ai_profile_save") or eq(op,"ai_connection_save")) and
                    number(request.value,"generation") != self.service_generation) continue;
                if (number(payload,"revision") < self.profile_revision) continue;
                if (self.catalog) |*old| old.deinit();
                self.catalog = std.json.parseFromSlice(Value,a,std.mem.span(job.result),.{.allocate=.alloc_always}) catch null;
                self.renderProfiles(payload);
                if (!eq(op,"ai_services")) {
                    self.resetProfile();
                    self.send(.{.op="voice_settings"});
                    self.send(.{.op="voice_status"});
                    if (eq(op,"ai_profile_save") and self.service_from_choice) {
                        @import("main.zig").aiProfileSaved(self.service_editor.as(gtk.Widget), string(request.value,"adapter"));
                    }
                }
            } else if (eq(op, "voice_login")) {
                const url = a.dupeSentinel(u8, string(payload, "authorization_url"), 0) catch continue;
                defer a.free(url);
                _ = gio.AppInfo.launchDefaultForUri(url, null, null);
                self.setStatus("Complete browser sign-in, then Recheck.");
            } else if (eq(op, "shortcut_modes")) {
                const choices = field(payload, "choices");
                if (choices == .array and choices.array.items.len > 0) {
                    setText(self.shortcut_mode, string(choices.array.items[0], "label"));
                }
            } else if (eq(op, "transcription_modes")) {
                const choices = field(payload, "choices");
                if (choices == .array and choices.array.items.len > 0) {
                    const choice=choices.array.items[0];
                    const title=a.dupeSentinel(u8,string(choice,"context_label"), 0) catch continue;defer a.free(title);
                    self.context.setLabel(title);@import("form_controls.zig").wrapCheck(self.context);
                    setText(self.reference_hint,string(choice,"reference_hint"));
                }
                self.renderChoices(self.transcription_mode, choices, .transcription);
            } else if(eq(op,"import_issues")) {
                while(self.import_issues.as(gtk.Widget).getFirstChild())|child|self.import_issues.remove(child);
                const items=field(payload,"items");if(items==.array and items.array.items.len>0){
                    self.import_issues.append(label("Previous drafts needing review · originals preserved").as(gtk.Widget));
                    for(items.array.items)|item|{const text=a.dupeSentinel(u8,string(item,"text"), 0) catch continue;defer a.free(text);const view=label(text);view.setSelectable(1);self.import_issues.append(view.as(gtk.Widget));}
                }
            } else if(eq(op,"voice_output_modes")) {
                self.renderChoices(self.output_mode, field(payload,"choices"), .output);
            } else if(eq(op,"voice_retention_update")) {self.setStatus("Retention rule saved");self.send(.{.op="voice_settings"});
            } else if(eq(op,"cleanup_preview")) {
                if(self.cleanup_preview)|*old|old.deinit();self.cleanup_preview=std.json.parseFromSlice(Value,a,std.mem.span(job.result),.{.allocate=.alloc_always}) catch null;
                const report=field(payload,"report");
                const date=if(field(report,"next_at_ms")==.integer) glib.DateTime.newFromUnixLocal(@divTrunc(number(report,"next_at_ms"),1000)) else null;defer if(date)|v|v.unref();
                const stamp=if(date)|v|v.format("%Y-%m-%d %H:%M") else null;defer if(stamp)|v|glib.free(v);
                const info=std.fmt.allocPrint(a,"Next eligible cleanup: {s}",.{if(stamp)|v|std.mem.span(v)else "No completed records scheduled"}) catch continue;defer a.free(info);setText(self.next_cleanup,info);
                if(self.cleanup_requested){self.cleanup_requested=false;self.cleanup_confirmation.show(self.parentWindow(),field(payload,"presentation"),self,cleanupAccepted);}
            } else if(eq(op,"cleanup_apply")) {self.setStatus(string(field(payload,"presentation"),"result"));self.reload();
            } else if (eq(op,"refine_learning") or eq(op,"refine_learning_update")) {
                if(self.learning) |*value| value.deinit();
                self.learning=std.json.parseFromSlice(Value,a,std.mem.span(job.result),.{.allocate=.alloc_always}) catch null;
                self.renderLearning(payload);
            } else if (eq(op, "voice_status") or eq(op, "voice_refresh")) {
                if (eq(op, "voice_refresh")) {
                    self.checking_account = false;
                    if (self.account_error) |old| a.free(old);
                    self.account_error = null;
                }
                setText(self.account, if (boolean(payload, "signed_in") and string(payload, "account").len == 0) "Account connected" else if (boolean(payload, "signed_in")) string(payload, "account") else "Sign in for Codex or account editing. Direct APIs use their own settings.");
                setText(self.status,string(payload, "message"));
                self.setup_trial_verified = boolean(payload, "setup_trial_verified");
                self.account_connected = boolean(payload, "signed_in"); self.service_available = true;
                if (self.observations_changed) |changed| changed(self.callback_context);
            } else if (eq(op,"voice_transcription_mode_update")) {
                if(self.config) |*v| v.deinit();
                self.config=std.json.parseFromSlice(Value,a,std.mem.span(job.result),.{.allocate=.alloc_always}) catch null;
                self.profile_revision=@max(self.profile_revision,number(payload,"revision"));
                self.direct_asr=(string(field(payload,"profiles"),"asr").len>0 or field(field(field(payload,"profiles"),"bindings"),"asr")==.object);
                self.edit_lease.observe(@intCast(number(payload,"revision")));
                self.mode_saving=false;self.transcription_mode.as(gtk.Widget).setSensitive(1);self.showChoices(self.transcription_mode, string(payload,"transcription_mode"));
                self.setStatus("Transcription mode saved · applies to the next recording");
                if(self.callback) |cb| cb(self.callback_context,false);
            } else if (eq(op, "voice_settings") or eq(op, "voice_settings_update") or eq(op,"voice_output_mode_update")) {
                if(self.mode_saving) continue;
                if(self.config) |config| if(number(payload,"revision")<number(field(config.value,"payload"),"revision")) continue;
                if (self.config) |*v| v.deinit();
                self.config = std.json.parseFromSlice(Value, a, std.mem.span(job.result), .{ .allocate = .alloc_always }) catch null;
                if (self.prompt_editor) |editor| editor.input(.{ .type="snapshot", .settings=payload });
                self.showChoices(self.transcription_mode, string(payload,"transcription_mode"));
                self.profile_revision=@max(self.profile_revision,number(payload,"revision"));
                self.direct_asr=(string(field(payload,"profiles"),"asr").len>0 or field(field(field(payload,"profiles"),"bindings"),"asr")==.object);
                self.edit_lease.observe(@intCast(number(payload,"revision")));
                self.rendering_settings=true;defer self.rendering_settings=false;
                self.showChoices(self.output_mode, string(payload,"output_mode"));
                if(self.edit_lease.replaces(.voice)) {
                    self.selectDevice(string(payload,"microphone"));
                }
                if(self.edit_lease.replaces(.voice_context)) self.context.setActive(@intFromBool(boolean(payload,"context")));
                if(self.edit_lease.replaces(.voice_terms)) setEditorText(self.glossary,string(payload,"glossary"));
                if(self.edit_lease.replaces(.voice_retention)) {
                    const retention=field(payload,"retention");self.retention_enabled.setActive(@intFromBool(boolean(retention,"enabled")));self.retention_days.setValue(@floatFromInt(number(retention,"days")));
                }
                self.updateEditControls();
                if (eq(op, "voice_settings_update") or eq(op,"voice_output_mode_update")) {
                    self.setStatus(if(job.edit_section==.voice_retention) "Retention rule saved" else "Voice settings saved");
                    if (self.callback) |cb| cb(self.callback_context, false);
                }
            } else if (eq(op, "usage")) {
                const value = std.fmt.allocPrint(a, "Saved audio on this computer: {d} bytes · {d} history records", .{ number(field(payload, "usage"), "audio_bytes"), number(field(payload,"usage"),"history_items") }) catch continue;
                defer a.free(value);
                setText(self.usage, value);
            } else if (eq(op, "get")) {
                const record = field(payload, "recording");
                if (boolean(record, "is_test")) {
                    if (string(record, "cleaned").len > 0) {
                        const text = string(record, "cleaned");
                        setEditorText(self.test_editor, text);
                        self.setStatus("Transcription passed · cleanup passed. Test text stays here.");
                    } else if (string(record, "cleanup_error").len > 0) self.setStatus("Transcription passed · cleanup failed; original retained.");
                }
            } else if (eq(op, "export_audio")) {
                if (field(request.value, "path") == .string) {
                    self.setStatus("WAV exported");
                } else if (job.playback_generation == self.playback_generation) {
                    self.openPath(string(payload, "path"));
                    self.playback_id = a.dupe(u8,string(request.value,"id")) catch null;
                }
            } else {
                self.setStatus("Voice operation saved");
                self.send(.{ .op = "usage" });
                const id = string(request.value, "id");
                if (id.len > 0 and !eq(op, "delete")) self.send(.{ .op = "get", .id = id });
            }
        }
        return 0;
    }
    fn stopPlayback(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.stopPlayer();
    }
    pub fn listenToRecording(self: *Panel, id: []const u8) void {
        if (self.playback_id) |playing| if (eq(playing,id)) {
            if (self.player) |player| {
                const stream = player.as(gtk.MediaStream);
                if (stream.getPlaying() != 0) stream.pause() else stream.play();
                return;
            }
        };
        self.stopPlayer();
        self.send(.{ .op = "export_audio", .id = id, .start_sample = @as(u64,0) });
    }
    fn stopPlayer(self: *Panel) void {
        self.playback_generation +%= 1;
        if (self.playback_id) |id| a.free(id);
        self.playback_id = null;
        if (self.player) |player| {
            player.as(gtk.MediaStream).pause();
            self.playback_controls.setMediaStream(null);
            player.unref();
            self.player = null;
        }
    }
    fn playbackError(_: *gobject.Object, _: *gobject.ParamSpec, self: *Panel) callconv(.c) void {
        if (self.player) |player| if (player.as(gtk.MediaStream).getError()) |err| {
            self.setStatus(std.mem.span(err.f_message orelse "Audio playback is unavailable"));
        };
    }
    fn openPath(self: *Panel, path: []const u8) void {
        const p = a.dupeSentinel(u8, path, 0) catch return;
        defer a.free(p);
        self.stopPlayer();
        const player = gtk.MediaFile.newForFilename(p);
        self.player = player;
        _ = gobject.Object.signals.notify.connect(player.as(gobject.Object), *Panel, playbackError, self, .{ .detail = "error" });
        self.playback_controls.setMediaStream(player.as(gtk.MediaStream));
        player.as(gtk.MediaStream).play();
        self.setStatus("Playing saved audio · pause and seek with the playback controls");
    }
    fn parentWindow(self: *Panel) ?*gtk.Window {
        for ([_]*gtk.Box{ self.account_setup, self.microphone_setup, self.service_setup, self.root }) |section| {
            const root = section.as(gtk.Widget).getRoot() orelse continue;
            return gobject.ext.cast(gtk.Window, root);
        }
        return null;
    }
    fn closeDialogs(self: *Panel) void {
        self.cleanup_confirmation.close();
    }
    fn selectDevice(self: *Panel, id: []const u8) void {
        defer self.refreshSummaries();
        for (self.device_ids.items, 0..) |value, i| {
            if (eq(value, id)) {
                self.devices.setSelected(@intCast(i));
                self.input_available = if (id.len == 0) self.actual_device_count > 1 else i < self.actual_device_count;
                if (self.observations_changed) |changed| changed(self.callback_context);
                return;
            }
        }
        if (id.len > 0) {
            self.input_available = false;
            if (self.observations_changed) |changed| changed(self.callback_context);
            const saved = a.dupeSentinel(u8, id, 0) catch return;
            self.device_ids.append(a, saved) catch {
                a.free(saved);
                return;
            };
            self.device_names.append("Configured input (unavailable)");
            self.devices.setSelected(@intCast(self.device_ids.items.len - 1));
        }
    }
    fn enumerateDevices(self: *Panel) void {
        if (self.listing) |old| c.polar_station_dictate_audio_free(old);
        self.listing = c.polar_station_dictate_audio_new(listingEvent, self, 1);
        c.polar_station_dictate_audio_set_devices_callback(self.listing, deviceFound);
        if (!c.polar_station_dictate_audio_start(self.listing)) self.setStatus("Audio service unavailable. Check the microphone connection and reopen Voice settings.");
    }
    fn listingEvent(data: ?*anyopaque, event: c_int) callconv(.c) void {
        const self: *Panel = @ptrCast(@alignCast(data orelse return));
        if (event == c.POLAR_DICTATE_AUDIO_ERROR) self.setStatus(std.mem.span(c.polar_station_dictate_audio_error(self.listing)));
    }
    fn deviceFound(data: ?*anyopaque, id: [*c]const u8, name: [*c]const u8, done: bool) callconv(.c) void {
        const self: *Panel = @ptrCast(@alignCast(data orelse return));
        if (done) {
            self.actual_device_count = self.device_ids.items.len;
            if(self.edit_lease.replaces(.voice)) {
                self.rendering_settings=true;defer self.rendering_settings=false;
                if (self.config) |config| self.selectDevice(string(field(config.value, "payload"), "microphone"));
            }
            return;
        }
        if (id == null) {
            const rendering = self.rendering_settings;
            self.rendering_settings = true;
            defer self.rendering_settings = rendering;
            if (name == null) {
                while (self.device_ids.items.len > 1) {
                    a.free(self.device_ids.pop().?);
                    self.device_names.remove(@intCast(self.device_ids.items.len));
                }
            } else {
                const label_ = std.fmt.allocPrintSentinel(a,"System default · {s}",.{std.mem.span(name)},0) catch return;
                defer a.free(label_);
                const additions = [_:null]?[*:0]const u8{label_.ptr};
                self.device_names.splice(0,1,@ptrCast(&additions));
            }
            return;
        }
        self.device_ids.append(a, a.dupeSentinel(u8, std.mem.span(id), 0) catch return) catch return;
        self.device_names.append(if (name == null) id else name);
    }
    fn refresh(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.recheckAccount();
        self.reload();
    }
    fn signIn(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.send(.{ .op = "voice_login" });
    }
    fn cancelLogin(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.send(.{ .op = "voice_cancel_login" });
    }
    fn shortcut(_: *gtk.Button, self: *Panel) callconv(.c) void {
        if (self.callback) |cb| cb(self.callback_context, true);
    }
    const Mode = enum { output, transcription };
    fn renderChoices(self: *Panel, box: *gtk.Box, choices: Value, comptime mode: Mode) void {
        if (choices != .array) return;
        while (box.as(gtk.Widget).getFirstChild()) |child| box.remove(child);
        var group: ?*gtk.CheckButton = null;
        for (choices.array.items) |choice| {
            const title = a.dupeSentinel(u8, string(choice,"label"),0) catch continue;
            defer a.free(title);
            const id = a.dupeSentinel(u8, string(choice,"mode"),0) catch continue;
            defer a.free(id);
            const control = gtk.CheckButton.newWithLabel(title);
            @import("form_controls.zig").wrapCheck(control);
            control.as(gtk.Widget).setName(id);
            if (group) |first| control.setGroup(first) else group = control;
            box.append(control.as(gtk.Widget));
            const detail = string(choice,"description");
            if (detail.len > 0) {
                const caption = label("");
                setText(caption,detail);
                caption.as(gtk.Widget).addCssClass("dim-label");
                caption.as(gtk.Widget).setMarginStart(24);
                box.append(caption.as(gtk.Widget));
            }
            _ = gtk.CheckButton.signals.toggled.connect(control,*Panel,choiceChanged(mode),self,.{});
        }
        if (self.config) |config| self.showChoices(box, string(field(config.value,"payload"), if (mode == .output) "output_mode" else "transcription_mode"));
    }
    fn showChoices(self: *Panel, box: *gtk.Box, mode: []const u8) void {
        self.updating_mode = true;
        defer self.updating_mode = false;
        var child = box.as(gtk.Widget).getFirstChild();
        while (child) |widget| : (child = widget.getNextSibling()) {
            const control = gobject.ext.cast(gtk.CheckButton,widget) orelse continue;
            if (eq(std.mem.span(widget.getName()),mode)) control.setActive(1);
        }
    }
    fn choiceChanged(comptime mode: Mode) *const fn(*gtk.CheckButton,*Panel) callconv(.c) void {
        return struct {
            fn changed(control: *gtk.CheckButton, self: *Panel) callconv(.c) void {
                if (self.updating_mode or control.getActive() == 0) return;
                const config = if (self.config) |v| field(v.value,"payload") else return;
                const value = std.mem.span(control.as(gtk.Widget).getName());
                if (mode == .output) {
                    if (!eq(value,string(config,"output_mode"))) self.send(.{ .op="voice_output_mode_update", .mode=value });
                } else if (!self.mode_saving and !eq(value,string(config,"transcription_mode"))) {
                    self.mode_saving = true;
                    self.transcription_mode.as(gtk.Widget).setSensitive(0);
                    self.send(.{ .op="voice_transcription_mode_update", .revision=number(config,"revision"), .mode=value });
                }
            }
        }.changed;
    }
    fn saveRetention(_: *gtk.Button,self:*Panel) callconv(.c) void {
        const config=if(self.config) |v| field(v.value,"payload") else return;
        var arena=std.heap.ArenaAllocator.init(a);defer arena.deinit();
        const raw=std.json.Stringify.valueAlloc(arena.allocator(),config,.{}) catch return;
        var parsed=std.json.parseFromSlice(Value,arena.allocator(),raw,.{.allocate=.alloc_always}) catch return;
        const rule=std.json.Stringify.valueAlloc(arena.allocator(),.{.enabled=self.retention_enabled.getActive()!=0,.days=@as(u32,@intFromFloat(self.retention_days.getValue()))},.{}) catch return;
        const retention=std.json.parseFromSlice(Value,arena.allocator(),rule,.{}) catch return;
        parsed.value.object.put(parsed.arena.allocator(), "retention",retention.value) catch return;
        self.sendEdited(.voice_retention,.{.op="voice_settings_update",.settings=parsed.value});
    }
    fn previewCleanup(_: *gtk.Button,self:*Panel) callconv(.c) void {self.cleanup_requested=true;self.send(.{.op="cleanup_preview"});}
    fn cleanupAccepted(context:?*anyopaque) void {const self:*Panel=@ptrCast(@alignCast(context orelse return));const preview=self.cleanup_preview orelse return;self.send(.{.op="cleanup_apply",.confirmation=true,.plan=field(field(preview.value,"payload"),"plan")});}
    fn discardTerminology(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.edit_lease.discard(.voice_terms);
        self.rendering_settings = true;
        defer self.rendering_settings = false;
        if (self.config) |v| setEditorText(self.glossary, string(field(v.value,"payload"),"glossary"));
        self.updateEditControls();
    }

    pub fn discardMicrophone(self: *Panel) void {
        self.edit_lease.discard(.voice);
        self.rendering_settings = true;
        defer self.rendering_settings = false;
        if (self.config) |config| self.selectDevice(string(field(config.value, "payload"), "microphone"));
        self.updateEditControls();
    }
    const Field = enum { glossary, microphone, context };
    fn saveField(comptime which: Field) *const fn(*gtk.Button,*Panel) callconv(.c) void {
        return struct {
            fn clicked(_: *gtk.Button, self: *Panel) callconv(.c) void {
                const config = if (self.config) |v| field(v.value, "payload") else return;
                var arena = std.heap.ArenaAllocator.init(a);
                defer arena.deinit();
                const raw = std.json.Stringify.valueAlloc(arena.allocator(), config, .{}) catch return;
                var parsed = std.json.parseFromSlice(Value, arena.allocator(), raw, .{}) catch return;
                const value: Value = switch (which) {
                    .context => .{ .bool = self.context.getActive() != 0 },
                    .microphone => blk: {
                        const index = self.devices.getSelected();
                        if (index >= self.device_ids.items.len) return;
                        break :blk .{ .string = self.device_ids.items[index] };
                    },
                    .glossary => blk: {
                        const buffer = self.glossary.getBuffer();
                        var start: gtk.TextIter = undefined;
                        var end: gtk.TextIter = undefined;
                        buffer.getBounds(&start, &end);
                        const text = buffer.getText(&start,&end,0);
                        defer glib.free(text);
                        break :blk .{ .string = arena.allocator().dupe(u8,std.mem.span(text)) catch return };
                    },
                };
                parsed.value.object.put(parsed.arena.allocator(), @tagName(which), value) catch return;
                self.sendEdited(switch(which) { .glossary => .voice_terms, .context => .voice_context, .microphone => .voice }, .{ .op="voice_settings_update", .settings=parsed.value });
            }
        }.clicked;
    }
    fn localTest(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.startTest(false);
    }
    fn transcriptionTest(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.startTest(true);
    }
    fn copyText(text: []const u8) void {
        const display = gdk.Display.getDefault() orelse return;
        const value = a.dupeSentinel(u8, text, 0) catch return;
        defer a.free(value);
        display.getClipboard().setText(value);
    }
    fn copyTest(_: *gtk.Button, self: *Panel) callconv(.c) void {
        const buffer = self.test_editor.getBuffer();
        var start: gtk.TextIter = undefined;
        var end: gtk.TextIter = undefined;
        buffer.getBounds(&start, &end);
        const text = buffer.getText(&start, &end, 0);
        defer glib.free(text);
        copyText(std.mem.span(text));
    }
    fn startTest(self: *Panel, upload: bool) void {
        if (self.test_id != null or self.pending_test != null) {
            self.setStatus("Stop the current test first");
            return;
        }
        const id = std.fmt.allocPrint(a, "voice-test-{x}", .{@import("station_random.zig").int(u128)}) catch return;
        self.test_id = id;
        self.test_upload = upload;
        if (self.local_pcm.items.len > 0) @memset(self.local_pcm.items, 0);
        self.local_pcm.clearRetainingCapacity();
        if (upload) {
            const input = std.json.Stringify.valueAlloc(a, .{ .op = "capture_begin", .id = id, .is_test = true }, .{}) catch return;
            defer a.free(input);
            const response = c.polar_station_dictate_service_request(self.speech, input.ptr, input.len);
            defer if (response != null) c.polar_station_desktop_string_free(response);
            var value = if (response != null) std.json.parseFromSlice(Value, a, std.mem.span(response), .{}) catch null else null;
            defer if (value) |*v| v.deinit();
            if (value == null or !boolean(value.?.value, "ok")) {
                self.setStatus("Voice test could not start. Recheck the local Host.");
                self.cancelTests();
                return;
            }
        }
        self.audio = c.polar_station_dictate_audio_new(audioEvent, self, 10000);
        c.polar_station_dictate_audio_set_chunk_callback(self.audio, audioChunk);
        const index = self.devices.getSelected();
        if (index < self.device_ids.items.len) _ = c.polar_station_dictate_audio_set_device(self.audio, self.device_ids.items[index]);
        if (!c.polar_station_dictate_audio_start(self.audio)) {
            self.setStatus("Microphone capture could not start");
            self.cancelTests();
            return;
        }
        self.setStatus("Recording test… maximum 10 seconds. Stop when ready.");
    }
    fn audioChunk(data: ?*anyopaque, pcm: [*c]const u8, length: usize) callconv(.c) bool {
        const self: *Panel = @ptrCast(@alignCast(data orelse return false));
        const id = self.test_id orelse return false;
        var peak: f64 = 0;
        var offset: usize = 0;
        while (offset + 1 < length) : (offset += 2) {
            const sample: i32 = std.mem.readInt(i16, pcm[offset..][0..2], .little);
            peak = @max(peak, @as(f64, @floatFromInt(@abs(sample))) / 32768.0);
        }
        self.meter.setValue(peak);
        if (!self.test_upload) {
            if (self.local_pcm.items.len + length > 320000) return false;
            self.local_pcm.appendSlice(a, pcm[0..length]) catch return false;
            return true;
        }
        return c.polar_station_dictate_speech_append(self.speech, id.ptr, id.len, pcm, length);
    }
    fn audioEvent(data: ?*anyopaque, event: c_int) callconv(.c) void {
        const self: *Panel = @ptrCast(@alignCast(data orelse return));
        self.audio_events |= @as(u8, 1) << @intCast(event);
        _ = glib.idleAdd(audioReady, self);
    }
    fn audioReady(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Panel = @ptrCast(@alignCast(data orelse return 0));
        const events = self.audio_events;
        self.audio_events = 0;
        if (events & 4 != 0) {
            self.setStatus(std.mem.span(c.polar_station_dictate_audio_error(self.audio)));
            self.cancelTests();
        } else if (events & 2 != 0) self.finishTest();
        return 0;
    }
    fn stopTest(_: *gtk.Button, self: *Panel) callconv(.c) void {
        self.finishTest();
    }
    pub fn cancelTests(self: *Panel) void {
        self.stopPlayer();
        self.closeDialogs();
        if (self.test_id) |id| {
            c.polar_station_dictate_speech_cancel(self.speech, id.ptr, id.len);
            a.free(id);
            self.test_id = null;
        }
        if (self.pending_test) |id| {
            c.polar_station_dictate_speech_cancel(self.speech, id.ptr, id.len);
            a.free(id);
            self.pending_test = null;
        }
        if (self.audio) |audio| {
            c.polar_station_dictate_audio_free(audio);
            self.audio = null;
        }
        self.audio_events = 0;
    }
    fn finishTest(self: *Panel) void {
        const id = self.test_id orelse return;
        self.test_id = null;
        c.polar_station_dictate_audio_stop(self.audio);
        const job = a.create(Job) catch {
            a.free(id);
            return;
        };
        job.* = .{ .request = id, .transcribe = self.test_upload, .playback_generation = self.playback_generation };
        if (self.test_upload) {
            if (!c.polar_station_dictate_speech_reserve(self.speech, id.ptr, id.len)) {
                a.destroy(job);
                a.free(id);
                return;
            }
            self.pending_test = a.dupe(u8, id) catch null;
            self.setStatus("Test audio saved; transcribing…");
        } else {
            const length = self.local_pcm.items.len;
            const pcm = self.local_pcm.items;
            if (length == 0) {
                a.destroy(job);
                a.free(id);
                self.cancelTests();
                self.setStatus("No microphone audio was captured");
                return;
            }
            job.local_pcm = a.dupe(u8, pcm[0..length]) catch {
                a.destroy(job);
                a.free(id);
                return;
            };
            self.setStatus("Local microphone test complete. No audio was uploaded.");
        }
        c.polar_station_dictate_audio_free(self.audio);
        self.audio = null;
        self.incoming.push(job);
    }
};
