//! Control Center v1 request encoding.
//!
//! The Linux renderer sends only typed action/selection intent plus the exact
//! projection revision it rendered.

const std = @import("std");
const model = @import("model.zig");

/// The complete Control Center v1 action vocabulary available to the thin
/// Linux renderer. Every submit variant maps one-to-one to the Rust protocol.
const SessionSummaryAction = struct { execution_target_id: []const u8, tmux_session_id: []const u8, summary_revision: u64 };

pub const SessionReplacementSelection = struct {
    execution_target_id: []const u8,
    tmux_session_id: []const u8,
    replacement: model.SessionReplacement,
    workspace_id: []const u8,
    confirmation_id: []const u8,
};

pub const ConnectionChange = union(enum) {
    save_named_host: model.NamedHost,
    save_machine: model.MachineConnection,
    save_polar: model.PolarConnection,
    remove_machine: []const u8,
    remove_polar: []const u8,
};
pub const ConnectionUpdate = struct { expected_revision: []const u8, change: ConnectionChange };
pub const CodexRunOptions = struct {
    profile_name: ?[]const u8 = null,
    expected_profile_revision: ?[]const u8 = null,
    model_provider: ?[]const u8 = null,
    model: ?[]const u8 = null,
    reasoning_effort: ?[]const u8 = null,
    approval_policy: ?[]const u8 = null,
    sandbox: ?[]const u8 = null,
    context_window: ?u64 = null,
    tui_workspace: ?bool = null,
    fork: bool = false,
};
pub const CodexTemplate = struct {
    name: []const u8,
    execution_target_id: []const u8,
    endpoint_id: []const u8,
    yolo: bool,
    options: CodexRunOptions,
};
pub const EditorRequest = struct {
    cwd: ?[]const u8 = null,
    operation_id: ?[]const u8 = null,
    selections: ?[]const struct { reference: []const u8, revision: []const u8 } = null,
    host_id: ?[]const u8 = null,
    machine: ?model.MachineConnection = null,
    confirmation: ?std.json.Value = null,
    fingerprint: ?[]const u8 = null,
    expected_revision: ?[]const u8 = null,
    setup_id:?[]const u8=null, phase:?[]const u8=null,
    key: ?HardwareKeyRequest = null,
    source:?[]const u8=null, identity:?model.DeviceKey=null,
    tmux:?bool=null, codex:?bool=null,codex_service:?bool=null,claude:?bool=null,claude_login:?bool=null,
    delivery:?enum {external_terminal,native_pane}=null,
    type: []const u8,
    execution_target_id: ?[]const u8 = null,
    destination: ?[]const u8 = null,
    trust_only: ?bool = null,
    route_profile: ?model.SshRouteProfile = null,
    yolo: ?bool = null,
    cursor: ?[]const u8 = null,
    search_term: ?[]const u8 = null,
    archived: ?bool = null,
    include_subagents: ?bool = null,
    source_session_id: ?[]const u8 = null,
    tmux_session_id: ?[]const u8 = null,
    path: ?[]const u8 = null,
    endpoint_id: ?[]const u8 = null,
    owner_host_id: ?[]const u8 = null,
    thread_id: ?[]const u8 = null,
    model_provider: ?[]const u8 = null,
    template: ?CodexTemplate = null,
};

pub const HardwareKeyRequest = struct { name: []const u8, kind: []const u8 };

pub const TabGroupOperation = enum { fold, restore, toggle, previous, next };
pub const TabGroupPlacement = struct { neighbor: []const u8, after: bool };


pub const Action = union(enum) {
    tab_group: struct {
        operation: TabGroupOperation,
        tab_id: ?[]const u8 = null,
        placement: ?TabGroupPlacement = null,
    },
    session_editor: struct { request: EditorRequest, generation: u64, shared: bool = false, ending: bool = false, connections: bool = false },
    cancel_session_editor: struct { token: u64, ending: bool = false },
    update_connection: ConnectionUpdate,
    check_connection: struct { target_id: []const u8, polar: bool },
    use_existing_session: SessionReplacementSelection,
    retire_lost_session: SessionReplacementSelection,
    open_codex_thread: struct { owner: []const u8, binding: []const u8 },
    open_inbox_session: struct { execution_target_id: []const u8, tmux_session_id: []const u8 },
    open_codex_settings,
    open_codex_sessions: struct { target_id: []const u8 },
    open_codex: struct { execution_target_id: []const u8, tmux_session_id: []const u8 },
    retry_host,
    refresh_sessions,
    restart_session: struct { execution_target_id: []const u8, tmux_session_id: []const u8 },
    restart_codex: struct {
        execution_target_id: []const u8, tmux_session_id: []const u8,
        endpoint_id: []const u8, thread_id: []const u8, confirmation_id: []const u8,
        interrupt: bool, server_confirmation_id: ?[]const u8 = null, options: CodexRunOptions = .{},
    },
    acknowledge_session_summary: SessionSummaryAction,
    mark_session_notification_handled: SessionSummaryAction,
    get_projection,
    toggle_sessions,
    set_managed_terminal_font_size: struct { points: u8 },
    create_workspace: struct { name: []const u8 },
    select_workspace: struct { workspace_id: []const u8 },
    rename_workspace: struct { name: []const u8 },
    set_workspace_ssh_target: struct {
        target_id: []const u8,
        target_revision: u64,
        destination: []const u8,
        route_profile: ?model.SshRouteProfile,
    },
    delete_workspace: struct { confirmation_id: []const u8 },
    add_tab: struct {
        title: []const u8,
        tab_id: ?[]const u8 = null,
    },
    select_tab: struct { tab_id: []const u8 },
    rename_tab: struct { tab_id: []const u8, title: []const u8 },
    delete_tab: struct {
        tab_id: []const u8,
        confirmation_id: []const u8,
        replacement_tab_id: ?[]const u8 = null,
    },
    reorder_tab: struct { tab_id: []const u8, to_index: usize },
    set_pane_hidden: struct { tab_id: []const u8, pane_id: []const u8, hidden: bool },
    reorder_pane: struct { tab_id: []const u8, pane_id: []const u8, to_index: usize },
    move_pane: struct {
        pane_id: []const u8,
        from_tab_id: []const u8,
        to_tab_id: []const u8,
        to_index: usize,
        stay_in_source: bool = false,
    },
    toggle_display_mode: struct { tab_id: []const u8 },
    select_session: struct {
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
    },
    place_sessions: struct { editor_token: u64 = 0, workspace_id: []const u8, tab_id: []const u8, sessions: []const model.SessionIdentity },
    toggle_session_assignment: struct {
        tab_id: ?[]const u8 = null,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
        pane_id: ?[]const u8 = null,
        focus_new: bool = false,
        promote_new: bool = false,
    },
    quick_create_session: struct {
        execution_target_id: []const u8,
        source_session_id: ?[]const u8,
        kind: enum { shell, codex },
    },
    create_codex_session: struct {
        execution_target_id: []const u8,
        endpoint_id: []const u8,
        name: []const u8,
        working_directory: ?[]const u8,
        yolo: bool = false,
        codex_options: ?CodexRunOptions = null,
    },
    create_agent_session: struct {
        execution_target_id: []const u8,
        provider: []const u8,
        mode: []const u8,
        name: []const u8,
        working_directory: ?[]const u8,
        endpoint_id: ?[]const u8,
        session_id: ?[]const u8,
        session_ids: []const []const u8 = &.{},
        yolo: bool = false,
        open_local_cli: bool = false,
        codex_options: ?CodexRunOptions = null,
    },
    create_session: struct {
        execution_target_id: []const u8,
        name: []const u8,
        working_directory: ?[]const u8,
        command: ?[]const u8,
        auto_restart: bool = false,
    },
    end_agent_session: struct { owner_host_id: []const u8, endpoint_id: []const u8, thread_id: []const u8, confirmation_id: []const u8 },
    rename_agent_session: struct { owner_host_id: []const u8, endpoint_id: []const u8, thread_id: []const u8, name: []const u8 },
    rename_session: struct {
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
        name: []const u8,
    },
    kill_session: struct {
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
        confirmation_id: []const u8,
    },
    select_pane: struct { pane_id: []const u8 },
    activate_pane: struct { pane_id: []const u8 },
    remove_pane: struct { pane_id: []const u8 },
    acknowledge_pane_summary: struct {
        pane_id: []const u8,
        summary_revision: u64,
    },
    mark_attention_notification_handled: struct {
        pane_id: []const u8,
        summary_revision: u64,
    },
    invoke_action: struct {
        action_id: []const u8,
        confirmation_id: ?[]const u8 = null,
    },
    inbox_reply: struct { message_id: []const u8, revision: u64, reply: []const u8 },
    inbox_edit_draft: struct { message_id: []const u8, revision: u64, draft: []const u8 },
    inbox_approve: struct { message_id: []const u8, revision: u64 },
    columbus_search: struct { query: []const u8, offset: u32, kind: []const u8 = "search" },
    columbus_chunk: struct {digest:[]const u8,offset:usize},
};

pub fn encodeAction(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    action: Action,
) ![]u8 {
    return switch (action) {
        .cancel_session_editor => error.InvalidAction,
        .session_editor => |v| std.json.Stringify.valueAlloc(allocator, .{
            .type = "application_request",
            .request = .{
                .protocol_version = @as(u32, 1),
                .api = "control_center_v1",
                .request_id = request_id,
                .frontend_session_id = frontend_session_id,
                .expected_control_revision = @as(?u64, null),
                .command = .{ .type = "session_editor", .request = v.request },
            },
        }, .{ .emit_null_optional_fields = false }),
        .check_connection => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "check_connection", .target_id = v.target_id, .polar = v.polar }),
        .update_connection => |v| switch (v.change) {
            .save_named_host => |h| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "update_connection", .expected_revision = v.expected_revision, .change = .{ .type = "save_named_host", .host = h } }),
            .save_machine => |m| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "update_connection", .expected_revision = v.expected_revision, .change = .{ .type = "save_machine", .machine = m } }),
            .save_polar => |p| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "update_connection", .expected_revision = v.expected_revision, .change = .{ .type = "save_polar", .polar = p } }),
            .remove_machine => |id| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "update_connection", .expected_revision = v.expected_revision, .change = .{ .type = "remove_machine", .id = id } }),
            .remove_polar => |id| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "update_connection", .expected_revision = v.expected_revision, .change = .{ .type = "remove_polar", .id = id } }),
        },
        .quick_create_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{
            .intent = "quick_create_session",
            .execution_target_id = v.execution_target_id,
            .source_session_id = v.source_session_id,
            .kind = @tagName(v.kind),
        }),
        .use_existing_session, .retire_lost_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{
            .intent = "use_existing_session",
            .execution_target_id = v.execution_target_id,
            .tmux_session_id = v.tmux_session_id,
            .replacement = v.replacement,
            .confirmation_id = v.confirmation_id,
            .retire = action == .retire_lost_session,
        }),
        .get_projection => encodeGetProjection(allocator, request_id, frontend_session_id),
        .refresh_sessions => encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "refresh_sessions" }),
        .set_workspace_ssh_target => |v| encodeSetWorkspaceSshTarget(allocator, request_id, frontend_session_id, control_revision, v.target_id, v.target_revision, v.destination, v.route_profile),
        .create_codex_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "create_codex_session", .execution_target_id = v.execution_target_id, .endpoint_id = v.endpoint_id, .name = v.name, .working_directory = v.working_directory, .yolo = v.yolo, .codex_options = v.codex_options }),
        .create_agent_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "create_agent_session", .execution_target_id = v.execution_target_id, .provider = v.provider, .mode = v.mode, .name = v.name, .working_directory = v.working_directory, .endpoint_id = v.endpoint_id, .session_id = v.session_id, .session_ids = v.session_ids, .yolo = v.yolo, .codex_options = v.codex_options, .open_local_cli = v.open_local_cli, .open_terminal = true }),
        .create_session => |v| encodeCreateSession(allocator, request_id, frontend_session_id, control_revision, v.execution_target_id, v.name, v.working_directory, v.command, v.auto_restart),
        .end_agent_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "end_agent_session", .owner_host_id = v.owner_host_id, .endpoint_id = v.endpoint_id, .thread_id = v.thread_id, .confirmation_id = v.confirmation_id }),
        .rename_agent_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "rename_agent_session", .owner_host_id = v.owner_host_id, .endpoint_id = v.endpoint_id, .thread_id = v.thread_id, .name = v.name }),
        .rename_session => |v| encodeRenameSession(allocator, request_id, frontend_session_id, control_revision, v.execution_target_id, v.tmux_session_id, v.name),
        .kill_session => |v| encodeKillSession(allocator, request_id, frontend_session_id, control_revision, v.execution_target_id, v.tmux_session_id, v.confirmation_id),
        .restart_session => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{ .intent = "restart_session", .execution_target_id = v.execution_target_id, .tmux_session_id = v.tmux_session_id }),
        .restart_codex => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{
            .intent = "restart_codex", .execution_target_id = v.execution_target_id, .tmux_session_id = v.tmux_session_id,
            .endpoint_id = v.endpoint_id, .thread_id = v.thread_id, .confirmation_id = v.confirmation_id,
            .interrupt = v.interrupt, .server_confirmation_id = v.server_confirmation_id, .options = v.options,
        }),
        .acknowledge_session_summary, .mark_session_notification_handled => |v| encodeIntent(allocator, request_id, frontend_session_id, control_revision, .{
            .intent = if (action == .acknowledge_session_summary) "acknowledge_session_summary" else "mark_attention_notification_handled",
            .execution_target_id = v.execution_target_id,
            .tmux_session_id = v.tmux_session_id,
            .summary_revision = v.summary_revision,
        }),
        else => error.NativeActionMustNotReachHost,
    };
}

pub fn encodeGetProjection(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
) ![]u8 {
    return std.json.Stringify.valueAlloc(allocator, .{
        .type = "application_request",
        .request = .{
            .protocol_version = 1,
            .api = "control_center_v1",
            .request_id = request_id,
            .frontend_session_id = frontend_session_id,
            .expected_control_revision = null,
            .command = .{ .type = "get_projection" },
        },
    }, .{});
}

pub fn encodeSessionRegistration(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    sessions: []const model.SessionReplacement,
) ![]u8 {
    return std.json.Stringify.valueAlloc(allocator, .{
        .type = "application_request",
        .request = .{
            .protocol_version = 1,
            .api = "control_center_v1",
            .request_id = request_id,
            .frontend_session_id = frontend_session_id,
            .expected_control_revision = null,
            .command = .{ .type = "prepare_session_placements", .sessions = sessions },
        },
    }, .{});
}

pub fn encodeSetWorkspaceSshTarget(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    target_id: []const u8,
    target_revision: u64,
    destination: []const u8,
    route_profile: ?model.SshRouteProfile,
) ![]u8 {
    return encodeIntent(
        allocator,
        request_id,
        frontend_session_id,
        control_revision,
        .{
            .intent = "set_ssh_target",
            .target_id = target_id,
            .target_revision = target_revision,
            .destination = destination,
            .route_profile = route_profile,
        },
    );
}

pub fn encodeCreateSession(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    execution_target_id: []const u8,
    name: []const u8,
    working_directory: ?[]const u8,
    command: ?[]const u8,
    auto_restart: bool,
) ![]u8 {
    return encodeIntent(
        allocator,
        request_id,
        frontend_session_id,
        control_revision,
        .{
            .intent = "create_session",
            .execution_target_id = execution_target_id,
            .name = name,
            .working_directory = working_directory,
            .command = command,
            .auto_restart = auto_restart,
        },
    );
}

pub fn encodeRenameSession(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    execution_target_id: []const u8,
    tmux_session_id: []const u8,
    name: []const u8,
) ![]u8 {
    return encodeIntent(
        allocator,
        request_id,
        frontend_session_id,
        control_revision,
        .{
            .intent = "rename_session",
            .execution_target_id = execution_target_id,
            .tmux_session_id = tmux_session_id,
            .name = name,
        },
    );
}

pub fn encodeKillSession(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    execution_target_id: []const u8,
    tmux_session_id: []const u8,
    confirmation_id: []const u8,
) ![]u8 {
    return encodeIntent(
        allocator,
        request_id,
        frontend_session_id,
        control_revision,
        .{
            .intent = "kill_session",
            .execution_target_id = execution_target_id,
            .tmux_session_id = tmux_session_id,
            .confirmation_id = confirmation_id,
        },
    );
}

fn encodeIntent(
    allocator: std.mem.Allocator,
    request_id: []const u8,
    frontend_session_id: []const u8,
    control_revision: u64,
    intent: anytype,
) ![]u8 {
    return std.json.Stringify.valueAlloc(allocator, .{
        .type = "application_request",
        .request = .{
            .protocol_version = 1,
            .api = "control_center_v1",
            .request_id = request_id,
            .frontend_session_id = frontend_session_id,
            .expected_control_revision = control_revision,
            .command = .{
                .type = "submit_intent",
                .intent = intent,
            },
        },
    }, .{ .emit_null_optional_fields = false });
}




