//! Thin C ABI adapter for the shared Rust Session editor interaction.
const std = @import("std");
const intent = @import("control_center/intent.zig");
const control = @import("control_center/model.zig");
const c = @import("polar_station_c");
pub const Draft = struct {
    bind_only: bool = false,
    target: []const u8,
    endpoint: []const u8 = "",
    session_type: []const u8 = "shell",
    mode: []const u8 = "new",
    name: []const u8 = "",
    directory: []const u8 = "",
    command: []const u8 = "",
    auto_restart: bool = false,
    yolo: bool = true,
    codex_options: intent.CodexRunOptions = .{},
    open_local_cli: bool = false,
    original_id: []const u8 = "",
    search: []const u8 = "",
    archived: bool = false,
    subagents: bool = false,
};
pub const CatalogChoice = struct { id: []const u8, label: []const u8 };
pub const RunCatalog = struct {
    profiles: []const []const u8 = &.{},
    profile_status: ?[]const u8 = null,
    profiles_loading: bool = false,
    saved_profile: ?[]const u8 = null,
    efforts: []const []const u8 = &.{},
    revision: u64 = 0,
    providers: []const CatalogChoice = &.{},
    models: []const CatalogChoice = &.{},
    model_placeholder: []const u8 = "Choose a model",
    original_provider_id: ?[]const u8 = null,
    original_model: ?[]const u8 = null,
    original_reasoning_effort: ?[]const u8 = null,
    loading: bool = false,
    @"error": ?[]const u8 = null,
    reset_label: ?[]const u8 = null,
};
pub const Thread = struct { history_mode: ?[]const u8 = null, thread_id: []const u8, display_name: []const u8, cwd: []const u8, status: []const u8, updated_at: i64, recency_at: ?i64 = null, preview: ?[]const u8 = null };
pub const Detail = struct { thread: Thread, user_text: ?[]const u8 = null, assistant_text: ?[]const u8 = null };
pub const Candidate = struct {
    identity: control.SessionIdentity,
    display_name: []const u8,
    kind: []const u8,
};
pub const ConversationRow = struct {
    execution_target_id: []const u8,
    owner_host_id: []const u8,
    endpoint_id: []const u8,
    thread_id: []const u8,
    display_name: []const u8,
    terminals: []const control.SessionIdentity,
};
pub const RestartPreview = struct {
    execution_target_id: []const u8,
    endpoint_id: []const u8,
    thread_id: []const u8,
    title: []const u8,
    directory: []const u8,
    installed_cli_version: ?[]const u8 = null,
    app_server_version: ?[]const u8 = null,
    model_provider: ?[]const u8 = null,
    model: ?[]const u8 = null,
    tui_workspace: bool,
    active: bool,
    can_interrupt: bool,
    server: ?struct { managed_version: []const u8, affected_threads: []const []const u8, tui_workspace: ?bool = null } = null,
};
pub const Recovery = struct {
    items: []const struct {
        title: []const u8, harness: []const u8, original: []const u8, directory: ?[]const u8 = null,
        verified_ms: u64, state: []const u8, selectable: bool,
    } = &.{},
    selected: []const usize = &.{},
    next_cursor: ?[]const u8 = null,
    operation_id: ?[]const u8 = null,
    ready: []const control.SessionIdentity = &.{},
    busy: bool = false,
    message: ?[]const u8 = null,
};
pub const UpgradeNotice = struct {
    title: []const u8,
    message: []const u8,
    action: ?[]const u8 = null,
    check_only: bool,
    accessibility: []const u8,
    state: []const u8,
};
pub const View = struct {
    recovery: Recovery = .{},
    can_fork: bool = false,
    diagnostics_section: ?[]const u8 = null,
    context_preserves_form:bool=false,tmux_notice:?[]const u8=null,prepare_label:?[]const u8=null,can_prepare:bool=false,endpoints:[]const control.CodexEndpoint=&.{},
    can_start_local_server:bool=false,server_starting:bool=false,server_start_label:[]const u8="Start local Codex app server",
    can_check_endpoint: bool = false, endpoint_checking: bool = false,
    end_preview: ?struct { confirmation: control.Confirmation } = null, end_loading: bool = false, end_completed: bool = false,
    restart_preview: ?RestartPreview = null,
    restart_loading: bool = false,
    restart_interrupt: bool = false,
    restart_app_server: bool = false,
    restart_waiting: bool = false,
    draft: Draft, history: []const Thread, selected: []const []const u8, manual: bool,
    legacy_label: ?[]const u8 = null,
    history_upgrade: ?UpgradeNotice = null,
    history_terminals: std.json.ArrayHashMap([]const control.SessionIdentity) = .{},
    codex_catalog: RunCatalog = .{},
    codex_templates: []const []const u8 = &.{},
    codex_template_feedback: ?[]const u8 = null,
    detail: ?Detail, history_loading: bool, detail_loading: bool, directory_loading: bool,
    directory_browser: ?@import("session_directory_window.zig").View = null,
    known_sessions: []const Candidate = &.{},
    known_selection: ?control.SessionIdentity = null,
    history_error: ?[]const u8, detail_error: ?[]const u8, message: ?[]const u8,
    can_more: bool, can_submit: bool, pending: bool, submit_label: []const u8, local_cli_supported: bool,
};
pub const Effect = struct { sessions: []const control.SessionIdentity = &.{}, status: ?@import("tool_setup_surface.zig").Status = null, replace_setup_id: ?[]const u8 = null, setup:?@import("tool_setup_surface.zig").Launch=null, setup_id:?[]const u8=null, type: []const u8, token: u64, endpoint_id: ?[]const u8 = null, thread_id: ?[]const u8 = null, owner_host_id: ?[]const u8 = null, title: ?[]const u8 = null, request: ?intent.EditorRequest = null, operation: ?std.json.Value = null, identity: ?control.SessionIdentity = null };
pub const Output = struct { view: View, effects: []const Effect };
pub const Engine = struct {
    handle: ?*c.SessionEditorHandle = null,
    pub fn deinit(self: *Engine) void { c.polar_station_session_editor_free(self.handle); self.handle = null; }
    pub fn dispatch(self: *Engine, allocator: std.mem.Allocator, input: anytype) !std.json.Parsed(Output) {
        if (self.handle == null) self.handle = c.polar_station_session_editor_new();
        const bytes = try std.json.Stringify.valueAlloc(allocator, input, .{ .emit_null_optional_fields = false });
        defer allocator.free(bytes);
        const result = c.polar_station_session_editor_dispatch(self.handle, bytes.ptr, bytes.len) orelse return error.InvalidEditorInput;
        defer c.polar_station_desktop_string_free(result);
        return try std.json.parseFromSlice(Output, allocator, std.mem.span(result), .{ .allocate = .alloc_always, .ignore_unknown_fields = true });
    }
};
