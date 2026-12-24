//! Native GTK/libadwaita pane renderer for the shared Control Center projection.
//!
//! Native composition and measurement live here; Host facts, command meaning,
//! confirmation, tmux and SSH execution remain in shared Rust.

const global = @import("../../../global.zig");

const connections_window = @import("connections_window.zig");
const search_panel = @import("columbus_panel.zig");
const classification = @import("columbus_tree_editor.zig");
const auxiliary = @import("auxiliary_window.zig");
const editor_interaction = @import("session_editor_interaction.zig");
const session_editor_window = @import("session_editor_window.zig");
const session_end_window = @import("session_end_window.zig");
const session_directory_window = @import("session_directory_window.zig");
const AttentionNotice = @import("attention_interaction.zig").Notice;
const std = @import("std");
const adw = @import("adw");
const gdk = @import("gdk");
const glib = @import("glib");
const gobject = @import("gobject");
const gtk = @import("gtk");

const Application = @import("../class/application.zig").Application;
const Window = @import("../class/window.zig").Window;
const control = @import("control_center/model.zig");
const control_center_intent = @import("control_center/intent.zig");
const layout_policy = @import("control_center/layout_policy.zig");
const layout_view = @import("layout_map_view.zig");
const inbox = @import("inbox.zig");
const width_preferences = @import("control_center/width_preferences.zig");
const pane_interaction = @import("pane_interaction.zig");
const session_interaction = @import("control_center/session_interaction.zig");
const shell_lifecycle = @import("shell_lifecycle.zig");
const presentation_executor = @import("presentation_executor.zig");
const agent_catalog = @import("agent_catalog.zig");
const shortcuts = @import("shortcuts.zig");

pub const Action = control_center_intent.Action;
pub const AuxiliaryKind = enum { iphone };
const SessionCreateKind = enum { local_shell, local_command, remote, codex, codex_agent, claude_agent };
const log = std.log.scoped(.polar_station_controller);

pub const ActionFn = *const fn (?*anyopaque, u64, Action) void;
pub const PaneDropFn = *const fn (?*anyopaque, u64, pane_interaction.PaneDrop) void;

const MapBodyRef = layout_view.Body;
const PaneButtonRef = layout_view.PaneButtonRef;

const controller_css =
    \\.station-visible-pane .station-pane-visibility { opacity: 0; min-width: 22px; min-height: 22px; padding: 0; }
    \\.station-visible-pane:hover .station-pane-visibility, .station-visible-pane .station-pane-visibility:focus-visible { opacity: 1; }
    \\.polar-station-controller-root .search-destination { border-bottom: 2px solid currentColor; border-radius: 0; }
    \\.pane-selected { outline: 2px solid @accent_color; outline-offset: -2px; background-color: alpha(@accent_bg_color, 0.1); }
    \\.pane-working { box-shadow: inset 3px 0 #3476ce; }
    \\.pane-review { box-shadow: inset 3px 0 #cf790c; }
    \\.pane-alert { box-shadow: inset 3px 0 #cb4548; }
    \\.polar-station-controller-root button.flat,
    \\.polar-station-controller-root menubutton > button,
    \\.polar-station-pane-action {
    \\  min-width: 0;
    \\  padding-left: 0;
    \\  padding-right: 0;
    \\}
    \\.polar-station-bottom-strip label {
    \\  font-size: 10px;
    \\}
    \\.polar-station-controller-root flowboxchild,
    \\.polar-station-expanded-cards > flowboxchild {
    \\  padding: 0;
    \\}
    \\.polar-station-pane-action {
    \\  padding-top: 0;
    \\  padding-bottom: 0;
    \\}
    \\.station-host-mode { background-color: @card_bg_color; border: 1px solid alpha(@window_fg_color, 0.18); border-radius: 10px; padding: 5px 9px; }
    \\.station-host-mode:hover { background-color: alpha(@accent_color, 0.06); }
    \\.station-host-mode:checked { background-color: alpha(@accent_color, 0.10); border-color: @accent_color; }
    \\.station-dictate-setup-card { background-color: @card_bg_color; border: 1px solid alpha(@window_fg_color, 0.18); border-radius: 10px; box-shadow: none; }
    \\.station-dictate-setup-card button.station-dictate-disclosure { border: 0; padding: 0; border-radius: 10px; }
    \\.station-dictate-disclosure:checked:not(:hover):not(:active) { background: transparent; box-shadow: none; }
    \\.station-dictate-setup-card image.success { background: alpha(@success_color, 0.12); color: @success_color; border-radius: 50%; }
    \\.station-dictate-setup-card label.success { color: @success_color; font-weight: normal; }
    \\.station-dictate-setup-card button.station-setup-link { color: @accent_color; font-weight: normal; padding: 1px 0; min-height: 20px; min-width: 0; }
    \\.polar-tab-header button { min-height: 24px; padding-top: 2px; padding-bottom: 2px; }
    \\.polar-tab-selected { box-shadow: inset 0 0 0 2px @accent_color; }
    \\.polar-tab-number { background: alpha(@accent_bg_color, 0.18); border-radius: 4px; padding: 2px 5px; }
    \\.polar-session-selected { background: alpha(@accent_bg_color, 0.16); }
    \\.polar-sessions-list > row { padding: 0; }
    \\.polar-session-host { margin: 8px 0 5px; border-radius: 6px; background: alpha(@accent_bg_color, 0.15); }
    \\.polar-session-group-head { margin-top: 6px; border: 1px solid alpha(@window_fg_color, 0.16); border-radius: 6px 6px 0 0; background: alpha(@window_fg_color, 0.06); }
    \\.polar-session-group-head.polar-session-group-tail { border-radius: 6px; }
    \\.polar-session-group-body { background: alpha(@window_fg_color, 0.025); border: solid alpha(@window_fg_color, 0.16); border-width: 0 1px; }
    \\.polar-session-group-body + .polar-session-group-body { border-top: 1px solid alpha(@window_fg_color, 0.08); }
    \\.polar-session-group-body.polar-session-group-tail { border-bottom: 1px solid alpha(@window_fg_color, 0.16); border-radius: 0 0 6px 6px; }
    \\.polar-session-action { min-width: 14px; min-height: 20px; padding: 1px 4px; }
    \\.polar-tab-selected-header { background: alpha(@accent_bg_color, 0.18); border-radius: 8px; }
    \\.polar-pane-located { outline: 2px dashed @accent_color; outline-offset: -3px; }
    \\.pane-drop-left { box-shadow: inset 3px 0 #3584e4; }
    \\.pane-drop-right { box-shadow: inset -3px 0 #3584e4; }
    \\.pane-drop-up { box-shadow: inset 0 3px #3584e4; }
    \\.pane-drop-down { box-shadow: inset 0 -3px #3584e4; }
    \\.pane-drop-append { box-shadow: inset 0 0 0 2px #3584e4; }
;

pub const Controller = struct {
    workspace_stack: *gtk.Stack,
    workspace_chooser: *gtk.Box,
    chooser_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    header_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    workspace_menu_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    bottom_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    more_inputs: @import("application_refresh.zig").RenderedInputs = .{},

    sessions_search: *gtk.Entry,
    sessions_type: *gtk.DropDown,
    sessions_grouping: *gtk.DropDown,
    sessions_filter_menu: *gtk.MenuButton,
    sessions_filter_chips: *gtk.Box,
    sessions_target: *gtk.ComboBoxText,
    sessions_target_row: *gtk.Box,
    sessions_choices_hash: ?u64 = null,
    refreshing_session_choices: bool = false,
    session_details_key: ?[]u8 = null,
    session_selection_anchor: ?[]u8 = null,
    session_click_key: ?[]u8 = null,
    session_pressed_key: ?[]u8 = null,
    session_click_timer: ?c_uint = null,
    session_click_x: f64 = 0,
    session_click_y: f64 = 0,
    session_click_distance: f64 = 5,
    rendered_session_count: usize = 0,
    session_rows: std.StringHashMapUnmanaged(SessionListRow) = .empty,
    session_order: std.ArrayList(*gtk.ListBoxRow) = .empty,
    session_refresh_source: ?c_uint = null,
    session_scroll_at: i64 = 0,
    session_scroll_source: ?c_uint = null,
    session_scroll_anchor: ?ScrollAnchor = null,
    session_structure_pending: bool = false,
    session_structure_locked: bool = false,
    session_group_start: ?usize = null,
    sessions_sort: *gtk.DropDown,
    sessions_host_filter: *gtk.ComboBoxText,
    sessions_project_filter: *gtk.ComboBoxText,
    collapsed_session_groups: std.StringHashMapUnmanaged(void) = .{},
    idea_binding_pane: ?[]u8 = null,
    idea_binding_view: ?[]u8 = null,
    idea_binding_context: ?*anyopaque = null,
    idea_binding_callback: ?*const fn (?*anyopaque,[]const u8,[]const u8,[]const u8,[]const u8,[]const u8,[]const u8) void = null,
    session_history_archived: ?*gtk.CheckButton = null,
    session_history_subagents: ?*gtk.CheckButton = null,
    session_manual_id: ?*gtk.Expander = null,
    sessions_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    map_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    inbox_inputs: @import("application_refresh.zig").RenderedInputs = .{},
    allocator: std.mem.Allocator,
    app: *Application,
    model: *control.Model,
    map_rows: @import("native_workspace_view.zig").View = .{},
    inbox_model: *inbox.Model,
    native_executor: ?*presentation_executor.Executor,
    action_fn: ActionFn,
    pane_drop_fn: PaneDropFn,
    action_context: ?*anyopaque,
    controller_id: u64,

    host_window: *Window,
    host_alive: bool = true,
    css_display: *gdk.Display,
    css_provider: *gtk.CssProvider,
    pane_content: *gtk.Widget,
    window_title: *adw.WindowTitle,
    connection_status_image: *gtk.Image,
    connection_status_label: *gtk.Label,
    connection_badge: *gtk.Button,
    workspace_menu: *gtk.MenuButton,
    workspace_menu_label: *gtk.Label,
    workspace_menu_box: *gtk.Box,
    rename_workspace_button: *gtk.Button,
    add_tab_button: *gtk.Button,
    refresh_button: *gtk.Button,
    restore_popover: *gtk.Popover,
    lifecycle_button: *gtk.Button,
    lifecycle_image: *gtk.Image,
    expanded_cards: *gtk.FlowBox,
    expanded_folded_cards: *gtk.FlowBox,
    expanded_folded_header: *gtk.Button,
    compact_folded_header: *gtk.Button,
    layout_cards: std.ArrayList(LayoutCard) = .empty,
    layout_scroll_anchor: ?ScrollAnchor = null,
    layout_fold_origin: ?*gtk.Widget = null,
    workspace_manager: ?*@import("workspace_manager_window.zig").Manager = null,
    workspace_layout_changed: ?*const fn (*Controller, ?[]const u8) void = null,
    sessions_panel: *gtk.Box,
    sessions_title: *gtk.Label,
    sessions_hint: *gtk.Label,
    sessions_refresh_button: *gtk.Button,
    sessions_close_button: *gtk.Button,
    sessions_scroller: *gtk.ScrolledWindow,
    sessions_list: *gtk.ListBox,
    layout_scroller: *gtk.ScrolledWindow,
    width_resize_handle: *gtk.Box,
    settings_open: ?*const fn (?*anyopaque,*Controller,*@import("settings_navigation.zig").Page,std.json.Value) void = null,
    settings_page: *@import("settings_navigation.zig").Page,
    settings_stack: *gtk.Stack,
    layout_box: *gtk.Box,
    inbox_scroller: *gtk.ScrolledWindow,
    inbox_box: *gtk.Box,
    columbus_search: ?*gtk.SearchEntry = null,
    columbus_focus_requested: bool = false,
    columbus_rows: ?*gtk.ListBox = null,
    columbus_status: ?*gtk.Label = null,
    columbus_open: ?*gtk.Button = null,
    columbus_save: ?*gtk.Button = null,
    classification_request: ?[]u8 = null,
    saved_library_request: ?[]u8 = null,
    saved_cursor_id: ?[]u8 = null,
    saved_cursor_ms: u64 = 0,
    saved_selection_id: ?[]u8 = null,
    saved_sidebar: ?*gtk.ScrolledWindow = null,
    saved_rows: ?*gtk.Box = null,
    saved_status: ?*gtk.Label = null,
    saved_more: ?*gtk.Button = null,
    search_tab_button: ?*gtk.Button = null,
    saved_tab_button: ?*gtk.Button = null,
    search_sidebar: ?*gtk.Box = null,
    classification_editor: ?*classification.Editor = null,
    columbus_all: ?*gtk.CheckButton = null,
    columbus_filing_target: ?[]u8 = null,
    columbus_checks: std.ArrayList(*gtk.CheckButton) = .empty,
    columbus_syncing: bool = false,
    columbus_sort: c_int = 0,
    columbus_filters: ?*gtk.FlowBox = null,
    columbus_opening_saved: bool = false,
    columbus_group: c_int = 0,
    columbus_history_bar: ?*gtk.Box = null,
    columbus_choices: ?*gtk.Box = null,
    columbus_group_picker: ?*gtk.ComboBoxText = null,
    columbus_sort_picker: ?*gtk.ComboBoxText = null,
    columbus_toolbar: ?*gtk.FlowBox = null,
    columbus_composer: ?*gtk.Box = null,
    columbus_question: ?*gtk.Label = null,
    columbus_result_count: ?*gtk.Label = null,
    columbus_filter_title: ?*gtk.Label = null,
    columbus_group_indices: std.ArrayList(usize) = .empty,
    columbus_refine: ?*gtk.SearchEntry = null,
    columbus_review_bar: ?*gtk.Box = null,
    columbus_more: ?*gtk.Button = null,
    columbus_back: std.ArrayList(ColumbusHistory) = .empty,
    columbus_forward: std.ArrayList(ColumbusHistory) = .empty,
    columbus_draft_title: ?[]u8 = null,
    columbus_submitted: ?[]u8 = null,
    columbus_pending: ?[]u8 = null,
    scan_history: HistoryPanel = .{},
    columbus_preview_request: ?[]u8 = null,
    columbus_open_request: ?[]u8 = null,
    columbus_destination: ?struct { workspace: []u8, tab: []u8, batch: bool } = null,
    columbus_preview_index: ?usize = null,
    columbus_preview: ?*gtk.Box = null,
    columbus_click_timer: ?c_uint = null,
    columbus_click_index: ?usize = null,
    columbus_toggle: ?*gtk.ToggleButton = null,
    columbus_graphics: ?*gtk.Widget = null,
    columbus_parked: ?*gtk.Widget = null,
    columbus_review_id: ?[]u8 = null,
    columbus_review_socket: ?[]u8 = null,
    columbus_expected_digest: ?[]u8 = null,
    columbus_review_ready: bool = false,
    columbus_preparing_review: bool = false,
    columbus_generation: u64 = 0,
    columbus_page_generation: u64 = 0,
    columbus_asking: bool = false,
    columbus_submitted_us: ?i64 = null,

    columbus_result_socket: ?[]u8 = null,
    columbus_loading_tree: bool = false,
    columbus_refresh_tree: bool = false,
    columbus_digest: ?[]u8 = null,
    columbus_bytes: std.ArrayList(u8) = .empty,
    columbus_page: ?std.json.Parsed(ColumbusFrame) = null,
    sessions_button: *gtk.ToggleButton,
    sessions_button_label: *gtk.Label,
    mode_button: *gtk.ToggleButton,
    mode_button_label: *gtk.Label,
    resources_button: *gtk.ToggleButton,
    resources_image: *gtk.Image,
    resources_button_label: *gtk.Label,
    iphone_button: *gtk.ToggleButton,
    iphone_button_label: *gtk.Label,
    more_menu: *gtk.MenuButton,
    more_menu_label: *gtk.Label,
    more_menu_box: *gtk.Box,
    sessions_visible: bool = false,
    active_tab: layout_policy.ControlCenterTab = .layout,
    tab_restored: bool = false,
    observed_map_width: ?u16 = null,
    widths_observed: bool = false,
    inbox_filters: [3]?*gtk.ComboBoxText = @splat(null),
    inbox_filter_values: [3]?[]u8 = @splat(null),
    terminal_delivery_mode: enum { insert, send } = .insert,
    map_width: c_int = layout_policy.layout_map_max_width,
    width_drag_start: c_int = layout_policy.layout_map_max_width,
    width_drag_pointer_start: ?f64 = null,
    width_preferences_store: ?width_preferences.Preferences = null,
    session_end: ?*session_end_window.Window = null,
    rename_window: ?*adw.Window = null,
    rename_heading: ?*gtk.Label = null,
    rename_entry: ?*gtk.Entry = null,
    rename_submit: ?*gtk.Button = null,
    rename_cancel: ?*gtk.Button = null,
    rename_error: ?*gtk.Label = null,
    rename_target: ?RenameTarget = null,
    rename_pending: bool = false,
    connections: ?*connections_window.Panel = null,
    codex_send: ?*const fn (?*anyopaque, []const u8) anyerror!void = null,
    codex_context: ?*anyopaque = null,
    ssh_target_window: ?*adw.Window = null,
    ssh_target_title: ?*gtk.Label = null,
    ssh_target_workspace: ?*gtk.Label = null,
    ssh_target_destination_label: ?*gtk.Label = null,
    ssh_target_entry: ?*gtk.Entry = null,
    ssh_target_route_toggle: ?*gtk.ToggleButton = null,
    ssh_target_lan_address: ?*gtk.Entry = null,
    ssh_target_lan_port: ?*gtk.Entry = null,
    ssh_target_wan_host: ?*gtk.Entry = null,
    ssh_target_wan_port: ?*gtk.Entry = null,
    ssh_target_doh_primary: ?*gtk.Entry = null,
    ssh_target_doh_secondary: ?*gtk.Entry = null,
    ssh_target_error: ?*gtk.Label = null,
    ssh_target_status: ?*gtk.Label = null,
    ssh_target_cancel: ?*gtk.Button = null,
    ssh_target_save: ?*gtk.Button = null,
    ssh_target_draft: control.HostDraft = .{},
    ssh_target_syncing: bool = false,
    new_workspace_window: ?*adw.Window = null,
    new_workspace_entry: ?*gtk.Entry = null,
    session_directory: ?*session_directory_window.Browser = null,
    session_create_yolo: ?*gtk.CheckButton = null,
    session_create_local_cli: ?*gtk.CheckButton = null,
    session_create_browse: ?*gtk.Button = null,
    active_tab_drag_index: usize = 0,
    sidebar_selection: std.ArrayListUnmanaged(control.SessionIdentity) = .empty,
    session_endpoint_status: ?*gtk.Label = null,
    session_history_box: ?*gtk.Box = null,
    editor: session_editor_window.State = .{},
    editor_engine: editor_interaction.Engine = .{},
    editor_open: bool = false,
    editor_behind_diagnostics: bool = false,
    editor_applying: bool = false,
    editor_submission: u64 = 0,
    editor_history_json: ?[]u8 = null,
    editor_detail_json: ?[]u8 = null,
    session_history_rows: ?*gtk.ListBox = null,
    session_history_details: ?*gtk.Label = null,
    session_history_copy: ?*gtk.Button = null,
    session_editor_scroll: ?*gtk.ScrolledWindow = null,
    session_editor_body: ?*gtk.Box = null,
    session_appserver_field: ?*gtk.Box = null,
    session_history_search: ?*gtk.Entry = null,
    session_history_more: ?*gtk.Button = null,
    end_engine: editor_interaction.Engine = .{},
    end_submission: u64 = 0,
    session_create_configuring: bool = false,
    session_create_window: ?*adw.Window = null,
    session_create_target: ?*gtk.Label = null,
    session_create_name: ?*gtk.Entry = null,
    session_create_directory: ?*gtk.Entry = null,
    session_create_command: ?*gtk.Entry = null,
    session_create_auto_restart: ?*gtk.CheckButton = null,
    session_create_command_label: ?*gtk.Label = null,
    session_create_submit: ?*gtk.Button = null,
    session_create_cancel: ?*gtk.Button = null,
    session_create_error: ?*gtk.Label = null,
    session_create_pending: bool = false,
    creation_request_id: ?[]u8 = null,
    creation_request_intent: ?[]u8 = null,
    session_create_kind: ?SessionCreateKind = null,
    session_create_machine: ?*gtk.DropDown = null,
    session_create_type: ?*gtk.DropDown = null,
    session_create_mode: ?*gtk.DropDown = null,
    session_create_mode_bar: ?*gtk.Box = null,
    session_create_new_button: ?*gtk.Button = null,
    session_create_resume_button: ?*gtk.Button = null,
    session_create_advanced: ?*gtk.Expander = null,
    session_create_appserver_label: ?*gtk.Label = null,
    session_create_appserver_row: ?*gtk.Box = null,
    session_create_name_label: ?*gtk.Label = null,
    session_create_directory_label: ?*gtk.Label = null,
    session_create_directory_row: ?*gtk.Box = null,
    session_create_resume_label: ?*gtk.Label = null,
    session_create_resume_id: ?*gtk.Entry = null,
    session_create_endpoint: ?*gtk.DropDown = null,
    session_create_endpoints: ?std.json.Parsed([]control.CodexEndpoint) = null,
    session_create_groups: ?std.json.Parsed([]control.SessionTargetGroup) = null,
    session_create_workspace_id: ?[]u8 = null,
    session_create_tab_id: ?[]u8 = null,
    session_create_target_id: ?[]u8 = null,
    lifecycle: shell_lifecycle.State = .{},
    rendering: bool = false,
    last_pane_click_id: ?[]u8 = null,
    last_pane_click_at_us: i64 = 0,
    pending_pane_action: ?PendingPaneAction = null,
    pending_pane_action_source: ?c_uint = null,
    pending_pane_summary_id: ?[]u8 = null,
    pending_pane_summary_source: ?c_uint = null,
    pending_pane_move: ?PendingPaneMove = null,
    pending_pane_move_source: ?c_uint = null,
    active_pane_drag: ?pane_interaction.PaneDrop = null,
    active_tab_drag: ?[]u8 = null,
    pending_tab_move_index: ?usize = null,
    active_drag_source: ?*gtk.DragSource = null,
    pane_pointer_down: bool = false,
    deferred_pointer_render: bool = false,
    suppress_pane_click: bool = false,
    pending_tab_selection_id: ?[]u8 = null,
    pending_tab_selection_source: ?c_uint = null,
    pane_summary_popover: ?*gtk.Popover = null,
    pane_buttons: std.ArrayList(PaneButtonRef) = .empty,
    tab_numbers: ?std.json.Parsed([]?usize) = null,
    tab_numbers_stamp: u64 = 0,
    map_popovers: std.ArrayList(*gtk.Popover) = .empty,
    // Borrowed from the card MenuButtons; never detach these manually.
    map_action_popovers: std.ArrayList(*gtk.Popover) = .empty,
    pending_map_render_source: ?c_uint = null,
    session_popovers: std.ArrayList(*gtk.Popover) = .empty,
    map_bodies: std.ArrayList(MapBodyRef) = .empty,
    pending_notice: ?std.json.Parsed(AttentionNotice) = null,
    located_pane_id: ?[]u8 = null,
    located_workspace_id: ?[]u8 = null,
    locate_pulse_pending: bool = false,
    locate_value: f64 = 1,
    locate_animation: ?*adw.Animation = null,
    locate_clock: ?*gdk.FrameClock = null,
    locate_paint_handler: c_ulong = 0,

    pub fn create(
        allocator: std.mem.Allocator,
        app: *Application,
        host_window: *Window,
        model: *control.Model,
        inbox_model: *inbox.Model,
        native_executor: ?*presentation_executor.Executor,
        action_fn: ActionFn,
        pane_drop_fn: PaneDropFn,
        action_context: ?*anyopaque,
        controller_id: u64,
    ) !*Controller {
        const self = try allocator.create(Controller);
        errdefer allocator.destroy(self);

        const controller_root = gtk.Box.new(.vertical, 0);
        controller_root.as(gtk.Widget).addCssClass(
            "polar-station-controller-root",
        );
        controller_root.as(gtk.Widget).setSizeRequest(
            layout_policy.layout_map_min_width,
            -1,
        );
        controller_root.as(gtk.Widget).setVisible(1);
        _ = controller_root.as(gobject.Object).refSink();
        const header = gtk.Box.new(.horizontal, 4);
        header.as(gtk.Widget).addCssClass("polar-tab-header");
        const header_actions = menuBox();
        const header_more = gtk.MenuButton.new();
        header_more.setIconName("view-more-symbolic");
        header_more.as(gtk.Widget).setTooltipText("Workspace actions");
        const header_popover = gtk.Popover.new();
        header_popover.setChild(header_actions.as(gtk.Widget));
        header_more.setPopover(header_popover);
        header.as(gtk.Widget).setMarginTop(5);
        header.as(gtk.Widget).setMarginBottom(5);
        header.as(gtk.Widget).setMarginStart(6);
        header.as(gtk.Widget).setMarginEnd(6);
        const title = adw.WindowTitle.new("Polar Station", "Connecting");
        title.as(gtk.Widget).setVisible(0);
        controller_root.append(title.as(gtk.Widget));

        const workspace_menu = gtk.MenuButton.new();
        workspace_menu.setCanShrink(1);
        workspace_menu.as(gtk.Widget).setTooltipText("Choose Workspace");
        const workspace_menu_content = gtk.Box.new(.horizontal, 5);
        const workspace_menu_label = label("Workspace", "heading");
        workspace_menu_label.setEllipsize(.end);
        workspace_menu_label.setMaxWidthChars(10);
        workspace_menu.as(gtk.Widget).setHexpand(1);
        const workspace_indicator = gtk.Image.newFromIconName(
            "view-sort-ascending-symbolic",
        );
        workspace_menu_content.append(workspace_menu_label.as(gtk.Widget));
        workspace_menu_content.append(workspace_indicator.as(gtk.Widget));
        workspace_menu.setChild(workspace_menu_content.as(gtk.Widget));
        const workspace_popover = gtk.Popover.new();
        const workspace_menu_box = menuBox();
        workspace_popover.setChild(workspace_menu_box.as(gtk.Widget));
        workspace_menu.setPopover(workspace_popover);
        _ = gtk.Popover.signals.closed.connect(workspace_popover, *gtk.Box, collapseArchived, workspace_menu_box, .{});
        header.append(workspace_menu.as(gtk.Widget));

        const rename_workspace = gtk.Button.newWithLabel("Rename Workspace");
        rename_workspace.setCanShrink(1);
        rename_workspace.as(gtk.Widget).setTooltipText("Rename Workspace");
        header_actions.append(rename_workspace.as(gtk.Widget));

        const connection_badge = gtk.Button.new();
        const connection_badge_content = gtk.Box.new(.vertical, 0);
        connection_badge.as(gtk.Widget).setSizeRequest(34, 34);
        connection_badge.as(gtk.Widget).setHalign(.center);
        connection_badge.as(gtk.Widget).setValign(.center);
        connection_badge.as(gtk.Widget).addCssClass("flat");
        const connection_status_image = gtk.Image.newFromIconName(
            "network-transmit-receive-symbolic",
        );
        const connection_label = label("SSH", "caption");
        connection_label.setXalign(0.5);
        connection_badge_content.append(connection_status_image.as(gtk.Widget));
        connection_badge_content.append(connection_label.as(gtk.Widget));
        connection_badge.setChild(connection_badge_content.as(gtk.Widget));
        header.append(connection_badge.as(gtk.Widget));
        header.append(header_more.as(gtk.Widget));
        connection_label.as(gtk.Widget).setVisible(0);

        const add_tab = gtk.Button.newWithLabel("Add Tab");
        add_tab.setCanShrink(1);
        add_tab.as(gtk.Widget).setTooltipText("Add Tab");
        header_actions.append(add_tab.as(gtk.Widget));

        const refresh = gtk.Button.newWithLabel("Restore Saved Layout…");
        refresh.setCanShrink(1);
        refresh.as(gtk.Widget).setTooltipText("Restore Saved Layout…");
        const restore_popover = gtk.Popover.new();
        const restore_box = gtk.Box.new(.vertical, 8);
        restore_box.as(gtk.Widget).setMarginTop(12);
        restore_box.as(gtk.Widget).setMarginBottom(12);
        restore_box.as(gtk.Widget).setMarginStart(12);
        restore_box.as(gtk.Widget).setMarginEnd(12);
        const restore_title = label("Restore Saved Layout?", "heading");
        const restore_message = label(
            "Restore replaces tabs and panes that differ from the saved Layout. Save non-tmux work first. tmux Sessions keep running.",
            "caption",
        );
        restore_message.setWrap(1);
        restore_message.setMaxWidthChars(42);
        const restore_actions = gtk.Box.new(.horizontal, 6);
        const restore_cancel = gtk.Button.newWithLabel("Cancel");
        const restore_confirm = gtk.Button.newWithLabel("Restore Layout");
        restore_confirm.as(gtk.Widget).addCssClass("suggested-action");
        restore_actions.append(restore_cancel.as(gtk.Widget));
        restore_actions.append(restore_confirm.as(gtk.Widget));
        restore_box.append(restore_title.as(gtk.Widget));
        restore_box.append(restore_message.as(gtk.Widget));
        restore_box.append(restore_actions.as(gtk.Widget));
        restore_popover.setChild(restore_box.as(gtk.Widget));
        restore_popover.as(gtk.Widget).setParent(refresh.as(gtk.Widget));
        header_actions.append(refresh.as(gtk.Widget));

        const lifecycle = gtk.Button.new();
        const lifecycle_image = gtk.Image.newFromIconName(
            "media-playback-start-symbolic",
        );
        const lifecycle_content = gtk.Box.new(.horizontal, 6);
        lifecycle_content.append(lifecycle_image.as(gtk.Widget));
        lifecycle_content.append(label("Open or repair Workspace", "caption").as(gtk.Widget));
        lifecycle.setChild(lifecycle_content.as(gtk.Widget));
        lifecycle.setCanShrink(1);
        lifecycle.as(gtk.Widget).setTooltipText("Open or repair Workspace");
        lifecycle.as(gtk.Widget).addCssClass("suggested-action");
        header_actions.append(lifecycle.as(gtk.Widget));
        controller_root.append(header.as(gtk.Widget));

        const sessions_list = gtk.ListBox.new();
        sessions_list.setSelectionMode(.none);
        sessions_list.as(gtk.Widget).addCssClass("polar-sessions-list");
        const sessions_scroller = gtk.ScrolledWindow.new();
        sessions_scroller.setPolicy(.external, .automatic);
        sessions_scroller.setMinContentWidth(
            layout_policy.sessions_content_width,
        );
        sessions_scroller.setChild(sessions_list.as(gtk.Widget));
        sessions_scroller.as(gtk.Widget).setVexpand(1);

        const sessions_title = label("", "title-3");
        sessions_title.setEllipsize(.end);
        sessions_title.setMaxWidthChars(1);
        sessions_title.as(gtk.Widget).setHexpand(1);
        const sessions_refresh = gtk.Button.newFromIconName("view-refresh-symbolic");
        sessions_refresh.as(gtk.Widget).addCssClass("flat");
        const sessions_close = gtk.Button.newFromIconName("window-close-symbolic");
        sessions_close.as(gtk.Widget).addCssClass("flat");
        const sessions_header_spacer = gtk.Box.new(.horizontal, 0);
        sessions_header_spacer.as(gtk.Widget).setHexpand(1);
        const sessions_header = gtk.Box.new(.horizontal, 4);
        sessions_header.append(sessions_title.as(gtk.Widget));
        sessions_header.append(sessions_header_spacer.as(gtk.Widget));
        const new_session = gtk.Button.newFromIconName("list-add-symbolic");
        new_session.as(gtk.Widget).setTooltipText("New Session");
        connect(new_session, Controller, newLocalShellClicked, self);
        sessions_header.append(new_session.as(gtk.Widget));
        sessions_header.append(sessions_refresh.as(gtk.Widget));
        sessions_header.append(sessions_close.as(gtk.Widget));
        const sessions_subtitle = label("", "caption");
        sessions_subtitle.as(gtk.Widget).setVisible(0);
        sessions_subtitle.setWrap(1);
        sessions_subtitle.as(gtk.Widget).addCssClass("dim-label");

        const sessions_panel = gtk.Box.new(.vertical, 6);
        sessions_panel.as(gtk.Widget).setSizeRequest(
            layout_policy.sessions_content_width,
            -1,
        );
        sessions_panel.as(gtk.Widget).setVisible(1);
        sessions_panel.as(gtk.Widget).setVexpand(1);
        setMargins(
            sessions_panel.as(gtk.Widget),
            layout_policy.controller_section_margin,
        );
        sessions_panel.append(sessions_header.as(gtk.Widget));
        sessions_panel.append(sessions_subtitle.as(gtk.Widget));
        const sessions_search = gtk.Entry.new();
        sessions_search.setPlaceholderText("Search sessions");
        const session_types = gtk.StringList.new(null);
        // Each DropDown takes ownership of its StringList.
        for ([_][:0]const u8{ "All types", "Codex", "Claude", "Shell", "Command" }) |kind_name| session_types.append(kind_name);
        const sessions_type = gtk.DropDown.new(session_types.as(@import("gio").ListModel), null);
        const session_groups = gtk.StringList.new(null);
        for ([_][:0]const u8{ "By Host", "By Tab", "No grouping" }) |name| session_groups.append(name);
        const sessions_grouping = gtk.DropDown.new(session_groups.as(@import("gio").ListModel), null);
        const session_sort = gtk.StringList.new(null);
        for ([_][:0]const u8{ "Default order", "Name A–Z", "Name Z–A", "Recent activity" }) |name| session_sort.append(name);
        const sessions_sort = gtk.DropDown.new(session_sort.as(@import("gio").ListModel), null);
        const presentation = gtk.Box.new(.horizontal, 6);
        presentation.append(sessions_grouping.as(gtk.Widget));
        presentation.append(sessions_sort.as(gtk.Widget));
        const search_row = gtk.Box.new(.horizontal, 5);
        sessions_search.as(gtk.Widget).setHexpand(1);
        search_row.append(sessions_search.as(gtk.Widget));
        const filter = gtk.MenuButton.new();
        filter.setLabel("Filter");
        const filters = menuBox();
        const sessions_host_filter = gtk.ComboBoxText.new();
        const sessions_project_filter = gtk.ComboBoxText.new();
        for ([_]*gtk.Widget{ sessions_type.as(gtk.Widget), sessions_host_filter.as(gtk.Widget), sessions_project_filter.as(gtk.Widget) },
            [_][:0]const u8{ "Type", "Host", "Project" }) |field, name|
        {
            filters.append(label(name, "caption").as(gtk.Widget));
            filters.append(field);
        }
        const clear_filters = gtk.Button.newWithLabel("Clear filters");
        connect(clear_filters, Controller, clearSessionFilters, self);
        filters.append(clear_filters.as(gtk.Widget));
        const filter_popover = gtk.Popover.new();
        filter_popover.setChild(filters.as(gtk.Widget));
        filter.setPopover(filter_popover);
        search_row.append(filter.as(gtk.Widget));
        sessions_panel.append(search_row.as(gtk.Widget));
        const sessions_target = gtk.ComboBoxText.new();
        const target_row = gtk.Box.new(.horizontal, 6);
        const target_label = label("Target Tab", "caption");
        target_label.setWrap(0);
        target_row.append(target_label.as(gtk.Widget));
        sessions_target.as(gtk.Widget).setHexpand(1);
        target_row.append(sessions_target.as(gtk.Widget));
        for ([_]*gtk.ComboBoxText{ sessions_host_filter, sessions_project_filter, sessions_target }) |field| {
            _ = gtk.ComboBox.signals.changed.connect(field.as(gtk.ComboBox), *Controller, sessionsChoiceChanged, self, .{});
        }
        sessions_panel.append(presentation.as(gtk.Widget));
        const filter_chips = gtk.Box.new(.vertical, 3);
        sessions_panel.append(filter_chips.as(gtk.Widget));
        sessions_panel.append(target_row.as(gtk.Widget));
        for ([_]*gtk.DropDown{ sessions_grouping, sessions_sort }) |dropdown| {
            _ = gobject.Object.signals.notify.connect(dropdown.as(gobject.Object), *Controller, sessionsTypeChanged, self, .{ .detail = "selected" });
        }
        sessions_panel.append(sessions_scroller.as(gtk.Widget));
        sessions_panel.as(gtk.Widget).addCssClass("sidebar");

        const expanded_cards = layout_view.newExpandedCards();
        _ = expanded_cards.as(gobject.Object).refSink();
        const expanded_folded_cards = layout_view.newExpandedCards();
        _ = expanded_folded_cards.as(gobject.Object).refSink();
        const expanded_folded_header = gtk.Button.newWithLabel("Folded");
        _ = expanded_folded_header.as(gobject.Object).refSink();
        expanded_folded_header.as(gtk.Widget).setVisible(0);
        connect(expanded_folded_header, Controller, toggleFoldedTabs, self);
        const layout_box = gtk.Box.new(.vertical, layout_policy.layout_tab_spacing);
        layout_box.as(gtk.Widget).setHexpand(1);
        const compact_folded_header = gtk.Button.newWithLabel("Folded");
        compact_folded_header.as(gtk.Widget).setVisible(0);
        connect(compact_folded_header, Controller, toggleFoldedTabs, self);
        layout_box.append(compact_folded_header.as(gtk.Widget));
        setMargins(
            layout_box.as(gtk.Widget),
            layout_policy.layout_list_inset,
        );
        const layout_scroller = gtk.ScrolledWindow.new();
        layout_scroller.setPolicy(.external, .automatic);
        layout_scroller.setMaxContentWidth(
            layout_policy.layout_map_content_width,
        );
        layout_scroller.setPropagateNaturalWidth(0);
        layout_scroller.setChild(layout_box.as(gtk.Widget));
        layout_scroller.as(gtk.Widget).setSizeRequest(
            layout_policy.layout_map_outer_width,
            -1,
        );
        layout_scroller.as(gtk.Widget).setHexpand(1);
        layout_scroller.as(gtk.Widget).setVexpand(1);

        // One outer resize target, shared by every page.
        const width_resize_handle = gtk.Box.new(.vertical, 0);
        width_resize_handle.as(gtk.Widget).setSizeRequest(8, -1);
        width_resize_handle.as(gtk.Widget).setHalign(.end);
        width_resize_handle.as(gtk.Widget).setValign(.fill);
        width_resize_handle.as(gtk.Widget).setVexpand(1);
        width_resize_handle.as(gtk.Widget).setCursorFromName("col-resize");

        const layout_header = gtk.Box.new(.horizontal, 4);
        setMargins(layout_header.as(gtk.Widget), 10);
        const layout_title = label("Layout", "heading");
        layout_title.setWrap(0);
        layout_title.as(gtk.Widget).setValign(.center);
        layout_title.setEllipsize(.end);
        layout_title.as(gtk.Widget).setHexpand(1);
        layout_header.append(layout_title.as(gtk.Widget));
        const chat = gtk.Button.newFromIconName("chat-message-new-symbolic");
        chat.as(gtk.Widget).setTooltipText("New Chat (Ctrl+Shift+P)");
        chat.as(gtk.Widget).addCssClass("flat");
        _ = gtk.Button.signals.clicked.connect(chat, *Application, newChatClicked, app, .{});
        layout_header.append(chat.as(gtk.Widget));
        const layout_region = gtk.Box.new(.vertical, 0);
        layout_region.append(layout_header.as(gtk.Widget));
        layout_region.append(layout_scroller.as(gtk.Widget));
        const settings_page = try @import("settings_navigation.zig").Page.create(allocator);
        const settings_stack = gtk.Stack.new();
        settings_stack.as(gtk.Widget).setHexpand(1);
        settings_stack.as(gtk.Widget).setVexpand(1);
        settings_stack.setHhomogeneous(0); settings_stack.setVhomogeneous(0);
        _ = settings_stack.addNamed(layout_region.as(gtk.Widget), "layout");
        _ = settings_stack.addNamed(sessions_panel.as(gtk.Widget), "sessions");
        _ = settings_stack.addNamed(settings_page.root.as(gtk.Widget), "settings");
        settings_stack.setVisibleChildName("layout");

        const inbox_box = gtk.Box.new(.vertical, 10);
        setMargins(inbox_box.as(gtk.Widget), 12);
        const inbox_scroller = gtk.ScrolledWindow.new();
        inbox_scroller.setPolicy(.external, .never);
        inbox_scroller.setChild(inbox_box.as(gtk.Widget));
        inbox_scroller.as(gtk.Widget).setSizeRequest(340, -1);
        inbox_scroller.as(gtk.Widget).setVexpand(1);
        _ = settings_stack.addNamed(inbox_scroller.as(gtk.Widget), "inbox");

        const content = gtk.Box.new(.vertical, 0);
        content.as(gtk.Widget).setVexpand(1);
        content.append(settings_stack.as(gtk.Widget));
        controller_root.append(content.as(gtk.Widget));

        const sessions_button = gtk.ToggleButton.new();
        sessions_button.as(gtk.Widget).setSizeRequest(32, 32);
        sessions_button.as(gtk.Widget).setValign(.center);
        const sessions_control = iconLabelControl(
            "utilities-terminal-symbolic",
            "",
        );
        sessions_button.as(gtk.Button).setChild(
            sessions_control.content.as(gtk.Widget),
        );
        sessions_button.as(gtk.Button).setCanShrink(1);
        sessions_button.as(gtk.Widget).addCssClass("flat");
        sessions_button.as(gtk.Widget).setTooltipText("Show or hide Sessions");
        const mode_button = gtk.ToggleButton.new();
        const mode_control = iconLabelControl(
            "view-dual-symbolic",
            "",
        );
        mode_button.as(gtk.Button).setChild(
            mode_control.content.as(gtk.Widget),
        );
        mode_button.as(gtk.Button).setCanShrink(1);
        mode_button.as(gtk.Widget).addCssClass("flat");
        mode_button.as(gtk.Widget).setTooltipText("Layout");
        const resources = gtk.ToggleButton.new();
        const resources_control = iconLabelControl(
            "preferences-system-symbolic",
            "",
        );
        resources.as(gtk.Button).setChild(resources_control.content.as(gtk.Widget));
        resources.as(gtk.Button).setCanShrink(1);
        resources.as(gtk.Widget).addCssClass("flat");
        resources.as(gtk.Widget).setTooltipText("Settings");
        const iphone = gtk.ToggleButton.new();
        const iphone_control = iconLabelControl(
            "system-search-symbolic",
            "",
        );
        iphone.as(gtk.Button).setChild(iphone_control.content.as(gtk.Widget));
        iphone.as(gtk.Button).setCanShrink(1);
        iphone.as(gtk.Widget).addCssClass("flat");
        iphone.as(gtk.Widget).setTooltipText("Columbus");

        const more = gtk.MenuButton.new();
        const more_control = iconLabelControl(
            "view-more-symbolic",
            "",
        );
        more.setChild(more_control.content.as(gtk.Widget));
        more.setCanShrink(1);
        more.as(gtk.Widget).addCssClass("flat");
        const more_popover = gtk.Popover.new();
        const more_menu_box = menuBox();
        more_popover.setChild(more_menu_box.as(gtk.Widget));
        more.setPopover(more_popover);

        const footer = gtk.Box.new(.horizontal, 2);
        footer.as(gtk.Widget).addCssClass("polar-station-bottom-strip");
        footer.setHomogeneous(1);
        footer.as(gtk.Widget).setMarginTop(4);
        footer.as(gtk.Widget).setMarginBottom(4);
        footer.as(gtk.Widget).setMarginStart(3);
        footer.as(gtk.Widget).setMarginEnd(3);
        // Kept as a controller-owned action widget for shortcut state.
        layout_header.append(sessions_button.as(gtk.Widget));
        sessions_button.as(gtk.Widget).setVisible(0);
        mode_button.as(gtk.Widget).setHexpand(1);
        resources.as(gtk.Widget).setHexpand(1);
        iphone.as(gtk.Widget).setHexpand(1);
        more.as(gtk.Widget).setHexpand(1);
        footer.append(mode_button.as(gtk.Widget));
        footer.append(iphone.as(gtk.Widget));
        footer.append(resources.as(gtk.Widget));
        footer.append(more.as(gtk.Widget));
        controller_root.append(footer.as(gtk.Widget));
        const controller_viewport = gtk.ScrolledWindow.new();
        controller_viewport.setPolicy(.external, .external);
        controller_viewport.setPropagateNaturalWidth(0);
        controller_viewport.setPropagateNaturalHeight(0);
        const workspace_stack = gtk.Stack.new();
        const workspace_chooser = menuBox();
        const sidebar_overlay = gtk.Overlay.new();
        sidebar_overlay.setChild(controller_root.as(gtk.Widget));
        sidebar_overlay.addOverlay(width_resize_handle.as(gtk.Widget));
        sidebar_overlay.setMeasureOverlay(width_resize_handle.as(gtk.Widget), 0);
        _ = workspace_stack.addNamed(sidebar_overlay.as(gtk.Widget), "bound");
        _ = workspace_stack.addNamed(workspace_chooser.as(gtk.Widget), "unbound");
        controller_viewport.setChild(workspace_stack.as(gtk.Widget));
        controller_viewport.as(gtk.Widget).setSizeRequest(
            layout_policy.layout_map_min_width,
            -1,
        );
        controller_viewport.as(gtk.Widget).setVisible(0);
        _ = controller_viewport.as(gobject.Object).refSink();
        controller_root.as(gobject.Object).unref();
        const css_display = host_window.as(gtk.Widget).getDisplay();
        const css_provider = gtk.CssProvider.new();
        css_provider.loadFromString(controller_css);
        gtk.StyleContext.addProviderForDisplay(
            css_display,
            css_provider.as(gtk.StyleProvider),
            gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 4,
        );
        errdefer {
            gtk.StyleContext.removeProviderForDisplay(
                css_display,
                css_provider.as(gtk.StyleProvider),
            );
            css_provider.unref();
        }

        self.* = .{
            .allocator = allocator,
            .app = app,
            .host_window = host_window,
            .model = model,
            .inbox_model = inbox_model,
            .native_executor = native_executor,
            .action_fn = action_fn,
            .pane_drop_fn = pane_drop_fn,
            .action_context = action_context,
            .controller_id = controller_id,
            .pane_content = controller_viewport.as(gtk.Widget),
            .workspace_stack = workspace_stack, .workspace_chooser = workspace_chooser,
            .css_display = css_display,
            .css_provider = css_provider,
            .window_title = title,
            .connection_status_image = connection_status_image,
            .connection_status_label = connection_label,
            .connection_badge = connection_badge,
            .workspace_menu = workspace_menu,
            .workspace_menu_label = workspace_menu_label,
            .workspace_menu_box = workspace_menu_box,
            .rename_workspace_button = rename_workspace,
            .add_tab_button = add_tab,
            .refresh_button = refresh,
            .restore_popover = restore_popover,
            .lifecycle_button = lifecycle,
            .lifecycle_image = lifecycle_image,
            .expanded_cards = expanded_cards,
            .expanded_folded_cards = expanded_folded_cards,
            .expanded_folded_header = expanded_folded_header,
            .compact_folded_header = compact_folded_header,
            .sessions_panel = sessions_panel,
            .sessions_title = sessions_title,
            .sessions_hint = sessions_subtitle,
            .sessions_search = sessions_search,
            .sessions_type = sessions_type,
            .sessions_grouping = sessions_grouping,
            .sessions_filter_menu = filter,
            .sessions_filter_chips = filter_chips,
            .sessions_target = sessions_target,
            .sessions_target_row = target_row,
            .sessions_sort = sessions_sort,
            .sessions_host_filter = sessions_host_filter,
            .sessions_project_filter = sessions_project_filter,
            .sessions_refresh_button = sessions_refresh,
            .sessions_close_button = sessions_close,
            .sessions_scroller = sessions_scroller,
            .sessions_list = sessions_list,
            .layout_scroller = layout_scroller,
            .width_resize_handle = width_resize_handle,
            .settings_page = settings_page,
            .settings_stack = settings_stack,
            .layout_box = layout_box,
            .inbox_scroller = inbox_scroller,
            .inbox_box = inbox_box,
            .sessions_button = sessions_button,
            .sessions_button_label = sessions_control.text,
            .mode_button = mode_button,
            .mode_button_label = mode_control.text,
            .resources_button = resources,
            .resources_image = resources_control.image,
            .resources_button_label = resources_control.text,
            .iphone_button = iphone,
            .iphone_button_label = iphone_control.text,
            .more_menu = more,
            .more_menu_label = more_control.text,
            .more_menu_box = more_menu_box,
        };
        host_window.as(gobject.Object).weakRef(hostWindowWeakNotify, self);

        self.width_preferences_store =
            width_preferences.Preferences.init(allocator) catch null;
        self.map_width = if (self.width_preferences_store) |*preferences|
            preferences.loadOrDefault(host_window.as(gtk.Widget).getWidth())
        else
            layout_policy.layout_map_max_width;
        self.width_drag_start = self.controllerWidth();
        self.layout_scroller.as(gtk.Widget).setSizeRequest(
            self.map_width,
            -1,
        );
        self.layout_scroller.setMaxContentWidth(
            layout_policy.layoutMapContentWidth(self.map_width),
        );

        connect(rename_workspace, Controller, renameWorkspaceClicked, self);
        connect(connection_badge, Controller, sshTargetClicked, self);
        connect(add_tab, Controller, addTabClicked, self);
        connect(refresh, Controller, refreshClicked, self);
        connect(restore_cancel, Controller, restoreCancelClicked, self);
        connect(restore_confirm, Controller, restoreConfirmClicked, self);
        connect(sessions_refresh, Controller, sessionsRefreshClicked, self);
        _ = gtk.Adjustment.signals.value_changed.connect(
            sessions_scroller.getVadjustment(), *Controller, sessionScrollChanged, self, .{},
        );
        connect(sessions_close, Controller, closeSessionsClicked, self);
        connect(lifecycle, Controller, lifecycleClicked, self);
        settings_page.open_context = self;
        settings_page.on_open = settingsOpened;
        _ = gtk.ToggleButton.signals.toggled.connect(resources, *Controller, resourcesClicked, self, .{});
        _ = gtk.ToggleButton.signals.toggled.connect(
            iphone,
            *Controller,
            inboxToggled,
            self,
            .{},
        );
        _ = gtk.ToggleButton.signals.toggled.connect(
            sessions_button,
            *Controller,
            sessionsToggled,
            self,
            .{},
        );
        _ = gtk.ToggleButton.signals.toggled.connect(
            mode_button,
            *Controller,
            layoutToggled,
            self,
            .{},
        );
        const width_drag = gtk.GestureDrag.new();
        _ = gtk.GestureDrag.signals.drag_begin.connect(
            width_drag,
            *Controller,
            widthResizeDragBegin,
            self,
            .{},
        );
        _ = gtk.GestureDrag.signals.drag_update.connect(
            width_drag,
            *Controller,
            widthResizeDragUpdate,
            self,
            .{},
        );
        _ = gtk.GestureDrag.signals.drag_end.connect(
            width_drag,
            *Controller,
            widthResizeDragEnd,
            self,
            .{},
        );
        self.width_resize_handle.as(gtk.Widget).addController(
            width_drag.as(gtk.EventController),
        );
        const key_controller = gtk.EventControllerKey.new();
        _ = gtk.EventControllerKey.signals.key_pressed.connect(
            key_controller,
            *Controller,
            keyPressed,
            self,
            .{},
        );
        controller_root.as(gtk.Widget).addController(
            key_controller.as(gtk.EventController),
        );

        self.applySidebarLayout(self.sessions_visible);
        self.render();
        _ = gtk.Editable.signals.changed.connect(sessions_search.as(gtk.Editable), *Controller, sessionsFilterChanged, self, .{});
        _ = gobject.Object.signals.notify.connect(sessions_type.as(gobject.Object), *Controller, sessionsTypeChanged, self, .{ .detail = "selected" });
        return self;
    }

    pub fn ownsHostWindow(self: *const Controller, window: *Window) bool {
        return self.host_alive and self.host_window == window;
    }

    fn newChatClicked(_: *gtk.Button, application: *Application) callconv(.c) void {
        @import("main.zig").showLgp(application);
    }
    pub fn performApplicationShortcut(
        self: *Controller,
        action: shortcuts.Action,
    ) bool {
        const projection = self.model.projection() orelse return false;
        switch (action) {
            .open_columbus, .open_inquiry, .insert_idea_node, .edit_idea_instruction, .quote_selection, .open_file_reference => return false,
            .resume_codex => {
                if (self.session_create_window) |window| {
                    if (window.as(gtk.Widget).getVisible() != 0) {
                        window.as(gtk.Window).present();
                        return true;
                    }
                }
                const target = if (self.native_executor) |executor| executor.quickCreateTarget(self.host_window) catch {
                    self.model.setLocalError("The current Tab is unavailable.");
                    self.render();
                    return true;
                } else return false;
                self.presentSessionCreateEditor(.codex_agent, if (target.source) |source| source.execution_target_id else projection.sessions.local_execution_target_id);
                if (self.session_create_mode) |mode| mode.setSelected(1);
                if (self.session_history_search) |search| _ = search.as(gtk.Widget).grabFocus();
            },
            .new_shell, .new_codex => {
                const target = if (self.native_executor) |executor| executor.quickCreateTarget(self.host_window) catch {
                    self.model.setLocalError("The current Tab is unavailable.");
                    return true;
                } else return false;
                self.presentSessionCreateEditor(if (action == .new_codex) .codex_agent else .local_shell, if (target.source) |source| source.execution_target_id else projection.sessions.local_execution_target_id);
            },
            .workspace_mode_toggle => {
                const projected = projection.action("workspace.mode.toggle") orelse
                    return false;
                if (!projected.enabled) return false;
                const selected_tab_id = self.nativeSelectedTabID() orelse return false;
                self.dispatch(.{ .toggle_display_mode = .{
                    .tab_id = selected_tab_id,
                } });
            },
            .new_workspace => {
                const projected = projection.action("workspace.create") orelse
                    return false;
                if (!projected.enabled) return false;
                self.presentNewWorkspaceEditor();
            },
            .rename_workspace => {
                const projected = projection.action("workspace.rename") orelse
                    return false;
                if (!projected.enabled) return false;
                self.presentRenameWorkspaceEditor();
            },
            .refresh_sessions => {
                if (!projection.sessions.refresh_action.enabled) return false;
                self.dispatch(.{ .invoke_action = .{
                    .action_id = projection.sessions.refresh_action.id,
                } });
            },
            else => return false,
        }
        return true;
    }

    pub fn deinit(self: *Controller) void {
        self.map_rows.close();
        if (self.tab_numbers) |numbers| numbers.deinit();
        if (self.host_alive and self.workspace_manager != null) self.host_window.setExpandedWorkspaceLayout(null);
        self.settings_page.deinit();
        if(self.idea_binding_pane) |v| self.allocator.free(v);
        if(self.idea_binding_view) |v| self.allocator.free(v);
        self.chooser_inputs.deinit(self.allocator);
        self.editor_engine.deinit();
        self.end_engine.deinit();
        if (self.editor_history_json) |v| self.allocator.free(v);
        if (self.editor_detail_json) |v| self.allocator.free(v);
        self.header_inputs.deinit(self.allocator);
        self.workspace_menu_inputs.deinit(self.allocator);
        self.bottom_inputs.deinit(self.allocator);
        self.more_inputs.deinit(self.allocator);
        var collapsed_keys = self.collapsed_session_groups.keyIterator();
        while (collapsed_keys.next()) |key| self.allocator.free(key.*);
        self.collapsed_session_groups.deinit(self.allocator);
        self.sessions_inputs.deinit(self.allocator);
        self.map_inputs.deinit(self.allocator);
        self.map_rows.close();
        self.inbox_inputs.deinit(self.allocator);
        self.resetColumbus();
        for (self.inbox_filter_values) |value| if (value) |v| self.allocator.free(v);
        self.rendering = true; // Popover close signals must not schedule a new render.
        detachPopover(self.restore_popover);
        self.clearSessionLocate();
        self.cancelPaneDrag();
        self.cancelPendingPaneSummary();
        self.clearPendingPaneAction();
        self.clearPendingPaneMove();
        self.clearPendingTabSelection();
        self.clearSessionRows();
        self.sidebar_selection.deinit(self.allocator);
        self.session_rows.deinit(self.allocator);
        self.session_order.deinit(self.allocator);
        if (self.session_refresh_source) |id| _ = glib.Source.remove(id);
        if (self.session_scroll_source) |id| _ = glib.Source.remove(id);
        self.clearWorkspaceMap();
        self.layout_cards.deinit(self.allocator);
        self.expanded_cards.as(gobject.Object).unref();
        self.expanded_folded_cards.as(gobject.Object).unref();
        self.expanded_folded_header.as(gobject.Object).unref();
        if (self.pending_map_render_source) |source| _ = glib.Source.remove(source);
        self.map_action_popovers.deinit(self.allocator);
        self.clearRenameTarget();
        if (self.session_directory) |window| window.deinit();
        if (self.session_end) |window| window.deinit();
        if (self.rename_window) |window| {
            auxiliary.destroy(window);
        }
        if (self.connections) |window| {
            window.deinit();
            self.allocator.destroy(window);
        }
        if (self.workspace_manager) |manager| manager.deinit();
        if (self.ssh_target_window) |window| auxiliary.destroy(window);
        self.ssh_target_draft.deinit(self.allocator);
        if (self.new_workspace_window) |window| auxiliary.destroy(window);
        if (self.session_create_window) |window| auxiliary.destroy(window);
        if (self.creation_request_id) |value| self.allocator.free(value);
        if (self.creation_request_intent) |value| self.allocator.free(value);
        if (self.session_create_workspace_id) |value| self.allocator.free(value);
        if (self.session_create_tab_id) |value| self.allocator.free(value);
        if (self.session_create_target_id) |value| self.allocator.free(value);
        if (self.session_create_groups) |value| value.deinit();
        if (self.session_create_endpoints) |value| value.deinit();
        if (self.last_pane_click_id) |value| self.allocator.free(value);
        self.pane_buttons.deinit(self.allocator);
        self.map_popovers.deinit(self.allocator);
        self.session_popovers.deinit(self.allocator);
        self.map_bodies.deinit(self.allocator);
        gtk.StyleContext.removeProviderForDisplay(
            self.css_display,
            self.css_provider.as(gtk.StyleProvider),
        );
        self.css_provider.unref();
        if (self.editor.preferences_store) |*store| store.deinit();
        if (self.width_preferences_store) |*preferences| {
            preferences.deinit();
        }
        if (self.host_alive) {
            self.host_window.as(gobject.Object).weakUnref(
                hostWindowWeakNotify,
                self,
            );
            self.host_window.detachPolarStationPane(self.pane_content);
        }
        self.pane_content.as(gobject.Object).unref();
        const allocator = self.allocator;
        self.* = undefined;
        allocator.destroy(self);
    }

    pub fn toggle(self: *Controller) void {
        switch (self.lifecycle.toggleControlCenter()) {
            .create_and_show, .show_existing => self.show(),
            .hide_existing => self.hide(),
        }
    }

    pub fn show(self: *Controller) void {
        if (!self.host_alive) return;
        if (self.lifecycle.control_center != .visible) {
            self.lifecycle.control_center = .visible;
        }
        // Initial render runs while hidden. Opening must not depend on the
        // next Host event, including after hide() released the previous view.
        if (self.active_tab == .layout and self.map_rows.handle == null) self.render();
        self.host_window.showPolarStationPane(
            self.pane_content,
            self.controllerWidth(),
        );
        self.host_window.as(gtk.Window).present();
        self.host_window.refreshStationShortcutHud();
    }

    pub fn toggleColumbusSearch(self: *Controller) void {
        if (shortcuts.controlCenterPageShortcutCloses(self.isVisible(), self.active_tab == .inbox)) {
            self.hide();
            return;
        }
        self.columbus_focus_requested = true;
        self.presentInboxSummary();
        self.focusColumbusIfRequested();
    }

    fn focusColumbusIfRequested(self: *Controller) void {
        if (!self.columbus_focus_requested or self.active_tab != .inbox or !self.isVisible()) return;
        const search = self.columbus_search orelse return;
        if (search.as(gtk.Widget).grabFocus() != 0) self.columbus_focus_requested = false;
    }

    pub fn presentInboxSummary(self: *Controller) void {
        self.selectTab(.inbox);
        self.show();
    }

    pub fn hide(self: *Controller) void {
        self.columbus_focus_requested = false;
        self.closeColumbusExplorer();
        self.changeExpandedLayout(false, null);
        self.cancelPaneDrag();
        if (self.lifecycle.control_center == .absent) return;
        self.lifecycle.controlCenterHidden();
        self.map_rows.close();
        if (!self.host_alive) return;
        self.host_window.hidePolarStationPane(self.pane_content);
        self.host_window.refreshStationShortcutHud();
    }

    pub fn applyPresentationSettings(
        self: *Controller,
        layout_visible: bool,
        inbox_visible: bool,
        map_width: ?u16,
        inbox_width: ?u16,
        terminal_delivery_mode: []const u8,
        interface_text_scale_percent: u16,
    ) void {
        _ = layout_visible;
        _ = inbox_visible;
        _ = inbox_width;
        self.restorePanelVisibility();
        self.terminal_delivery_mode = if (std.mem.eql(u8, terminal_delivery_mode, "send")) .send else .insert;
        if (self.width_drag_pointer_start == null) {
            if (map_width != self.observed_map_width or !self.widths_observed) {
                const stored = if (self.width_preferences_store) |*preferences| preferences.loadWidth("map_width") else null;
                if (self.widths_observed or stored == null) if (map_width) |value| {
                    self.map_width = layout_policy.clampMapWidth(@intCast(value));
                    self.updateMapBodyGeometry();
                };
                self.observed_map_width = map_width;
            }
            self.widths_observed = true;
        }
        const css = std.fmt.allocPrintSentinel(
            self.allocator,
            "{s}\n.polar-station-controller-root {{ font-size: {d}%; }}",
            .{ controller_css, interface_text_scale_percent },
            0,
        ) catch null;
        if (css) |value| {
            defer self.allocator.free(value);
            self.css_provider.loadFromString(value);
        }
        self.inbox_scroller.as(gtk.Widget).setSizeRequest(
            self.map_width,
            -1,
        );
        self.applySidebarLayout(self.sessions_visible);
        self.render();
    }

    pub fn isVisible(self: *const Controller) bool {
        return self.lifecycle.control_center == .visible;
    }

    pub fn isHostedBy(self: *const Controller, window: *Window) bool {
        return self.host_alive and
            @intFromPtr(self.host_window) == @intFromPtr(window);
    }

    pub fn isOrphaned(self: *const Controller) bool {
        return !self.host_alive;
    }

    pub fn render(self: *Controller) void {
        const trace = @import("../../../polar_station_trace.zig");
        const call = trace.beginCall(61, self.controller_id);
        defer trace.endCall(62, self.controller_id, call);
        if (self.rendering) {
            if (self.pending_map_render_source == null) {
                self.pending_map_render_source = glib.idleAdd(mapActionRender, self);
            }
            return;
        }
        if (self.pane_pointer_down or self.active_pane_drag != null or self.active_tab_drag != null) {
            self.deferred_pointer_render = true;
            return;
        }
        self.deferred_pointer_render = false;
        self.rendering = true;
        defer self.rendering = false;

        self.refreshSshTargetRecovery();
        if (self.connections) |window| {
            if (self.model.projection()) |p| window.update(p.connections);
        }

        if (self.native_executor) |executor| {
            if (executor.nativeWorkspaceSnapshot() == null) {
                self.renderWorkspaceChooser(executor);
                return;
            }
        }
        self.workspace_stack.setVisibleChildName("bound");
        const projection = self.model.projection() orelse {
            self.window_title.setSubtitle(
                if (self.model.connection == .unavailable)
                    "Host unavailable"
                else
                    "Loading Workspace",
            );
            self.renderLoading();
            return;
        };
        self.restorePanelVisibility();
        const bound_executor = self.native_executor orelse return;
        const snapshot = bound_executor.nativeWorkspaceSnapshot() orelse return;

        self.window_title.setSubtitle("Control Center");
        self.renderWorkspaceMenu(projection, &snapshot);
        // GTK owns composition; Host data cannot omit or reorder native regions.
        self.renderHeader(projection);
        self.queueSessionRefresh(projection);
        self.refreshEditorEndpoints(projection);
        if (self.located_pane_id) |id| {
            const executor = self.native_executor;
            if (executor == null or executor.?.nativePaneView(id) == null or !std.mem.eql(u8, self.located_workspace_id orelse "", snapshot.workspace_id)) self.clearSessionLocate();
        }
        const preview = self.sessions_visible and if (self.workspace_manager) |manager| manager.isPreview() else false;
        if (self.isVisible() and self.active_tab == .layout and !preview) {
            var native_arena = std.heap.ArenaAllocator.init(self.allocator);
            defer native_arena.deinit();
            if (bound_executor.nativeWorkspaceMap(native_arena.allocator(), &self.map_rows, self.model) catch null) |workspace_map| {
                self.renderWorkspaceMap(&workspace_map);
            }
        } else self.map_rows.close();
        self.renderBottomBar(projection);
        self.renderInbox();
        self.focusColumbusIfRequested();
        self.renderMoreMenu(projection);
        self.resetLayoutHorizontalPosition();
    }

    fn resetLayoutHorizontalPosition(self: *Controller) void {
        self.layout_scroller.getHadjustment().setValue(0);
    }

    fn renderLoading(self: *Controller) void {
        self.connection_status_image.setFromIconName(
            "network-offline-symbolic",
        );
        self.connection_status_image.as(gtk.Widget).setTooltipText(
            "SSH target status is loading",
        );

        self.header_inputs.deinit(self.allocator);
        self.workspace_menu_inputs.deinit(self.allocator);
        self.bottom_inputs.deinit(self.allocator);
        self.more_inputs.deinit(self.allocator);
        self.sessions_inputs.deinit(self.allocator);
        self.map_inputs.deinit(self.allocator);
        self.map_rows.close();
        self.inbox_inputs.deinit(self.allocator);
        self.resetColumbus();
        self.clearWorkspaceMap();
        clearBox(self.inbox_box);
        self.clearSessionRows();
        clearBox(self.workspace_menu_box);
        clearBox(self.more_menu_box);
        self.applySidebarLayout(false);
        self.sessions_button.setActive(0);
        self.add_tab_button.as(gtk.Widget).setSensitive(0);
        self.refresh_button.as(gtk.Widget).setSensitive(0);
        self.lifecycle_button.as(gtk.Widget).setVisible(0);
        self.mode_button.as(gtk.Widget).setSensitive(0);
        self.resources_button.as(gtk.Widget).setSensitive(1);
        self.iphone_button.as(gtk.Widget).setSensitive(0);
        self.connection_badge.as(gtk.Widget).setSensitive(1);
        self.connection_status_label.setLabel("SSH");
        self.connection_status_image.setFromIconName(
            if (self.model.connection == .unavailable or self.model.last_error != null)
                "network-error-symbolic"
            else
                "view-refresh-symbolic",
        );
        self.connection_status_image.as(gtk.Widget).removeCssClass("success");
        self.connection_status_image.as(gtk.Widget).removeCssClass("warning");
        self.connection_status_image.as(gtk.Widget).removeCssClass("error");
        self.connection_status_image.as(gtk.Widget).addCssClass(
            if (self.model.connection == .unavailable or self.model.last_error != null)
                "error"
            else
                "warning",
        );
        const loading_tooltip = self.allocator.dupeSentinel(
            u8,
            self.model.last_error orelse "SSH target status is loading", 0) catch return;
        defer self.allocator.free(loading_tooltip);
        self.connection_badge.as(gtk.Widget).setTooltipText(
            loading_tooltip,
        );
    }

    fn appendRestoreWorkspace(self: *Controller, box: *gtk.Box, id: []const u8, name: []const u8) void {
        const button = gtk.Button.new();
        const restore_title = std.fmt.allocPrint(self.allocator, "Restore {s}", .{name}) catch return;
        defer self.allocator.free(restore_title);
        setButtonLabel(self.allocator, button, restore_title) catch return;
        setWidgetName(self.allocator, button.as(gtk.Widget), id) catch return;
        connect(button, Controller, restoreWorkspaceClicked, self);
        box.append(button.as(gtk.Widget));
    }
    fn restoreWorkspaceClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const id = std.mem.span(button.as(gtk.Widget).getName());
        self.dispatch(.{ .invoke_action = .{ .action_id = "workspace.unarchive", .confirmation_id = id } });
    }
    fn renderWorkspaceChooser(self: *Controller, executor: *presentation_executor.Executor) void {
        const catalog = executor.nativeWorkspaceCatalog() orelse return;
        self.workspace_stack.setVisibleChildName("unbound");
        if (!self.isVisible()) self.show();
        if (!self.chooser_inputs.changed(self.allocator, .{ .catalog = catalog, .error_message = self.model.last_error })) return;
        clearBox(self.workspace_chooser);
        const title = gtk.Label.new("Open Workspace");
        self.workspace_chooser.append(title.as(gtk.Widget));
        for (catalog.workspaces) |workspace| {
            if (catalog.isArchived(workspace.workspace_id)) continue;
            const button = gtk.Button.new();
            setButtonLabel(self.allocator, button, workspace.workspace_name) catch return;
            setWidgetName(self.allocator, button.as(gtk.Widget), workspace.workspace_id) catch return;
            connect(button, Controller, workspaceClicked, self);
            self.workspace_chooser.append(button.as(gtk.Widget));
        }
        const create_button = gtk.Button.newWithLabel("New Workspace…");
        connect(create_button, Controller, newWorkspaceClicked, self);
        self.workspace_chooser.append(create_button.as(gtk.Widget));
        if (catalog.archived_workspace_ids.len > 0) {
            self.workspace_chooser.append(gtk.Label.new("Archived Workspaces").as(gtk.Widget));
            for (catalog.workspaces) |workspace| if (catalog.isArchived(workspace.workspace_id)) {
                self.appendRestoreWorkspace(self.workspace_chooser, workspace.workspace_id, workspace.workspace_name);
            };
        }
        if (self.model.last_error) |message| {
            const restore_title = ownedLabel(self.allocator, message, "error") catch return;
            self.workspace_chooser.append(restore_title.as(gtk.Widget));
        }
    }

    fn renderWorkspaceMenu(
        self: *Controller,
        projection: *const control.Projection,
        workspace_map: *const @import("workspace_rendering.zig").Snapshot,
    ) void {
        if (!self.workspace_menu_inputs.changed(self.allocator, .{ .name = workspace_map.workspace_name, .catalog = if (self.native_executor) |executor| executor.nativeWorkspaceCatalog() else null, .detach = projection.header.workspace_menu_detach_action, .delete = projection.action("workspace.archive"), .new_window = projection.action("workspace.window.new") })) return;
        clearBox(self.workspace_menu_box);
        setLabel(
            self.allocator,
            self.workspace_menu_label,
            workspace_map.workspace_name,
        ) catch {};
        if (self.native_executor) |executor| {
            if (executor.nativeWorkspaceCatalog()) |catalog| {
                for (catalog.workspaces) |workspace| {
                    if (catalog.isArchived(workspace.workspace_id)) continue;
                    self.appendWorkspaceChoice(
                        workspace.workspace_id,
                        workspace.workspace_name,
                        std.mem.eql(
                            u8,
                            workspace.workspace_id,
                            workspace_map.workspace_id,
                        ),
                    );
                }
                if (catalog.archived_workspace_ids.len > 0) {
                    const expander = gtk.Expander.new("+ Archived");
                    const rows = gtk.Box.new(.vertical, 4);
                    for (catalog.workspaces) |workspace| if (catalog.isArchived(workspace.workspace_id)) {
                        const button = gtk.Button.new();
                        setButtonLabel(self.allocator, button, workspace.workspace_name) catch continue;
                        setWidgetName(self.allocator, button.as(gtk.Widget), workspace.workspace_id) catch continue;
                        connect(button, Controller, workspacePreviewClicked, self);
                        rows.append(button.as(gtk.Widget));
                    };
                    expander.setChild(rows.as(gtk.Widget));
                    self.workspace_menu_box.append(expander.as(gtk.Widget));
                    _ = gobject.Object.signals.notify.connect(expander.as(gobject.Object), *gtk.Expander, archiveExpanded, expander, .{ .detail = "expanded" });
                }
            } else {}
        } else {
            // Workspace choices are native-only; no Host fallback.
        }
        if (projection.action("workspace.window.new")) |action| {
            const button = gtk.Button.new();
            const title = ownedLabel(self.allocator, action.label, "caption") catch return;
            button.setChild(title.as(gtk.Widget));
            renderActionState(self.allocator, button, action);
            connect(button, Controller, newWorkspaceWindowClicked, self);
            self.workspace_menu_box.append(button.as(gtk.Widget));
        }

        if (projection.header.workspace_menu_detach_action) |*action| {
            const close = gtk.Button.new();
            setButtonLabel(self.allocator, close, action.label) catch return;
            connect(close, Controller, detachConfirmClicked, self);
            self.workspace_menu_box.append(close.as(gtk.Widget));
        }
    }

    fn appendWorkspaceConfirmedAction(self: *Controller, action: *const control.Action, comptime onConfirm: fn (*gtk.Button, *Controller) callconv(.c) void) void {
            const separator = gtk.Separator.new(.horizontal);
            self.workspace_menu_box.append(separator.as(gtk.Widget));

            const detach = gtk.MenuButton.new();
            const content = gtk.Box.new(.horizontal, 6);
            const icon = gtk.Image.newFromIconName("window-close-symbolic");
            const title = ownedLabel(self.allocator, action.label, "caption") catch return;
            content.append(icon.as(gtk.Widget));
            content.append(title.as(gtk.Widget));
            detach.setChild(content.as(gtk.Widget));
            renderMenuButtonState(self.allocator, detach, action);
            if (std.mem.eql(u8, action.id, "workspace.archive")) {
                const enabled = blk: {
                    const executor = self.native_executor orelse break :blk false;
                    var decision = executor.lifecycleDecision("inspect", null) catch break :blk false;
                    defer decision.deinit();
                    break :blk decision.value.can_archive;
                };
                detach.as(gtk.Widget).setSensitive(@intFromBool(enabled));
                if (!enabled) detach.as(gtk.Widget).setTooltipText("Keep at least one unarchived Workspace.");
            }

            if (action.confirmation) |confirmation| {
                const popover = gtk.Popover.new();
                const box = menuBox();
                const confirm_title = ownedLabel(
                    self.allocator,
                    confirmation.title,
                    "heading",
                ) catch return;
                const message = ownedLabel(
                    self.allocator,
                    confirmation.message,
                    "caption",
                ) catch return;
                const actions = gtk.Box.new(.horizontal, 6);
                const cancel = gtk.Button.newWithLabel("Cancel");
                const confirm_label = self.allocator.dupeSentinel(
                    u8,
                    confirmation.confirm_label, 0) catch return;
                defer self.allocator.free(confirm_label);
                const confirm = gtk.Button.newWithLabel(confirm_label);
                if (self.native_executor) |executor| if (executor.nativeWorkspaceSnapshot()) |snapshot| {
                    setWidgetName(self.allocator, confirm.as(gtk.Widget), snapshot.workspace_id) catch return;
                };
                actions.append(cancel.as(gtk.Widget));
                actions.append(confirm.as(gtk.Widget));
                box.append(confirm_title.as(gtk.Widget));
                if (self.native_executor) |executor| {
                    if (executor.nativeWorkspaceSnapshot()) |snapshot| {
                        const name = ownedLabel(self.allocator, snapshot.workspace_name, "heading") catch return;
                        box.append(name.as(gtk.Widget));
                    }
                }
                box.append(message.as(gtk.Widget));
                box.append(actions.as(gtk.Widget));
                popover.setChild(box.as(gtk.Widget));
                detach.setPopover(popover);
                connect(cancel, Controller, detachCancelClicked, self);
                connect(confirm, Controller, onConfirm, self);
            }
            self.workspace_menu_box.append(detach.as(gtk.Widget));
    }

    fn appendWorkspaceChoice(
        self: *Controller,
        workspace_id: []const u8,
        name: []const u8,
        selected: bool,
    ) void {
        const button = gtk.Button.newWithLabel("");
        setButtonLabel(self.allocator, button, name) catch {};
        setWidgetName(
            self.allocator,
            button.as(gtk.Widget),
            workspace_id,
        ) catch {};
        button.as(gtk.Widget).setTooltipText("Select Workspace");
        if (selected) button.as(gtk.Widget).addCssClass("suggested-action");
        connect(button, Controller, workspacePreviewClicked, self);
        self.workspace_menu_box.append(button.as(gtk.Widget));
        if (selected) {
            const selected_name = self.allocator.dupeSentinel(u8, name, 0) catch return;
            defer self.allocator.free(selected_name);
            self.workspace_menu_label.setLabel(selected_name);
        }
    }

    fn renderHeader(
        self: *Controller,
        projection: *const control.Projection,
    ) void {
        if (!self.header_inputs.changed(self.allocator, .{ .header = projection.header, .attention = projection.attention_badge })) return;
        setLabel(
            self.allocator,
            self.connection_status_label,
            projection.header.connection.label,
        ) catch {};
        self.connection_status_image.setFromIconName(
            if (std.mem.eql(
                u8,
                projection.header.connection.status,
                "offline",
            ))
                "network-error-symbolic"
            else if ((std.mem.eql(
                u8,
                projection.header.connection.status,
                "connected",
            ) or std.mem.eql(
                u8,
                projection.header.connection.status,
                "online",
            )) and projection.header.connection.route != null and std.mem.eql(
                u8,
                projection.header.connection.route.?,
                "lan",
            ))
                "network-workgroup-symbolic"
            else if ((std.mem.eql(
                u8,
                projection.header.connection.status,
                "connected",
            ) or std.mem.eql(
                u8,
                projection.header.connection.status,
                "online",
            )) and projection.header.connection.route != null and std.mem.eql(
                u8,
                projection.header.connection.route.?,
                "wan",
            ))
                "web-browser-symbolic"
            else if (std.mem.eql(
                u8,
                projection.header.connection.status,
                "connected",
            ) or std.mem.eql(
                u8,
                projection.header.connection.status,
                "online",
            ))
                "network-transmit-receive-symbolic"
            else if (std.mem.eql(
                u8,
                projection.header.connection.status,
                "connecting",
            ) or std.mem.eql(
                u8,
                projection.header.connection.status,
                "reconnecting",
            ) or std.mem.eql(
                u8,
                projection.header.connection.status,
                "recovering",
            ) or std.mem.eql(u8, projection.header.connection.status, "partial"))
                "view-refresh-symbolic"
            else if (std.mem.eql(
                u8,
                projection.header.connection.status,
                "inactive",
            ))
                "network-offline-symbolic"
            else
                "network-error-symbolic",
        );
        self.connection_status_image.as(gtk.Widget).removeCssClass("success");
        self.connection_status_image.as(gtk.Widget).removeCssClass("warning");
        self.connection_status_image.as(gtk.Widget).removeCssClass("error");
        if (std.mem.eql(
            u8,
            projection.header.connection.status,
            "connected",
        ) or std.mem.eql(
            u8,
            projection.header.connection.status,
            "online",
        )) {
            self.connection_status_image.as(gtk.Widget).addCssClass("success");
        } else if (std.mem.eql(
            u8,
            projection.header.connection.status,
            "connecting",
        ) or std.mem.eql(
            u8,
            projection.header.connection.status,
            "recovering",
        ) or std.mem.eql(u8, projection.header.connection.status, "partial")) {
            self.connection_status_image.as(gtk.Widget).addCssClass("warning");
        } else if (std.mem.eql(
            u8,
            projection.header.connection.status,
            "offline",
        )) {
            self.connection_status_image.as(gtk.Widget).addCssClass("error");
        }
        const connection_tooltip = self.allocator.dupeSentinel(
            u8,
            projection.header.connection.accessibility_label, 0) catch null;
        defer if (connection_tooltip) |text| self.allocator.free(text);
        if (connection_tooltip) |text| {
            self.connection_badge.as(gtk.Widget).setTooltipText(text);
        }
        self.connection_badge.as(gtk.Widget).removeCssClass("error");
        self.connection_badge.as(gtk.Widget).removeCssClass("warning");
        if (projection.attention_badge.unresolved_red > 0) {
            self.connection_badge.as(gtk.Widget).addCssClass("error");
        } else if (projection.attention_badge.unread_orange > 0) {
            self.connection_badge.as(gtk.Widget).addCssClass("warning");
        }
        renderActionState(
            self.allocator,
            self.rename_workspace_button,
            &projection.header.rename_action,
        );
        renderActionState(self.allocator, self.add_tab_button, &projection.header.add_tab);
        renderActionState(self.allocator, self.refresh_button, &projection.header.refresh);
        if (projection.header.lifecycle_action) |*action| {
            renderActionState(self.allocator, self.lifecycle_button, action);
            self.lifecycle_image.setFromIconName(
                if (action.enabled)
                    "media-playback-start-symbolic"
                else
                    "content-loading-symbolic",
            );
            self.lifecycle_button.as(gtk.Widget).setVisible(1);
            self.lifecycle_button.as(gtk.Widget).removeCssClass("suggested-action");
            if (action.role == .primary) {
                self.lifecycle_button.as(gtk.Widget).addCssClass("suggested-action");
            }
        } else {
            self.lifecycle_button.as(gtk.Widget).setVisible(0);
        }
    }

    fn sessionInteractionActive(widget: *gtk.Widget) bool {
        if (widget.getStateFlags().active or widget.hasCssClass("keyboard-activating") != 0) return true;
        var child = widget.getFirstChild();
        while (child) |current| : (child = current.getNextSibling()) {
            if (sessionInteractionActive(current)) return true;
        }
        return false;
    }

    const SessionListRow = struct {
        widget: *gtk.ListBoxRow,
        fingerprint: u64,
        wanted: bool = true,
        popover: ?*gtk.Popover = null,
        click_data: ?[]u8 = null,
    };

    const ScrollAnchor = struct {
        row: *gtk.Widget,
        offset: f64,
        original_value: f64,
        clock: *gdk.FrameClock,
        handler: c_ulong,
    };

    fn cancelSessionScrollAnchor(self: *Controller) void {
        const anchor = self.session_scroll_anchor orelse return;
        self.session_scroll_anchor = null;
        gobject.signalHandlerDisconnect(anchor.clock.as(gobject.Object), anchor.handler);
        anchor.clock.as(gobject.Object).unref();
        anchor.row.as(gobject.Object).unref();
    }

    fn captureSessionScrollAnchor(self: *Controller) void {
        if (self.session_scroll_anchor != null) return;
        const list = self.sessions_list.as(gtk.Widget);
        if (list.getMapped() == 0) return;
        const value = self.sessions_scroller.getVadjustment().getValue();
        if (value <= 0) return;
        const row = (self.sessions_list.getRowAtY(@intFromFloat(value)) orelse return).as(gtk.Widget);
        const clock = list.getFrameClock() orelse return;
        var x: f64 = 0;
        var y: f64 = 0;
        if (row.translateCoordinates(list, 0, 0, &x, &y) == 0) return;
        _ = row.as(gobject.Object).ref();
        _ = clock.as(gobject.Object).ref();
        self.session_scroll_anchor = .{
            .row = row,
            .offset = value - y,
            .original_value = value,
            .clock = clock,
            .handler = gdk.FrameClock.signals.after_paint.connect(clock, *Controller, restoreSessionScrollAnchor, self, .{ .after = true }),
        };
        clock.requestPhase(gdk.FrameClockPhase.flags_after_paint);
    }

    fn restoreSessionScrollAnchor(_: *gdk.FrameClock, self: *Controller) callconv(.c) void {
        const anchor = self.session_scroll_anchor orelse return;
        const list = self.sessions_list.as(gtk.Widget);
        var x: f64 = 0;
        var y: f64 = 0;
        const value = if (anchor.row.getParent() == list and
            anchor.row.translateCoordinates(list, 0, 0, &x, &y) != 0)
            y + anchor.offset
        else
            anchor.original_value;
        self.cancelSessionScrollAnchor();
        const adjustment = self.sessions_scroller.getVadjustment();
        adjustment.setValue(session_interaction.restoredScrollOffset(value, adjustment.getUpper(), adjustment.getPageSize()));
    }

    fn rowFingerprint(value: anytype) u64 {
        var stream = std.Io.Writer.Hashing(std.hash.Wyhash).initHasher(std.hash.Wyhash.init(0), &.{});
        std.json.Stringify.value(value, .{}, &stream.writer) catch unreachable;
        stream.writer.flush() catch unreachable;
        return stream.hasher.final();
    }

    fn retireSessionPopover(self: *Controller, slot: *SessionListRow) void {
        if (slot.click_data) |data| self.allocator.free(data);
        slot.click_data = null;
        const popover = slot.popover orelse return;
        slot.popover = null;
        for (self.session_popovers.items, 0..) |candidate, index| {
            if (candidate != popover) continue;
            _ = self.session_popovers.swapRemove(index);
            break;
        }
        detachPopover(popover);
    }

    fn claimSessionRow(self: *Controller, key: []const u8, fingerprint: u64) ?*SessionListRow {
        if (self.session_rows.getPtr(key)) |slot| {
            slot.wanted = true;
            self.session_order.append(self.allocator, slot.widget) catch return null;
            if (slot.fingerprint == fingerprint) return null;
            self.retireSessionPopover(slot);
            slot.fingerprint = fingerprint;
            return slot;
        }
        if (self.session_structure_locked) {
            self.session_structure_pending = true;
            return null;
        }
        self.session_order.ensureUnusedCapacity(self.allocator, 1) catch return null;
        const owned = self.allocator.dupe(u8, key) catch return null;
        const entry = self.session_rows.getOrPut(self.allocator, owned) catch {
            self.allocator.free(owned);
            return null;
        };
        entry.value_ptr.* = .{ .widget = gtk.ListBoxRow.new(), .fingerprint = fingerprint };
        // Own a reference across moves and until removal from the list.
        _ = entry.value_ptr.widget.as(gobject.Object).refSink();
        self.session_order.appendAssumeCapacity(entry.value_ptr.widget);
        return entry.value_ptr;
    }

    fn attachSessionPopover(self: *Controller, slot: *SessionListRow, popover: *gtk.Popover) void {
        slot.popover = popover;
        self.session_popovers.append(self.allocator, popover) catch {};
    }

    fn finishSessionRows(self: *Controller) void {
        if (self.session_structure_locked) {
            var iter = self.session_rows.valueIterator();
            while (iter.next()) |slot| if (!slot.wanted) {
                self.session_structure_pending = true;
                break;
            };
            for (self.session_order.items, 0..) |row, position| {
                if (row.getIndex() != @as(c_int, @intCast(position))) self.session_structure_pending = true;
            }
            return;
        }
        var remove: std.ArrayList([]const u8) = .empty;
        defer remove.deinit(self.allocator);
        var iter = self.session_rows.iterator();
        while (iter.next()) |entry| {
            if (!entry.value_ptr.wanted) remove.append(self.allocator, entry.key_ptr.*) catch {};
        }
        var structure_changed = remove.items.len != 0;
        if (!structure_changed) for (self.session_order.items, 0..) |row, position| {
            if (row.getIndex() == @as(c_int, @intCast(position))) continue;
            structure_changed = true;
            break;
        };
        if (structure_changed) self.captureSessionScrollAnchor();
        for (remove.items) |key| {
            var old = self.session_rows.fetchRemove(key) orelse continue;
            self.retireSessionPopover(&old.value);
            const row = old.value.widget;
            if (row.as(gtk.Widget).getParent() != null) self.sessions_list.remove(row.as(gtk.Widget));
            row.as(gobject.Object).unref();
            self.allocator.free(old.key);
        }
        if (structure_changed) self.moveSingleSessionRow();
        for (self.session_order.items, 0..) |row, position| {
            self.placeSessionRow(row, @intCast(position));
        }
    }

    fn placeSessionRow(self: *Controller, row: *gtk.ListBoxRow, index: c_int) void {
        if (row.getIndex() == index) return;
        if (row.as(gtk.Widget).getParent() != null) self.sessions_list.remove(row.as(gtk.Widget));
        self.sessions_list.insert(row.as(gtk.Widget), index);
    }

    fn moveSingleSessionRow(self: *Controller) void {
        const rows = self.session_order.items;
        for (rows, 0..) |row, position| {
            const expected: c_int = @intCast(position);
            const current = row.getIndex();
            if (current == expected) continue;
            if (current < expected) return;
            const current_position: usize = @intCast(current);
            if (current_position >= rows.len) return;
            // Moving one Session later shifts a contiguous run one slot forward.
            if (current == expected + 1) {
                const displaced = self.sessions_list.getRowAtIndex(expected) orelse return;
                for (rows[position + 1 ..], position + 1..) |next, next_position| {
                    const next_index: c_int = @intCast(next_position);
                    if (next == displaced) {
                        self.placeSessionRow(displaced, next_index);
                        return;
                    }
                    if (next.getIndex() != next_index + 1) break;
                }
            }
            // Moving one Session earlier shifts the intervening rows back one slot.
            for (rows[position + 1 .. current_position + 1], position..) |shifted, original| {
                if (shifted.getIndex() != @as(c_int, @intCast(original))) return;
            }
            self.placeSessionRow(row, expected);
            return;
        }
    }

    fn queueSessionRefresh(self: *Controller, projection: *const control.Projection) void {
        if (!self.sessions_visible) return;
        if (self.session_rows.count() == 0) {
            self.renderSessions(projection);
        } else if (self.session_refresh_source == null) {
            self.session_refresh_source = glib.timeoutAdd(200, sessionRefreshReady, self);
        }
    }

    fn sessionRefreshReady(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(data orelse return 0));
        self.session_refresh_source = null;
        self.session_structure_locked = glib.getMonotonicTime() - self.session_scroll_at < 120_000;
        defer self.session_structure_locked = false;
        if (self.model.projection()) |projection| self.renderSessions(projection);
        if (self.session_structure_pending and self.session_scroll_source == null)
            self.session_scroll_source = glib.timeoutAdd(120, sessionScrollSettled, self);
        return 0;
    }

    fn sessionScrollChanged(_: *gtk.Adjustment, self: *Controller) callconv(.c) void {
        self.session_scroll_at = glib.getMonotonicTime();
        if (!self.session_structure_pending) return;
        if (self.session_scroll_source) |id| _ = glib.Source.remove(id);
        self.session_scroll_source = glib.timeoutAdd(120, sessionScrollSettled, self);
    }

    fn sessionScrollSettled(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(data orelse return 0));
        self.session_scroll_source = null;
        if (self.session_structure_pending) self.refreshSessionFilters();
        return 0;
    }

    fn renderSessions(
        self: *Controller,
        projection: *const control.Projection,
    ) void {
        self.syncConversationRows(projection);
        // Retain the row that owns an active context menu, including its close
        // transition. Its closed signal reconciles the newest cached projection.
        for (self.session_popovers.items) |popover| {
            if (popover.as(gtk.Widget).getVisible() != 0 or
                popover.as(gtk.Widget).getMapped() != 0) return;
        }
        if (!self.sessions_visible) return;
        // GtkButton activation may finish on a later frame (including AT-SPI).
        // Rebuilding its row before clicked is emitted silently drops the action.
        if (sessionInteractionActive(self.sessions_list.as(gtk.Widget))) return;
        if (!self.sessions_inputs.changed(self.allocator, .{
            .query = std.mem.span(self.sessions_search.as(gtk.Editable).getText()),
            .type_filter = self.sessions_type.getSelected(),
            .sessions = projection.sessions,
            .groups = projection.session_groups,
            .agents = projection.agent_sessions,
            .endpoints = projection.codex_endpoints,
            .workspace = if (self.native_executor) |executor| executor.nativeWorkspaceSnapshot() else null,
        })) return;
        self.renderSessionChoices(projection);
        self.sessions_target_row.as(gtk.Widget).setVisible(@intFromBool(self.sessions_grouping.getSelected() != 1));
        setLabel(
            self.allocator,
            self.sessions_title,
            projection.sessions.title,
        ) catch {};
        renderActionState(
            self.allocator,
            self.sessions_refresh_button,
            &projection.sessions.refresh_action,
        );
        renderActionState(
            self.allocator,
            self.sessions_close_button,
            &projection.sessions.close_action,
        );
        self.sessions_button.setActive(@intFromBool(self.sessions_visible));
        self.session_order.clearRetainingCapacity();
        var previous = self.session_rows.valueIterator();
        while (previous.next()) |slot| slot.wanted = false;
        self.session_structure_pending = false;
        self.rendered_session_count = 0;
        if (self.sessions_grouping.getSelected() == 1) {
            self.appendSessionsByTab(projection);
        } else if (self.sessions_grouping.getSelected() == 2) {
            self.appendMixedSessions(projection, .all);
        } else {
            var arena = std.heap.ArenaAllocator.init(self.allocator);
            defer arena.deinit();
            const alloc = arena.allocator();
            const agents = self.prepareAgentCatalog(projection, alloc);
            for (projection.session_groups) |group| {
                if (!self.matchesSessionHost(group.id, group.title)) continue;
                const terminals = self.matchingMixedSessions(projection, .{ .host = group.id }, alloc);
                self.appendHostSessions(projection, group, agents, terminals, alloc);
            }
        }
        if (self.rendered_session_count == 0 and (self.isFilteringSessions() or self.sessions_grouping.getSelected() == 2)) {
            self.appendSessionNotice("empty", "No matching Sessions");
        }
        self.finishSessionRows();
        std.log.debug(
            "Control Center sessions rendered rows={d} mapped={} has_first_row={}",
            .{
                projection.sessions.rows.len,
                self.sessions_panel.as(gtk.Widget).getMapped() != 0,
                self.sessions_list.as(gtk.Widget).getFirstChild() != null,
            },
        );
    }

    fn appendSessionNotice(self: *Controller, id: []const u8, message: []const u8) void {
        const key = std.fmt.allocPrint(self.allocator, "notice:{s}", .{id}) catch return;
        defer self.allocator.free(key);
        const slot = self.claimSessionRow(key, rowFingerprint(message)) orelse return;
        const notice = ownedLabel(self.allocator, message, "caption") catch return;
        notice.setWrap(1);
        slot.widget.setChild(notice.as(gtk.Widget));
    }

    const no_project = ":no-project";

    const SessionGroup = union(enum) { host: []const u8, tab: []const u8, other, all };

    fn matchesSessionGroup(self: *Controller, group: SessionGroup, target: []const u8, identities: []const control.SessionIdentity) bool {
        switch (group) {
            .host => |host| return std.mem.eql(u8, target, host),
            .all => return true,
            .tab, .other => {},
        }
        const executor = self.native_executor orelse return group == .other;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return group == .other;
        for (snapshot.tabs) |tab| {
            if (group == .tab and !std.mem.eql(u8, tab.id, group.tab)) continue;
            for (identities) |identity| {
                if (tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) != null) return group == .tab;
            }
        }
        return group == .other;
    }

    fn activeSessionChoice(combo: *gtk.ComboBoxText) []const u8 {
        return std.mem.span(combo.as(gtk.ComboBox).getActiveId()) orelse "";
    }

    fn isFilteringSessions(self: *const Controller) bool {
        return std.mem.span(self.sessions_search.as(gtk.Editable).getText()).len != 0 or
            self.sessions_type.getSelected() != 0 or activeSessionChoice(self.sessions_host_filter).len != 0 or
            activeSessionChoice(self.sessions_project_filter).len != 0;
    }

    fn sessionTargetTab(self: *const Controller) ?[]const u8 {
        const chosen = activeSessionChoice(self.sessions_target);
        if (chosen.len != 0) return chosen;
        return (self.native_executor orelse return null).nativeSelectedTabId();
    }

    fn matchesSessionHost(self: *Controller, host_id: []const u8, _: []const u8) bool {
        const selected = activeSessionChoice(self.sessions_host_filter);
        return selected.len == 0 or std.mem.eql(u8, selected, host_id);
    }

    fn matchesSessionProject(self: *Controller, project: ?[]const u8) bool {
        const selected = activeSessionChoice(self.sessions_project_filter);
        const path: []const u8 = project orelse "";
        if (std.mem.eql(u8, selected, no_project)) return path.len == 0;
        return selected.len == 0 or std.mem.eql(u8, selected, path);
    }

    fn appendSessionChoice(self: *Controller, combo: *gtk.ComboBoxText, id: []const u8, title: []const u8) void {
        const id_z = self.allocator.dupeSentinel(u8, id, 0) catch return;
        defer self.allocator.free(id_z);
        const title_z = self.allocator.dupeSentinel(u8, title, 0) catch return;
        defer self.allocator.free(title_z);
        combo.append(id_z, title_z);
    }

    fn renderSessionChoices(self: *Controller, projection: *const control.Projection) void {
        var hash = std.hash.Wyhash.init(0);
        for (projection.session_groups) |group| { hash.update(group.id); hash.update(group.title); }
        for (projection.agent_sessions) |agent| if (agent.metadata) |metadata| if (metadata.cwd) |path| { hash.update(path); };
        const workspace = if (self.native_executor) |executor| executor.nativeWorkspaceSnapshot() else null;
        if (workspace) |snapshot| {
            hash.update(snapshot.workspace_id);
            hash.update(snapshot.selected_tab_id);
            for (snapshot.tabs) |tab| { hash.update(tab.id); hash.update(tab.title); }
        }
        const signature = hash.final();
        if (self.sessions_choices_hash != signature) {
            self.sessions_choices_hash = signature;
            self.refreshing_session_choices = true;
            defer self.refreshing_session_choices = false;
            const combos = [_]*gtk.ComboBoxText{ self.sessions_host_filter, self.sessions_project_filter, self.sessions_target };
            var arena = std.heap.ArenaAllocator.init(self.allocator);
            defer arena.deinit();
            const alloc = arena.allocator();
            var previous: [3][:0]const u8 = undefined;
            var current_title: [:0]const u8 = "Current Tab";
            if (workspace) |snapshot| for (snapshot.tabs, 1..) |tab, number| {
                if (!std.mem.eql(u8, tab.id, snapshot.selected_tab_id)) continue;
                current_title = std.fmt.allocPrintSentinel(alloc, "{d} {s} · Current", .{ number, tab.title }, 0) catch current_title;
                break;
            };
            for (combos, &previous, [_][:0]const u8{ "All Hosts", "All projects", current_title }) |combo, *saved, title| {
                saved.* = alloc.dupeSentinel(u8, activeSessionChoice(combo), 0) catch return;
                combo.removeAll();
                combo.append("", title);
            }
            for (projection.session_groups) |group| self.appendSessionChoice(self.sessions_host_filter, group.id, group.title);
            var projects: std.StringHashMapUnmanaged(void) = .empty;
            for (projection.agent_sessions) |agent| {
                const metadata = agent.metadata orelse continue;
                const path = metadata.cwd orelse continue;
                if (path.len == 0) continue;
                const item = projects.getOrPut(alloc, path) catch continue;
                if (!item.found_existing) self.appendSessionChoice(self.sessions_project_filter, path, std.fs.path.basename(path));
            }
            if (workspace) |snapshot| for (snapshot.tabs, 1..) |tab, number| {
                const title = std.fmt.allocPrint(alloc, "{d} {s}", .{ number, tab.title }) catch continue;
                self.appendSessionChoice(self.sessions_target, tab.id, title);
            };
            self.appendSessionChoice(self.sessions_project_filter, no_project, "No project");
            for (combos, previous, 0..) |combo, saved, index| {
                if (saved.len == 0) {
                    combo.as(gtk.ComboBox).setActive(0);
                } else if (combo.as(gtk.ComboBox).setActiveId(saved) == 0) {
                    self.appendSessionChoice(combo, saved, if (index == 2) "Target Tab closed" else saved);
                    _ = combo.as(gtk.ComboBox).setActiveId(saved);
                }
            }
        }

        clearBox(self.sessions_filter_chips);
        const types = [_][]const u8{ "", "Codex", "Claude", "Shell", "Command" };
        const kind = self.sessions_type.getSelected();
        const project = activeSessionChoice(self.sessions_project_filter);
        var count: usize = 0;
        const selected_host = activeSessionChoice(self.sessions_host_filter);
        var host_label = selected_host;
        for (projection.session_groups) |group| {
            if (!std.mem.eql(u8, group.id, selected_host)) continue;
            host_label = group.title;
            break;
        }
        for ([_][]const u8{
            if (kind < types.len) types[kind] else "",
            host_label,
            if (std.mem.eql(u8, project, no_project)) "No project" else if (project.len != 0) std.fs.path.basename(project) else "",
        }, [_][:0]const u8{ "type", "host", "project" }) |value, key| {
            if (value.len == 0) continue;
            count += 1;
            const title = std.fmt.allocPrintSentinel(self.allocator, "{s} ×", .{value}, 0) catch continue;
            defer self.allocator.free(title);
            const chip = gtk.Button.newWithLabel(title);
            chip.as(gtk.Widget).addCssClass("pill");
            chip.as(gtk.Widget).setHalign(.start);
            chip.as(gtk.Widget).setName(key);
            connect(chip, Controller, clearSessionChip, self);
            self.sessions_filter_chips.append(chip.as(gtk.Widget));
        }
        const text = if (count == 0) null else std.fmt.allocPrintSentinel(self.allocator, "Filter {d}", .{count}, 0) catch null;
        defer if (text) |shown| self.allocator.free(shown);
        self.sessions_filter_menu.setLabel(text orelse "Filter");
    }

    fn clearSessionChip(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const key = std.mem.span(button.as(gtk.Widget).getName());
        if (std.mem.eql(u8, key, "type")) self.sessions_type.setSelected(0)
        else if (std.mem.eql(u8, key, "host")) self.sessions_host_filter.as(gtk.ComboBox).setActive(0)
        else self.sessions_project_filter.as(gtk.ComboBox).setActive(0);
    }

    fn sessionsChoiceChanged(_: *gtk.ComboBox, self: *Controller) callconv(.c) void {
        if (!self.refreshing_session_choices) self.refreshSessionFilters();
    }

    fn appendSessionsByTab(self: *Controller, projection: *const control.Projection) void {
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const alloc = arena.allocator();
        const numbers = self.tabNumbers();
        if (self.native_executor) |executor| if (executor.nativeWorkspaceSnapshot()) |snapshot| {
            for ([_]bool{ false, true }) |folded| {
                for (snapshot.tabs, 0..) |tab, index| {
                    if (tab.folded != folded) continue;
                    const caption = tabLocationTitle(alloc, tab.title, folded, ordinalAt(numbers, index)) catch continue;
                    const title = if (std.mem.eql(u8, tab.id, snapshot.selected_tab_id))
                        std.fmt.allocPrint(alloc, "{s} · Current", .{caption}) catch continue
                    else
                        caption;
                    const key = std.fmt.allocPrint(alloc, "tab:{s}", .{tab.id}) catch continue;
                    self.appendTabSessionGroup(projection, key, title, .{ .tab = tab.id }, alloc);
                }
            }
        };
        var title: []const u8 = "Other sessions";
        if (self.native_executor) |executor| if (executor.nativeWorkspaceSnapshot()) |snapshot| {
            for (snapshot.tabs, 0..) |tab, index| {
                if (!std.mem.eql(u8, tab.id, self.sessionTargetTab() orelse "")) continue;
                const caption = tabLocationTitle(alloc, tab.title, tab.folded, ordinalAt(numbers, index)) catch break;
                title = std.fmt.allocPrint(alloc, "Other sessions · Add to {s}", .{caption}) catch title;
                break;
            }
        };
        self.appendTabSessionGroup(projection, "tab:other", title, .other, alloc);
    }

    fn appendTabSessionGroup(self: *Controller, projection: *const control.Projection, key: []const u8, title: []const u8, scope: SessionGroup, alloc: std.mem.Allocator) void {
        const rows = self.matchingMixedSessions(projection, scope, alloc);
        const expanded = self.isFilteringSessions() or !self.collapsed_session_groups.contains(key);
        self.session_group_start = self.session_order.items.len;
        self.catalogHeading(key, title, expanded, rows.len, false, true);
        if (expanded) self.appendMixedRows(rows, scope);
        self.endSessionGroup();
    }

    fn agentWorkspaceRank(self: *Controller, agent: control.AgentSession) usize {
        const executor = self.native_executor orelse return std.math.maxInt(usize);
        const workspace = executor.nativeWorkspaceSnapshot() orelse return std.math.maxInt(usize);
        var rank: usize = 0;
        for ([_]bool{ true, false }) |selected| {
            for (workspace.tabs) |tab| {
                if (std.mem.eql(u8, tab.id, workspace.selected_tab_id) != selected) continue;
                for (tab.panes) |pane| {
                    for (agent.terminals) |identity| {
                        if (std.mem.eql(u8, identity.execution_target_id, pane.execution_target_id) and std.mem.eql(u8, identity.tmux_session_id, pane.tmux_session_id)) return rank;
                    }
                    rank += 1;
                }
            }
        }
        return std.math.maxInt(usize);
    }

    fn catalogHeading(self: *Controller, key: []const u8, title: []const u8, expanded: bool, count: usize, host: bool, collapsible: bool) void {
        const slot = self.claimSessionRow(key, rowFingerprint(.{ title, expanded, count, host, collapsible })) orelse return;
        const inner = gtk.Box.new(.horizontal, 7);
        inner.as(gtk.Widget).setMarginStart(7);
        inner.as(gtk.Widget).setMarginEnd(9);
        if (collapsible) inner.append(gtk.Image.newFromIconName(if (expanded) "pan-down-symbolic" else "pan-end-symbolic").as(gtk.Widget));
        const caption = ownedLabel(self.allocator, title, "heading") catch return;
        caption.setEllipsize(.end);
        caption.setMaxWidthChars(1);
        caption.as(gtk.Widget).setHexpand(1);
        inner.append(caption.as(gtk.Widget));
        const text = std.fmt.allocPrint(self.allocator, "{d}", .{count}) catch return;
        defer self.allocator.free(text);
        const total = ownedLabel(self.allocator, text, "caption") catch return;
        total.as(gtk.Widget).addCssClass("dim-label");
        inner.append(total.as(gtk.Widget));
        const widget = slot.widget.as(gtk.Widget);
        widget.addCssClass(if (host) "polar-session-host" else "polar-session-group-head");
        if (collapsible) {
            const button = gtk.Button.new();
            button.as(gtk.Widget).addCssClass("flat");
            setWidgetName(self.allocator, button.as(gtk.Widget), key) catch return;
            const accessible = std.fmt.allocPrintSentinel(self.allocator, "{s} {s} ({d})", .{
                if (expanded) "▾" else "▸", title, count,
            }, 0) catch return;
            defer self.allocator.free(accessible);
            button.as(gtk.Widget).setTooltipText(accessible);
            button.setChild(inner.as(gtk.Widget));
            connect(button, Controller, sessionGroupClicked, self);
            slot.widget.setChild(button.as(gtk.Widget));
        } else {
            inner.as(gtk.Widget).setMarginTop(5);
            inner.as(gtk.Widget).setMarginBottom(5);
            slot.widget.setChild(inner.as(gtk.Widget));
        }
    }

    fn endSessionGroup(self: *Controller) void {
        const start = self.session_group_start orelse return;
        self.session_group_start = null;
        if (self.session_structure_locked) return;
        const group = self.session_order.items[start..];
        for (group, 0..) |row, index| {
            const widget = row.as(gtk.Widget);
            const tail = index + 1 == group.len;
            if (tail) widget.addCssClass("polar-session-group-tail")
            else widget.removeCssClass("polar-session-group-tail");
        }
    }

    fn applySessionGroupStyle(self: *Controller, slot: *SessionListRow) void {
        const row = slot.widget.as(gtk.Widget);
        if (self.session_group_start != null) row.addCssClass("polar-session-group-body")
        else row.removeCssClass("polar-session-group-body");
    }

    const PreparedAgents = struct {
        views: []const AgentCatalogView = &.{},
        order: []const usize = &.{},
        children: []const std.ArrayList(usize) = &.{},
    };

    fn prepareAgentCatalog(self: *Controller, projection: *const control.Projection, alloc: std.mem.Allocator) PreparedAgents {
        const agents = projection.agent_sessions;
        const View = AgentCatalogView;
        const views = alloc.alloc(View, agents.len) catch return .{};
        const ranks = alloc.alloc(?usize, agents.len) catch return .{};
        for (agents, 0..) |agent, i| {
            const rank = self.agentWorkspaceRank(agent);
            ranks[i] = if (rank == std.math.maxInt(usize)) null else rank;
        }
        const parsed = agent_catalog.project(alloc, .{
            .agents = agents, .groups = projection.session_groups, .ranks = ranks,
            .query = std.mem.span(self.sessions_search.as(gtk.Editable).getText()),
            .filter = @as([]const u8, switch (self.sessions_type.getSelected()) { 1 => "codex", 2 => "claude", 3 => "terminal", 4 => "command", else => "all" }),
        }) catch return .{};
        defer parsed.deinit();
        if (parsed.value.len != agents.len) return .{};
        for (parsed.value, 0..) |row, i| views[i] = .{
            .root = row.root, .parent = row.parent, .key = std.fmt.allocPrint(alloc, "agent:{s}", .{row.key}) catch return .{},
            .matches = row.matches and self.matchesAgentFilters(agents[i], projection.session_groups),
            .rank = row.rank orelse std.math.maxInt(usize),
        };
        const descriptors = alloc.alloc(agent_catalog.SessionEntry, agents.len) catch return .{};
        for (agents, descriptors) |agent, *descriptor| {
            const metadata = agent.metadata orelse control.CodexThreadMetadata{};
            descriptor.* = .{
                .title = agent.display_name, .identity = agent.thread_id, .summary = metadata.preview,
                .kind = "codex", .host = agent.execution_target_id, .project = metadata.cwd, .activity = metadata.updated_at,
            };
        }
        const order_result = agent_catalog.projectSessions(alloc, .{
            .rows = descriptors, .query = "", .host = "", .project = "", .kind = "", .sort = self.listSort(),
        }) catch return .{};
        defer order_result.deinit();
        const order = alloc.dupe(usize, order_result.value) catch return .{};
        const children = alloc.alloc(std.ArrayList(usize), views.len) catch return .{};
        @memset(children, .empty);
        for (order) |index| {
            const view = views[index];
            if (view.matches) if (view.parent) |parent| {
                children[parent].append(alloc, index) catch return .{};
            };
        }
        return .{ .views = views, .order = order, .children = children };
    }

    fn projectForAgent(agent: control.AgentSession) ?[]const u8 {
        const metadata = agent.metadata orelse return null;
        const path = metadata.cwd orelse return null;
        return if (path.len == 0) null else path;
    }

    fn appendHostSessions(self: *Controller, projection: *const control.Projection, group: control.SessionTargetGroup,
        prepared: PreparedAgents, terminals: []const ListEntry, alloc: std.mem.Allocator,
    ) void {
        const agents = projection.agent_sessions;
        const views = prepared.views;
        const Group = struct { count: usize = 0, referenced: bool = false, roots: std.ArrayList(usize) = .empty };
        var projects: std.StringHashMapUnmanaged(Group) = .empty;
        var unassigned = Group{ .count = terminals.len };
        var count = terminals.len;
        for (prepared.order) |index| {
            const view = views[index];
            if (!view.matches or !std.mem.eql(u8, agents[view.root].execution_target_id, group.id)) continue;
            count += 1;
            const project_group = if (projectForAgent(agents[view.root])) |path| blk: {
                const entry = projects.getOrPut(alloc, path) catch return;
                if (!entry.found_existing) entry.value_ptr.* = .{};
                break :blk entry.value_ptr;
            } else &unassigned;
            project_group.count += 1;
            project_group.referenced = project_group.referenced or view.rank != std.math.maxInt(usize);
            if (view.parent == null or !views[view.parent.?].matches)
                project_group.roots.append(alloc, index) catch return;
        }
        const host_key = std.fmt.allocPrint(alloc, "host:{s}", .{group.id}) catch return;
        const filtering = self.isFilteringSessions();
        if (filtering and count == 0 and group.message == null) return;
        const host_open = filtering or !self.collapsed_session_groups.contains(host_key);
        self.catalogHeading(host_key, group.title, host_open, count, true, true);
        if (!host_open) return;
        const names = alloc.alloc([]const u8, projects.count()) catch return;
        var iterator = projects.keyIterator();
        for (names) |*name| name.* = iterator.next().?.*;
        std.mem.sort([]const u8, names, {}, struct {
            fn less(_: void, lhs: []const u8, rhs: []const u8) bool {
                return std.mem.lessThan(u8, lhs, rhs);
            }
        }.less);
        for (names) |path| {
            const items = projects.get(path).?;
            self.appendProjectGroup(agents, prepared, alloc, group.id, path, std.fs.path.basename(path),
                items.count, items.referenced, items.roots.items, &.{});
        }
        if (unassigned.count > 0)
            self.appendProjectGroup(agents, prepared, alloc, group.id, no_project, "No project",
                unassigned.count, true, unassigned.roots.items, terminals);
        if (group.message) |message| {
            if (!std.mem.eql(u8, group.state, "empty") or count == 0)
                self.appendSessionNotice(group.id, message);
        }
    }

    fn appendProjectGroup(self: *Controller, agents: []const control.AgentSession, prepared: PreparedAgents, alloc: std.mem.Allocator,
        host: []const u8, path: []const u8, title: []const u8, count: usize, referenced: bool, roots: []const usize, terminals: []const ListEntry,
    ) void {
        const key = std.fmt.allocPrint(alloc, "catalog:{s} / {s}", .{host, path}) catch return;
        const filtering = self.isFilteringSessions();
        const expanded = filtering or (referenced != self.collapsed_session_groups.contains(key));
        self.session_group_start = self.session_order.items.len;
        defer self.endSessionGroup();
        self.catalogHeading(key, title, expanded, count, false, true);
        if (expanded) {
            if (roots.len != 0 and terminals.len != 0 and self.sessions_sort.getSelected() != 0) {
                const descriptors = alloc.alloc(agent_catalog.SessionEntry, roots.len + terminals.len) catch return;
                for (roots, descriptors[0..roots.len]) |root, *descriptor| {
                    descriptor.* = self.sessionDescriptor(.{ .agent = agents[root] }, .all);
                }
                for (terminals, descriptors[roots.len..]) |terminal, *descriptor| {
                    descriptor.* = self.sessionDescriptor(terminal, .all);
                }
                const order = agent_catalog.projectSessions(alloc, .{
                    .rows = descriptors, .query = "", .host = "", .project = "", .kind = "", .sort = self.listSort(),
                }) catch return;
                defer order.deinit();
                for (order.value) |index| {
                    if (index < roots.len) self.appendAgentTree(agents, prepared, roots[index], filtering, 0)
                    else self.appendTerminalRow(terminals[index - roots.len].terminal, .{ .host = host });
                }
            } else {
                for (roots) |root| self.appendAgentTree(agents, prepared, root, filtering, 0);
                self.appendMixedRows(terminals, .{ .host = host });
            }
        }
    }

    fn matchesAgentFilters(self: *Controller, agent: control.AgentSession, _: []const control.SessionTargetGroup) bool {
        return self.matchesSessionHost(agent.execution_target_id, "") and self.matchesSessionProject(projectForAgent(agent));
    }

    fn appendAgentTree(self: *Controller, agents: []const control.AgentSession, prepared: PreparedAgents, index: usize, searching: bool, depth: usize) void {
        if (depth >= agents.len) return;
        const children = prepared.children[index].items;
        var referenced_child = false;
        for (children) |child| {
            referenced_child = referenced_child or prepared.views[child].rank != std.math.maxInt(usize);
        }
        const key = prepared.views[index].key;
        const opened = searching or (referenced_child != self.collapsed_session_groups.contains(key));
        self.appendAgentRow(agents[index], depth, key, children.len, opened, true, .all);
        if (opened) for (children) |child| self.appendAgentTree(agents, prepared, child, searching, depth + 1);
    }

    fn sessionPlacementStamp(self: *Controller, scope: SessionGroup, key: []const u8, identities: []const control.SessionIdentity) u64 {
        const executor = self.native_executor orelse return 0;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return 0;
        const tab_id = if (scope == .tab) scope.tab else self.sessionTargetTab() orelse "";
        const target = workspace.tab(tab_id);
        var hash = std.hash.Wyhash.init(0);
        hash.update(workspace.workspace_id);
        hash.update(tab_id);
        const details = std.mem.eql(u8, self.session_details_key orelse "", key);
        hash.update(&.{ @intFromBool(details),
            @intFromBool(target == null), @intFromBool(if (target) |tab| tab.panes.len >= 9 else false) });
        const numbers = self.tabNumbers();
        for (workspace.tabs, 0..) |tab, index| {
            for (identities) |id| {
                const pane = tab.sessionPane(id.execution_target_id, id.tmux_session_id) orelse continue;
                hash.update(pane.id);
                hash.update(tab.id);
                hash.update(tab.title);
                const number = ordinalAt(numbers, index) orelse 0;
                hash.update(std.mem.asBytes(&number));
            }
        }
        if (details) if (executor.nativeWorkspaceCatalog()) |catalog| {
            hash.update(std.mem.asBytes(&catalog.catalog_revision));
        };
        return hash.final();
    }

    fn sessionPresentationKey(self: *Controller, scope: SessionGroup, key: []const u8) ![]u8 {
        return std.fmt.allocPrint(self.allocator, "{s}:{s}:{s}", .{
            @tagName(scope), if (scope == .tab) scope.tab else "", key,
        });
    }

    fn appendAgentRow(self: *Controller, agent: control.AgentSession, depth: usize, key: []const u8, children: usize, opened: bool, show_locations: bool, scope: SessionGroup) void {
        const locations = agent.terminals;
        const visual_key = self.sessionPresentationKey(scope, key) catch return;
        defer self.allocator.free(visual_key);
        const slot = self.claimSessionRow(visual_key, rowFingerprint(.{
            agent, depth, children, opened, show_locations, self.session_group_start != null,
            self.sessionPlacementStamp(scope, visual_key, locations),
            self.sessionMenuSelectionStamp(agent.terminals),
        }));
        if (self.session_rows.contains(visual_key)) self.rendered_session_count += 1;
        const entry = slot orelse return;
        self.applySessionGroupStyle(entry);
        const metadata = agent.metadata orelse control.CodexThreadMetadata{};
        const button = gtk.Button.new();
        const data = std.json.Stringify.valueAlloc(self.allocator, agent, .{}) catch return;
        defer self.allocator.free(data);
        setWidgetName(self.allocator, button.as(gtk.Widget), data) catch return;
        const age: ?i64 = if (metadata.updated_at) |updated| @max(0, std.Io.Timestamp.now(global.io(), .real).toSeconds() - updated) else null;
        const stamp = if (age) |seconds| (if (seconds < 60) self.allocator.dupe(u8, "now") else if (seconds < 3600) std.fmt.allocPrint(self.allocator, "{d}m", .{@divTrunc(seconds, 60)}) else if (seconds < 86400) std.fmt.allocPrint(self.allocator, "{d}h", .{@divTrunc(seconds, 3600)}) else std.fmt.allocPrint(self.allocator, "{d}d", .{@divTrunc(seconds, 86400)})) catch return else self.allocator.dupe(u8, "") catch return;
        defer self.allocator.free(stamp);
        const project = if (projectForAgent(agent)) |cwd| std.fs.path.basename(cwd) else "No project";
        const subtitle = std.fmt.allocPrint(self.allocator, "{s} · {s}  {s}", .{ project, agent.status, stamp }) catch return;
        defer self.allocator.free(subtitle);
        const names = if (show_locations) self.locationsLabel(locations) else null;
        defer if (names) |value| self.allocator.free(value);
        const title_row = session_editor_window.sessionRowContent(self, "chat-message-new-symbolic",
            agent.display_name, names orelse subtitle, if (show_locations) locations else &.{}) catch return;
        button.setChild(title_row.as(gtk.Widget));
        const tooltip = std.fmt.allocPrintSentinel(self.allocator, "{s}\n{s}\n{s}\n{s}\n{s}", .{ agent.display_name, metadata.cwd orelse "", metadata.preview orelse "", metadata.agent_role orelse "", agent.thread_id }, 0) catch return;
        defer self.allocator.free(tooltip);
        button.as(gtk.Widget).setTooltipText(tooltip);
        button.as(gtk.Widget).setSizeRequest(-1, layout_policy.session_row_min_height);
        button.as(gtk.Widget).setHexpand(1);
        button.as(gtk.Widget).addCssClass("flat");
        if (self.sidebarSelected(self.liveSession(agent.terminals))) button.as(gtk.Widget).addCssClass("suggested-action");
        const row = entry.widget;
        const content = gtk.Box.new(.horizontal, 4);
        content.as(gtk.Widget).setMarginStart(if (self.session_group_start != null) 4 else @intCast(@as(usize, @min(depth, 4)) * 12));
        if (children > 0) {
            const disclosure = gtk.Button.newFromIconName(if (opened) "pan-down-symbolic" else "pan-end-symbolic");
            setWidgetName(self.allocator, disclosure.as(gtk.Widget), key) catch return;
            disclosure.as(gtk.Widget).addCssClass("flat");
            disclosure.as(gtk.Widget).setTooltipText("Show or hide subagents");
            connect(disclosure, Controller, sessionGroupClicked, self);
            content.append(disclosure.as(gtk.Widget));
        }
        content.append(button.as(gtk.Widget));
        const popover = gtk.Popover.new();
        const box = menuBox();
        const rename = gtk.Button.newWithLabel("Rename…");
        setWidgetName(self.allocator, rename.as(gtk.Widget), data) catch return;
        connect(rename, Controller, agentRenameClicked, self);
        box.append(rename.as(gtk.Widget));
        const end = gtk.Button.newWithLabel("End Session…");
        setWidgetName(self.allocator, end.as(gtk.Widget), data) catch return;
        connect(end, Controller, agentEndClicked, self);
        box.append(end.as(gtk.Widget));
        const copy = gtk.Button.newWithLabel("Copy ID");
        setWidgetName(self.allocator, copy.as(gtk.Widget), agent.thread_id) catch return;
        connect(copy, Controller, agentCopyClicked, self);
        box.append(copy.as(gtk.Widget));
        const live = self.liveSession(agent.terminals);
        if (self.restartableSession(agent.terminals) != null) {
            const restart = gtk.Button.newWithLabel("Restart Codex…");
            setWidgetName(self.allocator, restart.as(gtk.Widget), data) catch return;
            connect(restart, Controller, agentRestartClicked, self);
            box.append(restart.as(gtk.Widget));
        }
        self.appendBatchSessionMenu(box, live);
        popover.setChild(box.as(gtk.Widget));
        self.bindSessionMenu(entry, button, popover, .{ .key = visual_key, .terminal = live, .identities = agent.terminals, .history = agent });
        self.attachSessionPopover(entry, popover);
        _ = gtk.Popover.signals.closed.connect(popover, *Controller, mapActionClosed, self, .{});
        const card = gtk.Box.new(.vertical, 3);
        if (self.session_group_start == null) card.as(gtk.Widget).addCssClass("card");
        card.append(content.as(gtk.Widget));
        self.appendSessionActions(content, card, visual_key, agent.terminals, agent, scope, subtitle);
        row.setChild(card.as(gtk.Widget));
    }

    const CatalogClick = struct {
        key: []const u8,
        terminal: ?control.SessionIdentity,
        identities: []const control.SessionIdentity,
        history: ?control.AgentSession = null,
    };

    fn bindSessionMenu(self: *Controller, slot: *SessionListRow, button: *gtk.Button, popover: *gtk.Popover, input: CatalogClick) void {
        const data = std.json.Stringify.valueAlloc(self.allocator, input, .{}) catch return;
        slot.click_data = data;
        const widget = button.as(gtk.Widget);
        setWidgetName(self.allocator, widget, input.key) catch return;
        setWidgetName(self.allocator, slot.widget.as(gtk.Widget), input.key) catch return;
        popover.as(gtk.Widget).setParent(widget);
        const click = gtk.GestureClick.new();
        click.as(gtk.GestureSingle).setButton(3);
        _ = gtk.GestureClick.signals.pressed.connect(click, *Controller, sessionMenuClicked, self, .{});
        widget.addController(click.as(gtk.EventController));

        const keys = gtk.EventControllerKey.new();
        keys.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Controller, sessionMenuKeyPressed, self, .{});
        widget.addController(keys.as(gtk.EventController));

        const primary = gtk.EventControllerLegacy.new();
        primary.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.EventControllerLegacy.signals.event.connect(primary, *Controller, sessionPrimaryEvent, self, .{});
        widget.addController(primary.as(gtk.EventController));
        connect(button, Controller, sessionKeyboardClicked, self);
    }

    fn openCatalogMenu(self: *Controller, controller: *gtk.EventController) void {
        self.cancelSessionClick();
        const widget = controller.getWidget() orelse return;
        const row = self.session_rows.get(std.mem.span(widget.getName())) orelse return;
        if (row.popover) |popover| popover.popup();
    }

    fn sessionMenuClicked(click: *gtk.GestureClick, _: c_int, _: f64, _: f64, self: *Controller) callconv(.c) void {
        self.openCatalogMenu(click.as(gtk.EventController));
    }

    fn sessionMenuKeyPressed(keys: *gtk.EventControllerKey, keyval: c_uint, _: c_uint, mods: gdk.ModifierType, self: *Controller) callconv(.c) c_int {
        if (keyval != gdk.KEY_Menu and !(keyval == gdk.KEY_F10 and mods.shift_mask)) return 0;
        self.openCatalogMenu(keys.as(gtk.EventController));
        return 1;
    }

    fn agentCopyClicked(button: *gtk.Button, _: *Controller) callconv(.c) void {
        button.as(gtk.Widget).getClipboard().setText(button.as(gtk.Widget).getName());
    }

    fn agentRestartClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const data = std.mem.span(button.as(gtk.Widget).getName());
        var agent = std.json.parseFromSlice(control.AgentSession, self.allocator, data, .{ .ignore_unknown_fields = true }) catch return;
        defer agent.deinit();
        if (self.restartableSession(agent.value.terminals)) |identity| self.presentCodexRestart(identity);
    }

    fn sessionRestartClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        context.controller.presentCodexRestart(.{ .execution_target_id = context.execution_target_id, .tmux_session_id = context.tmux_session_id });
    }

    fn agentEndClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const parsed = std.json.parseFromSlice(control.AgentSession, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer parsed.deinit();
        if (self.session_end) |window| if (window.pending) { window.native.as(gtk.Window).present(); return; };
        if (self.session_end == null) self.session_end = session_end_window.Window.create(self.allocator, self.app, self.host_window.as(gtk.Window), self, sessionEndSubmit, sessionEndReview, sessionEndClose) catch return;
        const agent = parsed.value;
        self.session_end.?.present(.{ .execution_target_id = agent.execution_target_id, .owner_host_id = agent.owner_host_id,
            .endpoint_id = agent.endpoint_id, .thread_id = agent.thread_id, .confirmation_id = "pending" }, "Checking the original conversation…") catch return;
        for (self.session_popovers.items) |popover| { if (popover.as(gtk.Widget).getVisible() != 0) popover.popdown(); }
        sessionEndReview(self, self.session_end.?.request.?.value);
    }

    fn agentRenameClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const parsed = std.json.parseFromSlice(control.AgentSession, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer parsed.deinit();
        const agent = parsed.value;
        self.presentRenameEditor(.{ .agent = .{ .owner_host_id = agent.owner_host_id, .endpoint_id = agent.endpoint_id, .thread_id = agent.thread_id } }, "Rename Codex Session", "Session name", agent.display_name) catch {};
        for (self.session_popovers.items) |popover| {
            if (popover.as(gtk.Widget).getVisible() != 0) popover.popdown();
        }
    }

    fn clearSidebarSelection(self: *Controller) void {
        for (self.sidebar_selection.items) |item| { self.allocator.free(item.execution_target_id); self.allocator.free(item.tmux_session_id); }
        self.sidebar_selection.clearRetainingCapacity();
    }
    fn showSessionsHint(self: *Controller, message: []const u8) void {
        setLabel(self.allocator, self.sessions_hint, message) catch return;
        self.sessions_hint.as(gtk.Widget).setVisible(1);
    }

    fn liveSession(self: *Controller, identities: []const control.SessionIdentity) ?control.SessionIdentity {
        const projection = self.model.projection() orelse return null;
        for (identities) |identity| for (projection.sessions.rows) |row| {
            if (row.transport_status == .online and sameSession(identity, row.identity)) return identity;
        };
        return null;
    }

    fn restartableSession(self: *Controller, identities: []const control.SessionIdentity) ?control.SessionIdentity {
        const projection = self.model.projection() orelse return null;
        for (identities) |identity| for (projection.sessions.rows) |row| {
            if (row.can_restart_codex and sameSession(identity, row.identity)) return identity;
        };
        return null;
    }

    fn paneRestartIdentity(self: *Controller, pane_id: []const u8) ?control.SessionIdentity {
        const executor = self.native_executor orelse return null;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return null;
        const hit = snapshot.pane(pane_id) orelse return null;
        if (!hit.pane.isTerminal()) return null;
        return self.restartableSession(&.{.{
            .execution_target_id = hit.pane.execution_target_id,
            .tmux_session_id = hit.pane.tmux_session_id,
        }});
    }

    fn sameSession(a: control.SessionIdentity, b: control.SessionIdentity) bool {
        return std.mem.eql(u8, a.execution_target_id, b.execution_target_id) and std.mem.eql(u8, a.tmux_session_id, b.tmux_session_id);
    }

    fn sidebarSelected(self: *Controller, identity: ?control.SessionIdentity) bool {
        const candidate = identity orelse return false;
        for (self.sidebar_selection.items) |item| if (sameSession(item, candidate)) return true;
        return false;
    }

    fn sidebarPick(self: *Controller, identity: control.SessionIdentity, toggle_selection: bool) void {
        for (self.sidebar_selection.items, 0..) |item, index| {
            if (!sameSession(item, identity)) continue;
            if (toggle_selection) {
                const old = self.sidebar_selection.orderedRemove(index);
                self.allocator.free(old.execution_target_id);
                self.allocator.free(old.tmux_session_id);
            }
            return;
        }
        const host = self.allocator.dupe(u8, identity.execution_target_id) catch return;
        const id = self.allocator.dupe(u8, identity.tmux_session_id) catch { self.allocator.free(host); return; };
        self.sidebar_selection.append(self.allocator, .{ .execution_target_id = host, .tmux_session_id = id }) catch {
            self.allocator.free(host);
            self.allocator.free(id);
        };
    }

    fn sessionMenuSelectionStamp(self: *Controller, identities: []const control.SessionIdentity) u64 {
        const live = self.liveSession(identities) orelse return 0;
        var hash = std.hash.Wyhash.init(1);
        hash.update(std.mem.asBytes(&rowFingerprint(live)));
        if (self.sidebarSelected(live)) hash.update(std.mem.asBytes(&rowFingerprint(self.sidebar_selection.items)));
        if (self.native_executor) |executor| if (executor.nativeWorkspaceSnapshot()) |workspace| {
            for (workspace.tabs) |tab| {
                hash.update(tab.id);
                hash.update(tab.title);
            }
        };
        return hash.final();
    }

    fn cancelSessionClick(self: *Controller) void {
        if (self.session_click_timer) |timer| _ = glib.Source.remove(timer);
        if (self.session_click_key) |key| self.allocator.free(key);
        self.session_click_timer = null;
        self.session_click_key = null;
    }

    fn sessionPrimaryEvent(pointer: *gtk.EventControllerLegacy, event: *gdk.Event, self: *Controller) callconv(.c) c_int {
        const kind = event.getEventType();
        if (kind != .button_press and kind != .button_release) return 0;
        const button: *gdk.ButtonEvent = @ptrCast(event);
        if (button.getButton() != 1) return 0;
        const widget = pointer.as(gtk.EventController).getWidget() orelse return 0;
        const key = std.mem.span(widget.getName());
        if (kind == .button_press) {
            const owned = self.allocator.dupe(u8, key) catch return 1;
            if (self.session_pressed_key) |old| self.allocator.free(old);
            self.session_pressed_key = owned;
            _ = widget.grabFocus();
            return 1;
        }
        const pressed = self.session_pressed_key orelse return 1;
        self.session_pressed_key = null;
        defer self.allocator.free(pressed);
        if (!std.mem.eql(u8, pressed, key)) return 1;

        const mods = event.getModifierState();
        if (mods.control_mask or mods.shift_mask) {
            self.applyPendingSessionClick();
            self.catalogSelect(pressed, mods.control_mask, mods.shift_mask);
            return 1;
        }
        var x: f64 = 0;
        var y: f64 = 0;
        if (event.getPosition(&x, &y) == 0) return 1;
        if (std.mem.eql(u8, self.session_click_key orelse "", pressed) and
            @abs(self.session_click_x - x) <= self.session_click_distance and @abs(self.session_click_y - y) <= self.session_click_distance)
        {
            self.cancelSessionClick();
            self.activateCatalogSession(pressed);
            return 1;
        }

        self.applyPendingSessionClick();
        self.session_click_key = self.allocator.dupe(u8, pressed) catch return 1;
        self.session_click_x = x;
        self.session_click_y = y;
        var interval: c_int = 400;
        if (gtk.Settings.getDefault()) |settings| {
            var value = gobject.ext.Value.new(c_int);
            defer value.unset();
            settings.as(gobject.Object).getProperty("gtk-double-click-time", &value);
            interval = value.getInt();
            settings.as(gobject.Object).getProperty("gtk-double-click-distance", &value);
            self.session_click_distance = @floatFromInt(value.getInt());
        }
        self.session_click_timer = glib.timeoutAdd(@intCast(@max(1, interval)), sessionClickReady, self);
        return 1;
    }

    fn sessionClickReady(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(data orelse return 0));
        self.session_click_timer = null;
        self.applyPendingSessionClick();
        return 0;
    }

    fn applyPendingSessionClick(self: *Controller) void {
        const key = self.session_click_key orelse return;
        self.session_click_key = null;
        defer self.allocator.free(key);
        self.cancelSessionClick();
        if (self.sessions_visible) self.catalogSelect(key, false, false);
    }

    fn sessionKeyboardClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        self.catalogSelect(std.mem.span(button.as(gtk.Widget).getName()), false, false);
    }

    fn catalogRowData(self: *Controller, key: []const u8) ?std.json.Parsed(CatalogClick) {
        const row = self.session_rows.get(key) orelse return null;
        if (row.widget.getIndex() < 0) return null;
        return std.json.parseFromSlice(CatalogClick, self.allocator, row.click_data orelse return null, .{ .allocate = .alloc_always }) catch null;
    }

    fn catalogSelect(self: *Controller, key: []const u8, toggle_selection: bool, range: bool) void {
        const input = self.catalogRowData(key) orelse return;
        defer input.deinit();
        const terminal = input.value.terminal;
        self.sessions_hint.as(gtk.Widget).setVisible(0);
        if (range) {
            const index = self.session_rows.get(key).?.widget.getIndex();
            const anchor = if (self.session_rows.get(self.session_selection_anchor orelse "")) |row| row.widget.getIndex() else -1;
            var first = if (anchor < 0) index else @min(anchor, index);
            const last = @max(anchor, index);
            self.clearSidebarSelection();
            var skipped = false;
            while (first <= last) : (first += 1) {
                const row = self.sessions_list.getRowAtIndex(first) orelse break;
                const candidate = self.catalogRowData(std.mem.span(row.as(gtk.Widget).getName())) orelse continue;
                defer candidate.deinit();
                if (candidate.value.terminal) |id| self.sidebarPick(id, false) else skipped = true;
            }
            if (anchor < 0 and terminal != null) {
                const owned = self.allocator.dupe(u8, key) catch return;
                if (self.session_selection_anchor) |old| self.allocator.free(old);
                self.session_selection_anchor = owned;
            }
            if (skipped) self.showSessionsHint("Double-click to open Resume.");
        } else if (terminal) |id| {
            if (!toggle_selection) self.clearSidebarSelection();
            self.sidebarPick(id, toggle_selection);
            const anchor = self.allocator.dupe(u8, key) catch return;
            if (self.session_selection_anchor) |old| self.allocator.free(old);
            self.session_selection_anchor = anchor;
        } else if (toggle_selection) {
            self.showSessionsHint("Double-click to open Resume.");
        }
        if (range or toggle_selection) {
            self.refreshSessionFilters();
            self.render();
        } else self.toggleCatalogDetails(key);
    }

    fn paneForSession(tab: @import("workspace_rendering.zig").Tab, identities: []const control.SessionIdentity) ?[]const u8 {
        for (identities) |identity| {
            if (tab.sessionPane(identity.execution_target_id, identity.tmux_session_id)) |pane| return pane.id;
        }
        return null;
    }

    fn jumpToSession(self: *Controller, workspace_id: []const u8, pane_id: []const u8) void {
        @import("main.zig").activateSessionLocation(workspace_id, pane_id, self) catch {
            self.showSessionsHint("That Pane is no longer open.");
        };
    }

    fn activateCatalogSession(self: *Controller, key: []const u8) void {
        const input = self.catalogRowData(key) orelse return;
        defer input.deinit();
        const row = input.value;
        const executor = self.native_executor orelse return;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return;
        const identities = row.identities;
        if (workspace.tab(workspace.selected_tab_id)) |tab| {
            if (paneForSession(tab.*, identities)) |pane| return self.jumpToSession(workspace.workspace_id, pane);
        }
        for (workspace.tabs) |tab| {
            if (paneForSession(tab, identities)) |pane| return self.jumpToSession(workspace.workspace_id, pane);
        }
        if (executor.nativeWorkspaceCatalog()) |catalog| for (catalog.workspaces) |other| {
            if (std.mem.eql(u8, other.workspace_id, workspace.workspace_id) or !catalog.isOpen(other.workspace_id)) continue;
            for (other.tabs) |tab| {
                if (paneForSession(tab, identities)) |pane| return self.jumpToSession(other.workspace_id, pane);
            }
        };
        if (self.session_create_window) |window| if (window.as(gtk.Widget).getVisible() != 0) {
            window.as(gtk.Window).present();
            return;
        };
        const terminal: ?control.SessionIdentity = row.terminal orelse if (row.history == null and row.identities.len != 0) row.identities[0] else null;
        if (terminal) |id| {
            const projection = self.model.projection() orelse return;
            for (projection.sessions.rows) |candidate| {
                if (!sameSession(candidate.identity, id)) continue;
                const available = candidate.transport_status == .online;
                const kind = candidate.session_kind;
                self.presentSessionEditor(
                    if (std.mem.eql(u8, kind, "command")) .local_command else if (std.mem.eql(u8, kind, "claude_plane")) .claude_agent else if (std.mem.eql(u8, kind, "codex_plane")) .codex_agent else .local_shell,
                    id.execution_target_id, null, null, workspace.selected_tab_id,
                );
                if (self.session_create_mode) |mode| mode.setSelected(1);
                self.syncSharedEditor();
                self.editorInput(.{ .type = "choose_known_session", .identity = id });
                if (!available) self.session_create_error.?.setLabel("This Session is unavailable.");
                if (self.session_create_submit) |submit| _ = submit.as(gtk.Widget).grabFocus();
                return;
            }
        }
        if (row.history) |agent| {
            self.resumeCatalogHistory(agent, workspace.selected_tab_id);
            return;
        }
        self.showSessionsHint("This Session is unavailable.");
        self.render();
    }

    const BatchPlacement = struct {
        workspace_id: []const u8,
        tab_id: []const u8,
        sessions: []const control.SessionIdentity,
    };

    fn appendBatchSessionMenu(self: *Controller, box: *gtk.Box, identity: ?control.SessionIdentity) void {
        const live = identity orelse return;
        const executor = self.native_executor orelse return;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return;
        const group = self.sidebarSelected(live) and self.sidebar_selection.items.len > 1;
        if (!group) return;
        clearBox(box);
        const menu = gtk.MenuButton.new();
        menu.setLabel("Add to Tab…");
        const popup = gtk.Popover.new();
        const tabs = menuBox();
        for (workspace.tabs) |tab| {
            const caption = self.allocator.dupeSentinel(u8, tab.title, 0) catch continue;
            defer self.allocator.free(caption);
            const button = gtk.Button.newWithLabel(caption);
            const data = std.json.Stringify.valueAlloc(self.allocator, BatchPlacement{
                .workspace_id = workspace.workspace_id, .tab_id = tab.id, .sessions = self.sidebar_selection.items,
            }, .{}) catch continue;
            defer self.allocator.free(data);
            setWidgetName(self.allocator, button.as(gtk.Widget), data) catch continue;
            connect(button, Controller, addCatalogBatch, self);
            tabs.append(button.as(gtk.Widget));
        }
        popup.setChild(tabs.as(gtk.Widget));
        menu.setPopover(popup);
        box.append(menu.as(gtk.Widget));
    }

    fn addCatalogBatch(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const parsed = std.json.parseFromSlice(BatchPlacement, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer parsed.deinit();
        const action = parsed.value;
        const executor = self.native_executor orelse return;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return;
        if (!std.mem.eql(u8, workspace.workspace_id, action.workspace_id) or workspace.tab(action.tab_id) == null) {
            self.showSessionsHint("The target Tab is unavailable.");
            self.render();
            return;
        }
        for (action.sessions) |id| {
            if (self.liveSession(&.{id}) == null) {
                self.showSessionsHint("A selected Session is unavailable.");
                self.render();
                return;
            }
        }
        self.dispatch(.{ .place_sessions = .{
            .workspace_id = action.workspace_id, .tab_id = action.tab_id, .sessions = action.sessions,
        } });
        self.clearSidebarSelection();
        for (self.session_popovers.items) |popup| if (popup.as(gtk.Widget).getVisible() != 0) { popup.popdown(); };
        self.refreshSessionFilters();
        self.render();
    }

    fn sessionsFilterChanged(_: *gtk.Editable, self: *Controller) callconv(.c) void {
        self.refreshSessionFilters();
    }
    fn clearSessionFilters(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.sessions_host_filter.as(gtk.ComboBox).setActive(0);
        self.sessions_project_filter.as(gtk.ComboBox).setActive(0);
        self.sessions_type.setSelected(0);
    }
    fn sessionsTypeChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Controller) callconv(.c) void {
        self.refreshSessionFilters();
    }
    fn refreshSessionFilters(self: *Controller) void {
        if (self.session_refresh_source) |id| _ = glib.Source.remove(id);
        self.session_refresh_source = null;
        self.sessions_inputs.deinit(self.allocator);
        if (self.model.projection()) |projection| self.renderSessions(projection);
    }
    fn sessionGroupClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const id = std.mem.span(button.as(gtk.Widget).getName());
        if (self.collapsed_session_groups.fetchRemove(id)) |old| self.allocator.free(old.key) else {
            const copy = self.allocator.dupe(u8, id) catch return;
            self.collapsed_session_groups.put(self.allocator, copy, {}) catch {
                self.allocator.free(copy);
                return;
            };
        }
        self.refreshSessionFilters();
    }
    const SessionPlacement = struct {
        workspace_id: []const u8,
        tab_id: []const u8,
        pane_id: ?[]const u8,
        identity: ?control.SessionIdentity,
        history: ?control.AgentSession,
    };

    fn appendSessionActions(self: *Controller, row: *gtk.Box, card: *gtk.Box, key: []const u8,
        identities: []const control.SessionIdentity, history: ?control.AgentSession, scope: SessionGroup, subtitle: []const u8,
    ) void {
        if (self.sidebarSelected(self.liveSession(identities)) or std.mem.eql(u8, self.session_details_key orelse "", key))
            card.as(gtk.Widget).addCssClass("polar-session-selected");
        const executor = self.native_executor orelse return;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return;
        const tab_id = if (scope == .tab) scope.tab else self.sessionTargetTab() orelse "";
        const tab = workspace.tab(tab_id);
        var placed: ?[]const u8 = null;
        if (tab) |target| for (identities) |identity| {
            if (target.sessionPane(identity.execution_target_id, identity.tmux_session_id)) |pane| {
                placed = pane.id;
                break;
            }
        };
        const placement = gtk.Button.newWithLabel(if (placed != null) "−" else "+");
        placement.as(gtk.Widget).addCssClass("polar-session-action");
        placement.as(gtk.Widget).setTooltipText(if (placed != null) "Remove Pane from target Tab" else "Add Pane to target Tab");
        placement.as(gtk.Widget).setSensitive(@intFromBool(tab != null and (placed != null or (tab.?.panes.len < 9 and (identities.len != 0 or history != null)))));
        const data = std.json.Stringify.valueAlloc(self.allocator, SessionPlacement{
            .workspace_id = workspace.workspace_id, .tab_id = tab_id, .pane_id = placed,
            .identity = if (identities.len != 0) identities[0] else null, .history = if (identities.len == 0) history else null,
        }, .{}) catch return;
        defer self.allocator.free(data);
        setWidgetName(self.allocator, placement.as(gtk.Widget), data) catch return;
        connect(placement, Controller, sessionPlacementClicked, self);
        row.append(placement.as(gtk.Widget));
        if (!std.mem.eql(u8, self.session_details_key orelse "", key)) return;
        const body = gtk.Box.new(.vertical, 3);
        const summary = ownedLabel(self.allocator, subtitle, "caption") catch return;
        summary.setEllipsize(.end);
        body.append(summary.as(gtk.Widget));
        body.append(label("Open in", "heading").as(gtk.Widget));
        var found = self.appendPaneLocations(body, workspace, identities, false);
        if (executor.nativeWorkspaceCatalog()) |catalog| for (catalog.workspaces) |other| {
            if (std.mem.eql(u8, other.workspace_id, workspace.workspace_id) or !catalog.isOpen(other.workspace_id)) continue;
            found = self.appendPaneLocations(body, other, identities, true) or found;
        };
        if (!found) body.append(label("No open Pane", "caption").as(gtk.Widget));
        card.append(body.as(gtk.Widget));
    }

    fn appendPaneLocations(self: *Controller, container: *gtk.Box, workspace: @import("workspace_rendering.zig").Snapshot,
        identities: []const control.SessionIdentity, show_workspace: bool,
    ) bool {
        var found = false;
        for (workspace.tabs, 1..) |tab, number| {
            for (identities) |identity| {
                const pane = tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) orelse continue;
                found = true;
                const line = gtk.Box.new(.horizontal, 4);
                const title = std.fmt.allocPrint(self.allocator, "{s}{s}{d} {s}", .{
                    if (show_workspace) workspace.workspace_name else "", if (show_workspace) " / " else "", number, tab.title,
                }) catch continue;
                defer self.allocator.free(title);
                const name = ownedLabel(self.allocator, title, "caption") catch continue;
                name.setEllipsize(.end);
                name.as(gtk.Widget).setHexpand(1);
                line.append(name.as(gtk.Widget));
                const go = gtk.Button.newWithLabel("Go to Pane ↗");
                const location = std.json.Stringify.valueAlloc(self.allocator, PaneLocation{
                    .workspace_id = workspace.workspace_id, .pane_id = pane.id,
                }, .{}) catch continue;
                defer self.allocator.free(location);
                setWidgetName(self.allocator, go.as(gtk.Widget), location) catch continue;
                connect(go, Controller, sessionGoToPane, self);
                line.append(go.as(gtk.Widget));
                container.append(line.as(gtk.Widget));
            }
        }
        return found;
    }

    const PaneLocation = struct { workspace_id: []const u8, pane_id: []const u8 };

    fn toggleCatalogDetails(self: *Controller, key: []const u8) void {
        const next = if (std.mem.eql(u8, self.session_details_key orelse "", key)) null else self.allocator.dupe(u8, key) catch return;
        if (self.session_details_key) |previous| self.allocator.free(previous);
        self.session_details_key = next;
        self.refreshSessionFilters();
    }

    fn sessionGoToPane(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const parsed = std.json.parseFromSlice(PaneLocation, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer parsed.deinit();
        const location = parsed.value;
        @import("main.zig").activateSessionLocation(location.workspace_id, location.pane_id, null) catch {
            self.model.setLocalError("That Pane is no longer open.");
            self.refreshSessionFilters();
        };
    }

    fn sessionPlacementClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const parsed = std.json.parseFromSlice(SessionPlacement, self.allocator, std.mem.span(button.as(gtk.Widget).getName()), .{}) catch return;
        defer parsed.deinit();
        const action = parsed.value;
        const executor = self.native_executor orelse return;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
        if (!std.mem.eql(u8, snapshot.workspace_id, action.workspace_id) or snapshot.tab(action.tab_id) == null) {
            self.model.setLocalError("The target Tab is unavailable.");
            self.refreshSessionFilters();
            return;
        }
        if (action.pane_id) |pane_id| {
            const tab = snapshot.tab(action.tab_id).?;
            if (tab.pane(pane_id) != null) {
                self.dispatch(.{ .remove_pane = .{ .pane_id = pane_id } });
                self.refreshSessionFilters();
            }
        } else if (action.identity) |identity| {
            self.dispatch(.{ .place_sessions = .{
                .workspace_id = action.workspace_id, .tab_id = action.tab_id, .sessions = &.{identity},
            } });
            self.refreshSessionFilters();
            self.render();
        } else if (action.history) |agent| {
            self.resumeCatalogHistory(agent, action.tab_id);
        }
    }

    fn resumeCatalogHistory(self: *Controller, agent: control.AgentSession, tab_id: []const u8) void {
        if (self.session_create_window) |window| if (window.as(gtk.Widget).getVisible() != 0) {
            window.as(gtk.Window).present();
            return;
        };
        self.presentSessionEditor(.codex_agent, agent.execution_target_id, null, null, tab_id);
        (self.session_create_mode orelse return).setSelected(1);
        if (self.session_create_endpoints) |configured| {
            var index: u32 = 0;
            for (configured.value) |endpoint| {
                if (!std.mem.eql(u8, endpoint.execution_target_id, agent.execution_target_id)) continue;
                if (std.mem.eql(u8, endpoint.id, agent.endpoint_id)) {
                    self.session_create_endpoint.?.setSelected(index);
                    break;
                }
                index += 1;
            }
        }
        setEntryText(self.allocator, self.session_create_resume_id.?, agent.thread_id) catch return;
        self.editorInput(.{ .type = "manual", .id = agent.thread_id });
        if (self.session_create_submit) |submit| _ = submit.as(gtk.Widget).grabFocus();
    }

    const ListEntry = union(enum) { agent: control.AgentSession, terminal: control.SessionRow };

    fn sessionDescriptor(self: *Controller, entry: ListEntry, scope: SessionGroup) agent_catalog.SessionEntry {
        return switch (entry) {
            .agent => |agent| blk: {
                const metadata = agent.metadata orelse control.CodexThreadMetadata{};
                break :blk .{
                    .title = agent.display_name, .identity = agent.thread_id, .summary = metadata.preview,
                    .kind = "codex", .host = agent.execution_target_id, .project = metadata.cwd,
                    .activity = metadata.updated_at, .pane_order = self.listPaneOrder(scope, agent.terminals),
                };
            },
            .terminal => |row| .{
                .title = row.display_name, .identity = row.identity.tmux_session_id, .summary = row.detail_label,
                .kind = if (std.mem.endsWith(u8, row.session_kind, "_plane")) row.session_kind[0 .. row.session_kind.len - "_plane".len] else row.session_kind,
                .host = row.identity.execution_target_id, .pane_order = self.listPaneOrder(scope, &.{row.identity}),
            },
        };
    }

    fn listPaneOrder(self: *Controller, scope: SessionGroup, identities: []const control.SessionIdentity) ?usize {
        if (scope != .tab) return null;
        const workspace = (self.native_executor orelse return null).nativeWorkspaceSnapshot() orelse return null;
        const tab = workspace.tab(scope.tab) orelse return null;
        for (tab.panes, 0..) |pane, index| {
            for (identities) |id| {
                if (std.mem.eql(u8, pane.execution_target_id, id.execution_target_id) and
                    std.mem.eql(u8, pane.tmux_session_id, id.tmux_session_id)) return index;
            }
        }
        return null;
    }

    fn appendMixedSessions(self: *Controller, projection: *const control.Projection, scope: SessionGroup) void {
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        self.appendMixedRows(self.matchingMixedSessions(projection, scope, arena.allocator()), scope);
    }

    fn matchingMixedSessions(self: *Controller, projection: *const control.Projection, scope: SessionGroup,
        alloc: std.mem.Allocator,
    ) []const ListEntry {
        var entries: std.ArrayList(ListEntry) = .empty;
        var rows: std.ArrayList(agent_catalog.SessionEntry) = .empty;
        var bound: std.StringHashMapUnmanaged(void) = .empty;
        for (projection.agent_sessions) |agent| {
            const locations = agent.terminals;
            for (locations) |id| {
                const key = std.fmt.allocPrint(alloc, "{s}\x00{s}", .{ id.execution_target_id, id.tmux_session_id }) catch return &.{};
                bound.put(alloc, key, {}) catch return &.{};
            }
            if (scope == .host or !self.matchesSessionGroup(scope, agent.execution_target_id, locations)) continue;
            const entry: ListEntry = .{ .agent = agent };
            entries.append(alloc, entry) catch return &.{};
            rows.append(alloc, self.sessionDescriptor(entry, scope)) catch return &.{};
        }
        for (projection.sessions.rows) |row| {
            if (!self.matchesSessionGroup(scope, row.identity.execution_target_id, &.{row.identity})) continue;
            const key = std.fmt.allocPrint(alloc, "{s}\x00{s}", .{ row.identity.execution_target_id, row.identity.tmux_session_id }) catch return &.{};
            if (bound.contains(key)) continue;
            const entry: ListEntry = .{ .terminal = row };
            entries.append(alloc, entry) catch return &.{};
            rows.append(alloc, self.sessionDescriptor(entry, scope)) catch return &.{};
        }
        const order = agent_catalog.projectSessions(alloc, .{
            .rows = rows.items,
            .query = std.mem.span(self.sessions_search.as(gtk.Editable).getText()),
            .host = activeSessionChoice(self.sessions_host_filter),
            .project = activeSessionChoice(self.sessions_project_filter),
            .kind = self.listFilterKind(),
            .sort = self.listSort(),
        }) catch return &.{};
        defer order.deinit();
        const visible = alloc.alloc(ListEntry, order.value.len) catch return &.{};
        for (order.value, visible) |index, *item| item.* = entries.items[index];
        return visible;
    }

    fn appendMixedRows(self: *Controller, rows: []const ListEntry, scope: SessionGroup) void {
        for (rows) |entry| switch (entry) {
            .agent => |agent| {
                const key = std.fmt.allocPrint(self.allocator, "agent:{s}/{s}/{s}", .{ agent.owner_host_id, agent.endpoint_id, agent.thread_id }) catch continue;
                defer self.allocator.free(key);
                self.appendAgentRow(agent, 0, key, 0, false, scope == .all, scope);
            },
            .terminal => |row| self.appendTerminalRow(row, scope),
        };
    }

    fn listSort(self: *const Controller) []const u8 {
        return switch (self.sessions_sort.getSelected()) { 1 => "ascending", 2 => "descending", 3 => "recent", else => "default" };
    }

    fn listFilterKind(self: *const Controller) []const u8 {
        return switch (self.sessions_type.getSelected()) { 1 => "codex", 2 => "claude", 3 => "terminal", 4 => "command", else => "" };
    }

    fn appendTerminalRow(self: *Controller, session: control.SessionRow, scope: SessionGroup) void {
        const key = std.fmt.allocPrint(self.allocator, "{s}/{s}", .{ session.identity.execution_target_id, session.identity.tmux_session_id }) catch return;
        defer self.allocator.free(key);
        const visual_key = self.sessionPresentationKey(scope, key) catch return;
        defer self.allocator.free(visual_key);
        const slot = self.claimSessionRow(visual_key, rowFingerprint(.{
            session, self.session_group_start != null, self.sessionMenuSelectionStamp(&.{session.identity}),
            self.sessionPlacementStamp(scope, visual_key, &.{session.identity}),
        }));
        if (self.session_rows.contains(visual_key)) self.rendered_session_count += 1;
        const entry = slot orelse return;
        self.applySessionGroupStyle(entry);
        const row = entry.widget;
        const row_card = gtk.Box.new(.vertical, 3);
        row_card.as(gtk.Widget).setSizeRequest(
            -1,
            layout_policy.session_row_min_height,
        );
        if (self.session_group_start == null) {
            row_card.as(gtk.Widget).setMarginTop(4);
            row_card.as(gtk.Widget).setMarginBottom(4);
            row_card.as(gtk.Widget).addCssClass("card");
        }
        const row_content = gtk.Box.new(
            .horizontal,
            layout_policy.session_row_spacing,
        );
        row_content.as(gtk.Widget).setHexpand(1);
        row_content.as(gtk.Widget).setValign(.center);
        row_content.as(gtk.Widget).setMarginStart(
            layout_policy.session_row_horizontal_padding,
        );
        row_content.as(gtk.Widget).setMarginEnd(
            layout_policy.session_row_horizontal_padding,
        );
        const button = gtk.Button.new();
        button.setCanShrink(1);
        setWidgetName(
            self.allocator,
            button.as(gtk.Widget),
            session.identity.tmux_session_id,
        ) catch {};
        const show_locations = scope == .host or scope == .all;
        const names = if (show_locations) self.locationsLabel(&.{session.identity}) else null;
        defer if (names) |value| self.allocator.free(value);
        const locations: []const control.SessionIdentity = if (show_locations) &.{session.identity} else &.{};
        const content = session_editor_window.sessionRowContent(self, "utilities-terminal-symbolic",
            session.display_name, names orelse session.detail_label, locations) catch return;
        button.setChild(content.as(gtk.Widget));
        button.as(gtk.Widget).addCssClass("flat");
        button.as(gtk.Widget).setHexpand(1);
        if (session.selected or self.sidebarSelected(self.liveSession(&.{session.identity}))) button.as(gtk.Widget).addCssClass("suggested-action");
        const context = self.makeSessionButtonContext(
            &session.identity,
        ) catch return;
        button.as(gobject.Object).weakRef(
            sessionButtonContextWeakNotify,
            context,
        );
        const rename = gtk.Button.newFromIconName("document-edit-symbolic");
        rename.setCanShrink(1);
        rename.as(gtk.Widget).setSizeRequest(28, 28);
        rename.as(gtk.Widget).setValign(.center);
        rename.as(gtk.Widget).addCssClass("flat");
        renderActionState(self.allocator, rename, &session.rename_action);
        connect(rename, SessionButtonContext, sessionRenameClicked, context);

        const kill = gtk.Button.newWithLabel("Kill Session");
        kill.as(gtk.Widget).addCssClass("destructive-action");
        renderActionState(self.allocator, kill, &session.kill_action);
        connect(kill, SessionButtonContext, sessionKillClicked, context);

        const context_menu = gtk.Popover.new();
        const context_box = menuBox();
        if (session.replacement_action) |action| {
            if (session.replacement) |replacement| {
                if (self.native_executor) |executor| {
                    if (executor.nativeWorkspaceSnapshot()) |workspace| {
                        const selection = control_center_intent.SessionReplacementSelection{
                            .execution_target_id = session.identity.execution_target_id,
                            .tmux_session_id = session.identity.tmux_session_id,
                            .replacement = replacement,
                            .workspace_id = workspace.workspace_id,
                            .confirmation_id = if (action.confirmation) |confirmation| confirmation.id else "",
                        };
                        context.replacement_json = std.json.Stringify.valueAlloc(self.allocator, selection, .{}) catch null;
                        if (workspace.preferredSessionPane(replacement.execution_target_id, replacement.tmux_session_id) != null) {
                            const show_existing = gtk.Button.newWithLabel("Show existing Session");
                            connect(show_existing, SessionButtonContext, sessionReplacementShowClicked, context);
                            context_box.append(show_existing.as(gtk.Widget));
                        } else {
                            const replace = gtk.MenuButton.new();
                            const replacement_label = self.allocator.dupeSentinel(u8, action.label, 0) catch return;
                            defer self.allocator.free(replacement_label);
                            replace.setLabel(replacement_label);
                            replace.as(gtk.Widget).setSensitive(@intFromBool(action.enabled and context.replacement_json != null));
                            if (action.confirmation) |confirmation| {
                                const popover = gtk.Popover.new();
                                const box = menuBox();
                                const title = ownedLabel(self.allocator, confirmation.title, "heading") catch return;
                                const message = ownedLabel(self.allocator, confirmation.message, "body") catch return;
                                message.setWrap(1);
                                const cancel = gtk.Button.newWithLabel("Cancel");
                                const submit_label = self.allocator.dupeSentinel(u8, confirmation.confirm_label, 0) catch return;
                                defer self.allocator.free(submit_label);
                                const submit = gtk.Button.newWithLabel(submit_label);
                                box.append(title.as(gtk.Widget));
                                box.append(message.as(gtk.Widget));
                                box.append(cancel.as(gtk.Widget));
                                box.append(submit.as(gtk.Widget));
                                popover.setChild(box.as(gtk.Widget));
                                replace.setPopover(popover);
                                context.replacement_popover = popover;
                                connect(cancel, SessionButtonContext, sessionReplacementCancelClicked, context);
                                connect(submit, SessionButtonContext, sessionReplacementSubmitClicked, context);
                            }
                            context_box.append(replace.as(gtk.Widget));
                        }
                    }
                }
            }
        }
        if (session.original_agent_id) |agent_id| {
            const identity_label = ownedLabel(self.allocator, agent_id, "caption") catch return;
            identity_label.setSelectable(1);
            context_box.append(identity_label.as(gtk.Widget));
        }
        context_box.append(rename.as(gtk.Widget));
        if (session.can_restart_codex) {
            const restart = gtk.Button.newWithLabel("Restart Codex…");
            connect(restart, SessionButtonContext, sessionRestartClicked, context);
            context_box.append(restart.as(gtk.Widget));
        }
        context_box.append(kill.as(gtk.Widget));
        const live = self.liveSession(&.{session.identity});
        self.appendBatchSessionMenu(context_box, live);
        context_menu.setChild(context_box.as(gtk.Widget));
        self.bindSessionMenu(entry, button, context_menu, .{ .key = visual_key, .terminal = live, .identities = &.{session.identity} });
        self.attachSessionPopover(entry, context_menu);
        _ = gtk.Popover.signals.closed.connect(context_menu, *Controller, mapActionClosed, self, .{});
        context.context_menu = context_menu;

        row_content.append(button.as(gtk.Widget));
        self.appendSessionActions(row_content, row_card, visual_key, &.{session.identity}, null, scope, session.display_name);

        row_card.append(row_content.as(gtk.Widget));
        row.setChild(row_card.as(gtk.Widget));
    }

    fn appendSessionSection(
        self: *Controller,
        projection: *const control.Projection,
        section: *const control.SessionSectionProjection,
    ) void {
        if (section.section == .remote) {
            const divider_row = gtk.ListBoxRow.new();
            divider_row.setChild(
                gtk.Separator.new(.horizontal).as(gtk.Widget),
            );
            divider_row.as(gtk.Widget).setSensitive(0);
            self.sessions_list.append(divider_row.as(gtk.Widget));
        }
        const section_row = gtk.ListBoxRow.new();
        const section_label = ownedLabel(
            self.allocator,
            section.title,
            "caption",
        ) catch return;
        setMargins(section_label.as(gtk.Widget), 8);
        section_label.as(gtk.Widget).addCssClass("dim-label");
        section_row.setChild(section_label.as(gtk.Widget));
        section_row.as(gtk.Widget).setSensitive(0);
        self.sessions_list.append(section_row.as(gtk.Widget));
        self.appendSessionCreationControls(projection, section.section);

        if (section.message) |message| {
            const message_row = gtk.ListBoxRow.new();
            const message_label = ownedLabel(
                self.allocator,
                message,
                "caption",
            ) catch return;
            setMargins(message_label.as(gtk.Widget), 8);
            message_label.setWrap(1);
            message_label.as(gtk.Widget).addCssClass(
                if (section.state == .@"error")
                    "error"
                else
                    "dim-label",
            );
            message_row.setChild(message_label.as(gtk.Widget));
            message_row.as(gtk.Widget).setSensitive(0);
            self.sessions_list.append(message_row.as(gtk.Widget));
        }
    }

    fn appendSessionCreationControls(
        self: *Controller,
        projection: *const control.Projection,
        section: control.SessionSection,
    ) void {
        const action_row = gtk.ListBoxRow.new();
        const actions = gtk.Box.new(.vertical, 6);
        setMargins(actions.as(gtk.Widget), 6);
        if (section == .local) {
            const local_actions = gtk.Box.new(.horizontal, 6);
            const shell = gtk.Button.new();
            renderActionButton(
                self.allocator,
                shell,
                &projection.sessions.local_new_shell,
            );
            shell.setCanShrink(1);
            connect(shell, Controller, newLocalShellClicked, self);
            const command = gtk.Button.new();
            renderActionButton(
                self.allocator,
                command,
                &projection.sessions.local_new_command,
            );
            command.setCanShrink(1);
            connect(command, Controller, newLocalCommandClicked, self);
            local_actions.append(shell.as(gtk.Widget));
            local_actions.append(command.as(gtk.Widget));
            actions.append(local_actions.as(gtk.Widget));
        } else if (projection.sessions.remote_targets.len == 0) {
            const remote = gtk.Button.new();
            renderActionButton(
                self.allocator,
                remote,
                &projection.sessions.remote_new_session,
            );
            remote.setCanShrink(1);
            actions.append(remote.as(gtk.Widget));
        } else {
            for (projection.sessions.remote_targets) |target| {
                const target_row = gtk.Box.new(.horizontal, 6);
                const target_label = ownedLabel(
                    self.allocator,
                    target.label,
                    "caption",
                ) catch continue;
                target_label.as(gtk.Widget).setHexpand(1);
                target_label.setEllipsize(.end);
                target_label.as(gtk.Widget).addCssClass("dim-label");
                const remote = gtk.Button.new();
                renderActionButton(
                    self.allocator,
                    remote,
                    &projection.sessions.remote_new_session,
                );
                remote.setCanShrink(1);
                const context = self.makeSessionCreateTargetContext(
                    target.id,
                ) catch continue;
                remote.as(gobject.Object).weakRef(
                    sessionCreateTargetContextWeakNotify,
                    context,
                );
                connect(
                    remote,
                    SessionCreateTargetContext,
                    newRemoteSessionClicked,
                    context,
                );
                target_row.append(target_label.as(gtk.Widget));
                target_row.append(remote.as(gtk.Widget));
                actions.append(target_row.as(gtk.Widget));
            }
        }
        action_row.setChild(actions.as(gtk.Widget));
        action_row.setActivatable(0);
        action_row.setSelectable(0);
        self.sessions_list.append(action_row.as(gtk.Widget));
    }

    fn applySidebarLayout(
        self: *Controller,
        sessions_visible: bool,
    ) void {
        if (self.active_tab != .inbox) self.closeColumbusExplorer();
        self.settings_stack.setVisibleChildName(switch (self.active_tab) {
            .layout => if (sessions_visible) "sessions" else "layout",
            .inbox => "inbox",
            .settings => "settings",
        });
        const was_rendering = self.rendering;
        self.rendering = true;
        self.mode_button.setActive(@intFromBool(self.active_tab == .layout));
        self.iphone_button.setActive(@intFromBool(self.active_tab == .inbox));
        self.resources_button.setActive(@intFromBool(self.active_tab == .settings));
        self.rendering = was_rendering;
        self.sessions_panel.as(gtk.Widget).setSizeRequest(
            self.map_width - (2 * layout_policy.controller_section_margin),
            -1,
        );
        self.layout_scroller.as(gtk.Widget).setSizeRequest(
            self.map_width,
            -1,
        );
        self.layout_scroller.setMaxContentWidth(
            layout_policy.layoutMapContentWidth(self.map_width),
        );

        self.pane_content.setSizeRequest(
            self.controllerWidth(),
            -1,
        );
        if (self.host_alive and self.isVisible()) {
            self.host_window.resizePolarStationPane(
                self.controllerWidth(),
            );
        }
    }

    fn availablePanelWidth(self: *const Controller) c_int {
        var available = self.host_window.as(gtk.Widget).getWidth();
        if (self.host_window.as(gtk.Window).isMaximized() == 0 and self.host_window.as(gtk.Window).isFullscreen() == 0) {
            if (self.host_window.as(gtk.Native).getSurface()) |surface| if (self.host_window.as(gtk.Widget).getDisplay().getMonitorAtSurface(surface)) |monitor| {
                var geometry: gdk.Rectangle = undefined;
                monitor.getGeometry(&geometry);
                available = geometry.f_width;
            };
        }
        return @max(0, available - 321);
    }

    fn admitsPanels(self: *Controller, sessions: bool, tab: layout_policy.ControlCenterTab) bool {
        const width = layout_policy.controllerWidth(tab, sessions, self.map_width);
        if (width <= self.availablePanelWidth()) return true;
        self.window_title.setSubtitle("Not enough room: close Sessions or enlarge the window");
        return false;
    }

    fn controllerWidth(self: *const Controller) c_int {
        return layout_policy.controllerWidth(self.active_tab, false, self.map_width);
    }

    fn setControlCenterWidth(self: *Controller, requested: c_int, commit: bool) void {
        const selected = layout_policy.resizedPageWidth(self.active_tab, false, @min(requested, self.availablePanelWidth()));
        if (selected == self.map_width) {
            // The final release still commits the last live resize.
            if (commit) if (self.width_preferences_store) |*preferences| { preferences.save(selected) catch {}; };
            return;
        }
        self.map_width = selected;
        self.inbox_scroller.as(gtk.Widget).setSizeRequest(selected, -1);
        self.updateMapBodyGeometry();
        if (commit) if (self.width_preferences_store) |*preferences| { preferences.save(selected) catch {}; };
        self.applySidebarLayout(self.sessions_visible);
    }

    fn updateMapBodyGeometry(self: *Controller) void {
        for (self.pane_buttons.items) |pane| pane.updateDensity(self.map_width);
        for (self.map_bodies.items) |body| body.updateGeometry(self.map_width);
        self.layout_box.as(gtk.Widget).queueResize();
    }

    // Gesture offsets are relative to the handle, which moves with the Map.
    // Surface coordinates stay fixed while that handle is reallocated.
    fn widthDragSurfaceX(gesture: *gtk.GestureDrag) ?f64 {
        const event = gesture.as(gtk.EventController).getCurrentEvent() orelse return null;
        var x: f64 = 0;
        var y: f64 = 0;
        return if (event.getPosition(&x, &y) != 0) x else null;
    }

    fn widthResizeDragBegin(gesture: *gtk.GestureDrag, _: f64, _: f64, self: *Controller) callconv(.c) void {
        self.width_drag_start = self.controllerWidth();
        self.width_drag_pointer_start = widthDragSurfaceX(gesture);
    }

    fn widthResizeDragUpdate(gesture: *gtk.GestureDrag, _: f64, _: f64, self: *Controller) callconv(.c) void {
        const start = self.width_drag_pointer_start orelse return;
        const current = widthDragSurfaceX(gesture) orelse return;
        self.setControlCenterWidth(self.width_drag_start + @as(c_int, @intFromFloat(current - start)), false);
    }

    fn widthResizeDragEnd(gesture: *gtk.GestureDrag, _: f64, _: f64, self: *Controller) callconv(.c) void {
        if (self.width_drag_pointer_start) |start| {
            const current = widthDragSurfaceX(gesture) orelse start + @as(f64, @floatFromInt(self.controllerWidth() - self.width_drag_start));
            self.setControlCenterWidth(self.width_drag_start + @as(c_int, @intFromFloat(current - start)), true);
        }
        self.width_drag_pointer_start = null;
    }

    fn renderWorkspaceMap(
        self: *Controller,
        workspace_map: *const control.WorkspaceMap,
    ) void {
        for (self.map_action_popovers.items) |popover| {
            if (popover.as(gtk.Widget).getVisible() != 0) return;
            if (popover.as(gtk.Widget).getMapped() != 0) return;
            if (popover.as(gtk.Widget).getParent()) |parent| {
                if (gobject.ext.cast(gtk.MenuButton, parent)) |menu| {
                    if (menu.getActive() != 0) return;
                }
            }
        }
        if (self.active_tab != .layout) return;
        if (!self.map_inputs.changed(self.allocator, .{
            .workspace_id = workspace_map.workspace_id,
            .revision = workspace_map.desired_revision,
            .structure = workspace_map.structure_fingerprint,
            .selected_tab = workspace_map.selected_tab_id,
            .selected_pane = workspace_map.selected_pane_id,
            .generation = self.map_rows.generation,
            .sequence = self.map_rows.sequence,
            .located_pane = self.located_pane_id,
            .folded_expanded = workspace_map.folded_tabs_expanded,
            .expanded = self.sessions_visible,
        })) return;
        var folded_count: usize = 0;
        for (workspace_map.tabs) |tab| {
            if (tab.folded) folded_count += 1;
        }
        const can_fold = workspace_map.tabs.len - folded_count > 1;
        const expanded = self.sessions_visible;
        const group_open = workspace_map.folded_tabs_expanded;
        const Entry = struct {
            index: usize,
            number: ?usize,
            fingerprint: u64,
            existing: ?LayoutCard,
        };
        const entries = self.allocator.alloc(Entry, workspace_map.tabs.len) catch return;
        defer self.allocator.free(entries);
        var count: usize = 0;
        const numbers = self.tabNumbers();
        for (workspace_map.tabs, 0..) |tab, index| {
            if (tab.folded and !group_open and !tab.selected) continue;
            const number = ordinalAt(numbers, index);
            // Selection can move without a structural receipt. Keep it separate
            // from row content when deciding whether to reuse the card.
            const group = self.map_rows.tabs.getPtr(tab.id);
            const selected = tab.selected or for (tab.panes) |pane| {
                if (pane.selected) break true;
            } else false;
            const cached = if (group) |rows| rows.card_fingerprint else null;
            const fingerprint = (if (selected) null else cached) orelse rowFingerprint(.{
                .workspace = workspace_map.workspace_id,
                .tab = tab,
                .index = index,
                .count = workspace_map.tabs.len,
            });
            if (group) |rows| rows.card_fingerprint = if (selected) null else fingerprint;
            const existing = for (self.layout_cards.items) |card| {
                if (card.fingerprint == fingerprint) break card;
            } else null;
            entries[count] = .{ .index = index, .number = number, .fingerprint = fingerprint, .existing = existing };
            count += 1;
        }
        self.layout_cards.ensureTotalCapacity(self.allocator, count) catch return;
        const visible = entries[0..count];
        if (self.layout_fold_origin != null) {
            self.captureLayoutScrollAnchor(visible);
        }
        for (self.layout_cards.items) |card| {
            for (visible) |entry| {
                if (entry.existing) |existing| {
                    if (existing.root == card.root) break;
                }
            } else self.retireLayoutCard(card.root);
        }
        self.layout_cards.clearRetainingCapacity();

        var previous: [2]?*gtk.Widget = .{ null, self.compact_folded_header.as(gtk.Widget) };
        var flow_positions: [2]c_int = .{ 0, 0 };
        for (visible) |entry| {
            const index = entry.index;
            const tab = &workspace_map.tabs[index];
            const card = entry.existing orelse self.makeTabCard(tab, index, workspace_map.tabs.len, entry.number, entry.fingerprint) catch continue;
            layout_view.setTabNumber(card.tab_number, entry.number);
            const group: usize = @intFromBool(tab.folded);
            card.fold_button.setSensitive(@intFromBool(tab.folded or can_fold));
            if (expanded) {
                const flow = if (tab.folded) self.expanded_folded_cards else self.expanded_cards;
                placeExpandedCard(flow, card.root, flow_positions[group]);
                flow_positions[group] += 1;
            } else {
                const compact = self.layout_box.as(gtk.Widget);
                if (card.root.getParent() != compact) {
                    _ = card.root.as(gobject.Object).refSink();
                    defer card.root.as(gobject.Object).unref();
                    self.unparentLayoutCard(card.root);
                    self.layout_box.insertChildAfter(card.root, previous[group]);
                } else if (card.root.getPrevSibling() != previous[group]) {
                    self.layout_box.reorderChildAfter(card.root, previous[group]);
                }
                previous[group] = card.root;
            }
            self.layout_cards.appendAssumeCapacity(card);
        }

        const compact_header = self.compact_folded_header.as(gtk.Widget);
        if (compact_header.getPrevSibling() != previous[0]) self.layout_box.reorderChildAfter(compact_header, previous[0]);
        compact_header.setVisible(@intFromBool(folded_count != 0 and !expanded));
        self.expanded_folded_header.as(gtk.Widget).setVisible(@intFromBool(folded_count != 0 and expanded));
        self.expanded_folded_cards.as(gtk.Widget).setVisible(@intFromBool(folded_count != 0 and (group_open or count > workspace_map.tabs.len - folded_count)));
        if (folded_count != 0) layout_view.updateFoldedHeader(
            self.allocator,
            if (expanded) self.expanded_folded_header else self.compact_folded_header,
            folded_count,
            group_open,
        );
        if (self.workspace_manager) |manager| {
            manager.live_tab_count = workspace_map.tabs.len;
            manager.live_tiles = if (expanded) &self.pane_buttons else null;
            if (expanded) {
                manager.queueExpandedCardLayout();
            } else {
                for (self.pane_buttons.items) |pane| pane.updateDensity(self.map_width);
            }
        }
    }

    const LayoutCard = struct {
        fingerprint: u64,
        root: *gtk.Widget,
        tab_number: *gtk.Label,
        fold_button: *gtk.Widget,
    };

    fn placeExpandedCard(flow: *gtk.FlowBox, card: *gtk.Widget, index: c_int) void {
        const child = if (card.getParent()) |parent| gobject.ext.cast(gtk.FlowBoxChild, parent) else null;
        if (child) |slot| {
            const widget = slot.as(gtk.Widget);
            if (widget.getParent() == flow.as(gtk.Widget) and slot.getIndex() == index) return;
            // Move the existing wrapper and keep the callers' card and Pane widgets.
            const old_flow = gobject.ext.cast(gtk.FlowBox, widget.getParent().?).?;
            _ = widget.as(gobject.Object).ref();
            defer widget.as(gobject.Object).unref();
            old_flow.remove(widget);
            flow.insert(widget, index);
        } else {
            _ = card.as(gobject.Object).refSink();
            defer card.as(gobject.Object).unref();
            if (card.getParent()) |parent| gobject.ext.cast(gtk.Box, parent).?.remove(card);
            flow.insert(card, index);
        }
    }

    fn unparentLayoutCard(self: *Controller, card: *gtk.Widget) void {
        const parent = card.getParent() orelse return;
        if (parent == self.layout_box.as(gtk.Widget)) {
            self.layout_box.remove(card);
        } else if (gobject.ext.cast(gtk.FlowBoxChild, parent)) |wrapper| {
            wrapper.setChild(null);
            const flow = gobject.ext.cast(gtk.FlowBox, parent.getParent().?).?;
            flow.remove(parent);
        }
    }

    fn retireLayoutCard(self: *Controller, card: *gtk.Widget) void {
        if (self.pane_summary_popover) |popover| {
            if (popover.as(gtk.Widget).isAncestor(card) != 0) self.closePaneSummaryPopover();
        }
        var index: usize = self.map_action_popovers.items.len;
        while (index > 0) {
            index -= 1;
            if (self.map_action_popovers.items[index].as(gtk.Widget).isAncestor(card) != 0)
                _ = self.map_action_popovers.swapRemove(index);
        }
        index = self.map_popovers.items.len;
        while (index > 0) {
            index -= 1;
            if (self.map_popovers.items[index].as(gtk.Widget).isAncestor(card) != 0)
                detachPopover(self.map_popovers.swapRemove(index));
        }
        index = self.pane_buttons.items.len;
        while (index > 0) {
            index -= 1;
            if (self.pane_buttons.items[index].tile.isAncestor(card) != 0) _ = self.pane_buttons.swapRemove(index);
        }
        index = self.map_bodies.items.len;
        while (index > 0) {
            index -= 1;
            if (self.map_bodies.items[index].widget.isAncestor(card) != 0) _ = self.map_bodies.swapRemove(index);
        }
        self.unparentLayoutCard(card);
    }

    fn layoutScroller(self: *Controller) ?*gtk.ScrolledWindow {
        if (!self.sessions_visible) return self.layout_scroller;
        const manager = self.workspace_manager orelse return null;
        return manager.layout_scroll;
    }

    fn captureLayoutScrollAnchor(self: *Controller, entries: anytype) void {
        if (self.layout_scroll_anchor != null) return;
        const scroll = self.layoutScroller() orelse return;
        const viewport = scroll.as(gtk.Widget);
        const clock = viewport.getFrameClock() orelse return;
        const origin = self.layout_fold_origin orelse return;
        var x: f64 = 0;
        var action_y: f64 = 0;
        if (origin.translateCoordinates(viewport, 0, 0, &x, &action_y) == 0) return;
        var closest = std.math.inf(f64);
        var anchor: ?*gtk.Widget = null;
        var offset: f64 = 0;
        const adjustment = scroll.getVadjustment();
        for (entries) |entry| {
            const card = entry.existing orelse continue;
            var y: f64 = 0;
            if (card.root.getMapped() == 0 or card.root.translateCoordinates(viewport, 0, 0, &x, &y) == 0) continue;
            if (y >= adjustment.getPageSize() or y + @as(f64, @floatFromInt(card.root.getHeight())) <= 0) continue;
            const distance = @abs(y - action_y);
            if (distance >= closest) continue;
            closest = distance;
            anchor = card.root;
            offset = y;
        }
        const row = anchor orelse return;
        _ = row.as(gobject.Object).ref();
        _ = clock.as(gobject.Object).ref();
        self.layout_scroll_anchor = .{
            .row = row,
            .offset = offset,
            .original_value = adjustment.getValue(),
            .clock = clock,
            .handler = gdk.FrameClock.signals.after_paint.connect(clock, *Controller, restoreLayoutScrollAnchor, self, .{ .after = true }),
        };
        clock.requestPhase(gdk.FrameClockPhase.flags_after_paint);
    }

    fn restoreLayoutScrollAnchor(_: *gdk.FrameClock, self: *Controller) callconv(.c) void {
        const anchor = self.layout_scroll_anchor orelse return;
        defer self.cancelLayoutScrollAnchor();
        const scroll = self.layoutScroller() orelse return;
        const adjustment = scroll.getVadjustment();
        var x: f64 = 0;
        var y: f64 = 0;
        if (anchor.row.getMapped() == 0 or anchor.row.translateCoordinates(scroll.as(gtk.Widget), 0, 0, &x, &y) == 0) return;
        const value = adjustment.getValue() + y - anchor.offset;
        adjustment.setValue(session_interaction.restoredScrollOffset(value, adjustment.getUpper(), adjustment.getPageSize()));
    }

    fn cancelLayoutScrollAnchor(self: *Controller) void {
        const anchor = self.layout_scroll_anchor orelse return;
        self.layout_scroll_anchor = null;
        gobject.signalHandlerDisconnect(anchor.clock.as(gobject.Object), anchor.handler);
        anchor.clock.as(gobject.Object).unref();
        anchor.row.as(gobject.Object).unref();
    }

    fn toggleFoldedTabs(button: *gtk.Button, self: *Controller) callconv(.c) void {
        self.layout_fold_origin = button.as(gtk.Widget);
        defer self.layout_fold_origin = null;
        self.dispatch(.{ .tab_group = .{ .operation = .toggle } });
    }

    fn foldTabClicked(button: *gtk.Button, context: *TabButtonContext) callconv(.c) void {
        const controller = context.controller;
        const allocator = controller.allocator;
        const id = allocator.dupe(u8, context.tab_id) catch return;
        defer allocator.free(id);
        controller.layout_fold_origin = button.as(gtk.Widget);
        defer controller.layout_fold_origin = null;
        controller.dispatch(.{ .tab_group = .{ .operation = if (context.folded) .restore else .fold, .tab_id = id } });
    }

    fn clearSessionLocate(self: *Controller) void {
        if (self.locate_clock) |clock| {
            gobject.signalHandlerDisconnect(clock.as(gobject.Object), self.locate_paint_handler);
            clock.as(gobject.Object).unref();
            self.locate_clock = null;
        }
        if (self.locate_animation) |animation| {
            animation.pause();
            animation.as(gobject.Object).unref();
            self.locate_animation = null;
        }
        for (self.pane_buttons.items) |pane| {
            pane.tile.removeCssClass("polar-pane-located");
            pane.tile.setOpacity(1);
        }
        if (self.pending_notice) |notice| notice.deinit();
        self.pending_notice = null;
        if (self.located_pane_id) |id| self.allocator.free(id);
        if (self.located_workspace_id) |id| self.allocator.free(id);
        self.located_pane_id = null;
        self.located_workspace_id = null;
        self.locate_pulse_pending = false;
        self.locate_value = 1;
    }

    fn matchesAttention(self: *Controller, notice: AttentionNotice) bool {
        const executor = self.native_executor orelse return false;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return false;
        if (!std.mem.eql(u8, workspace.workspace_id, notice.workspace_id)) return false;
        const pane = executor.nativePaneView(notice.pane_id) orelse return false;
        if (!std.mem.eql(u8, pane.tab_id, notice.tab_id) or
            !std.mem.eql(u8, pane.execution_target_id, notice.execution_target_id) or
            !std.mem.eql(u8, pane.tmux_session_id, notice.tmux_session_id)) return false;
        const cache = self.model.session_cache orelse return false;
        const attention = cache.attention(pane.execution_target_id, pane.tmux_session_id) orelse return false;
        return attention.attention_since_ms == notice.attention_since_ms;
    }

    // Transfer ownership only when the first paint is scheduled.
    pub fn presentAttention(self: *Controller, parsed: std.json.Parsed(AttentionNotice)) bool {
        const notice = parsed.value;
        if (!self.host_alive or !self.matchesAttention(notice)) return false;
        self.cancelPendingPaneSummary();
        self.clearSessionLocate();
        if (self.sessions_visible) self.changeExpandedLayout(false, null);
        self.show();
        self.selectTab(.layout);
        if (self.active_tab != .layout) return false;
        const clock = self.layout_box.as(gtk.Widget).getFrameClock() orelse return false;
        const pane_id = self.allocator.dupe(u8, notice.pane_id) catch return false;
        self.located_workspace_id = self.allocator.dupe(u8, notice.workspace_id) catch {
            self.allocator.free(pane_id);
            return false;
        };
        self.located_pane_id = pane_id;
        self.pending_notice = parsed;
        self.locate_pulse_pending = true;
        self.locate_value = 0;
        @import("ipc_client.zig").trace(55, pane_id, 0);
        _ = clock.as(gobject.Object).ref();
        self.locate_clock = clock;
        self.locate_paint_handler = gdk.FrameClock.signals.after_paint.connect(clock, *Controller, locatePainted, self, .{ .after = true });
        clock.requestPhase(gdk.FrameClockPhase.flags_after_paint);
        return true;
    }

    fn locatePainted(clock: *gdk.FrameClock, self: *Controller) callconv(.c) void {
        gobject.signalHandlerDisconnect(clock.as(gobject.Object), self.locate_paint_handler);
        self.locate_clock = null;
        defer clock.as(gobject.Object).unref();
        const id = self.located_pane_id orelse return;
        for (self.pane_buttons.items) |pane| {
            if (!std.mem.eql(u8, pane.pane_id, id)) continue;
            var x: f64 = 0;
            var y: f64 = 0;
            if (pane.tile.translateCoordinates(self.layout_box.as(gtk.Widget), 0, 0, &x, &y) != 0) {
                self.layout_scroller.getVadjustment().clampPage(y, y + @as(f64, @floatFromInt(pane.tile.getHeight())));
            }
            @import("ipc_client.zig").trace(56, id, 0);
            break;
        }
        if (self.pending_notice) |pending| {
            self.pending_notice = null;
            defer pending.deinit();
            if (!self.isVisible() or self.active_tab != .layout or self.sessions_visible or !self.matchesAttention(pending.value)) {
                self.clearSessionLocate();
                return;
            }
            self.presentPaneSummaryById(pending.value.pane_id);
        }
        if (!self.locate_pulse_pending) return;
        self.locate_pulse_pending = false;
        const settings = gtk.Settings.getDefault() orelse return;
        var value = gobject.ext.Value.new(bool);
        defer value.unset();
        settings.as(gobject.Object).getProperty("gtk-enable-animations", &value);
        if (value.getBoolean() == 0) {
            self.locateFrameValue(1);
            return;
        }
        // One native animation: three pulses, 1200ms total, no polling source.
        const target = adw.CallbackAnimationTarget.new(locateFrame, self, null);
        const animation = adw.TimedAnimation.new(self.layout_box.as(gtk.Widget), 0, 1, 1200, target.as(adw.AnimationTarget));
        animation.setEasing(.linear);
        self.locate_animation = animation.as(adw.Animation);
        animation.as(adw.Animation).play();
    }

    fn locateOpacity(self: *const Controller) f64 {
        return 0.55 + 0.45 * @cos(self.locate_value * 3 * 2 * std.math.pi);
    }
    fn locateFrame(value: f64, data: ?*anyopaque) callconv(.c) void {
        const self: *Controller = @ptrCast(@alignCast(data orelse return));
        self.locateFrameValue(value);
    }
    fn locateFrameValue(self: *Controller, value: f64) void {
        self.locate_value = value;
        const id = self.located_pane_id orelse return;
        for (self.pane_buttons.items) |pane| {
            if (std.mem.eql(u8, pane.pane_id, id)) pane.tile.setOpacity(self.locateOpacity());
        }
    }

    fn nativeSelectedTabID(self: *const Controller) ?[]const u8 {
        const executor = self.native_executor orelse return null;
        return executor.nativeSelectedTabId();
    }

    fn nativeSessionAssignment(
        self: *const Controller,
        execution_target_id: []const u8,
        tmux_session_id: []const u8,
    ) ?presentation_executor.NativeSessionAssignment {
        const executor = self.native_executor orelse return null;
        return executor.nativeSessionAssignment(
            execution_target_id,
            tmux_session_id,
        );
    }

    fn makeTabCard(
        self: *Controller,
        tab: *const control.Tab,
        tab_index: usize,
        tab_count: usize,
        number: ?usize,
        fingerprint: u64,
    ) !LayoutCard {
        const view = try layout_view.makeTabCard(self.allocator, tab, tab_index, tab_count, number, self.map_width, null);
        const card = view.root;
        const select = view.select;
        const header_actions = view.actions;
        const context = try self.makeTabButtonContext(
            tab,
            tab_index,
            tab_count,
        );
        context.card = card.as(gtk.Widget);
        context.folded = tab.folded;
        const fold = gtk.Button.newFromIconName(if (tab.folded) "go-top-symbolic" else "go-bottom-symbolic");
        const fold_widget = fold.as(gtk.Widget);
        fold_widget.addCssClass("flat");
        @import("form_controls.zig").describeIconButton(fold_widget, if (tab.folded) "Restore Tab" else "Move to Folded");
        connect(fold, TabButtonContext, foldTabClicked, context);
        header_actions.append(fold_widget);
        card.as(gobject.Object).weakRef(
            tabButtonContextWeakNotify,
            context,
        );
        const drop_target = gtk.DropTarget.new(
            gobject.ext.types.string,
            gdk.DragAction.flags_move,
        );
        drop_target.setPreload(1);
        _ = gtk.DropTarget.signals.enter.connect(drop_target, *TabButtonContext, tabDropMotion, context, .{});
        _ = gtk.DropTarget.signals.motion.connect(drop_target, *TabButtonContext, tabDropMotion, context, .{});
        _ = gtk.DropTarget.signals.leave.connect(drop_target, *TabButtonContext, tabDropLeave, context, .{});
        _ = gtk.DropTarget.signals.drop.connect(
            drop_target,
            *TabButtonContext,
            paneDroppedOnTab,
            context,
            .{},
        );
        card.as(gtk.Widget).addController(
            drop_target.as(gtk.EventController),
        );

        connect(select, Controller, tabClicked, self);
        const tab_drag = gtk.DragSource.new();
        tab_drag.setActions(gdk.DragAction.flags_move);
        _ = gtk.DragSource.signals.prepare.connect(tab_drag, *TabButtonContext, tabDragPrepare, context, .{});
        _ = gtk.DragSource.signals.drag_end.connect(tab_drag, *TabButtonContext, tabDragEnd, context, .{});
        _ = gtk.DragSource.signals.drag_cancel.connect(tab_drag, *TabButtonContext, tabDragCancel, context, .{});
        select.as(gtk.Widget).addController(tab_drag.as(gtk.EventController));
        const card_menu = gtk.MenuButton.new();
        card_menu.as(gtk.Widget).setSizeRequest(32, 32);
        card_menu.setIconName("view-more-symbolic");
        card_menu.setCanShrink(1);
        card_menu.as(gtk.Widget).addCssClass("flat");
        card_menu.as(gtk.Widget).setTooltipText("Tab actions");
        const card_popover = gtk.Popover.new();
        const card_actions = menuBox();
        card_popover.setChild(card_actions.as(gtk.Widget));
        card_menu.setPopover(card_popover);
        try self.trackMapActionPopover(card_popover);
        context.actions_popover = card_popover;
        header_actions.append(card_menu.as(gtk.Widget));

        const rename = gtk.Button.newWithLabel("Rename Tab…");
        rename.as(gtk.Widget).addCssClass("flat");
        renderActionState(self.allocator, rename, &tab.rename_action);
        connect(rename, TabButtonContext, tabRenameClicked, context);
        card_actions.append(rename.as(gtk.Widget));

        connect(view.move_earlier, TabButtonContext, tabMoveEarlierClicked, context);
        connect(view.move_later, TabButtonContext, tabMoveLaterClicked, context);

        const delete = gtk.MenuButton.new();
        delete.setIconName("user-trash-symbolic");
        delete.setCanShrink(1);
        delete.as(gtk.Widget).addCssClass("flat");
        delete.as(gtk.Widget).addCssClass("destructive-action");
        renderMenuButtonState(self.allocator, delete, &tab.delete_action);
        if (tab.delete_action.confirmation) |confirmation| {
            const delete_popover = gtk.Popover.new();
            const delete_box = menuBox();
            const delete_title = try ownedLabel(
                self.allocator,
                confirmation.title,
                "heading",
            );
            const delete_message = try ownedLabel(
                self.allocator,
                confirmation.message,
                "caption",
            );
            const delete_actions = gtk.Box.new(.horizontal, 6);
            const delete_cancel = gtk.Button.newWithLabel("Cancel");
            const confirm_label = try self.allocator.dupeSentinel(
                u8,
                confirmation.confirm_label, 0);
            defer self.allocator.free(confirm_label);
            const delete_submit = gtk.Button.newWithLabel(confirm_label);
            delete_submit.as(gtk.Widget).addCssClass("destructive-action");
            delete_actions.append(delete_cancel.as(gtk.Widget));
            delete_actions.append(delete_submit.as(gtk.Widget));
            delete_box.append(delete_title.as(gtk.Widget));
            delete_box.append(delete_message.as(gtk.Widget));
            delete_box.append(delete_actions.as(gtk.Widget));
            delete_popover.setChild(delete_box.as(gtk.Widget));
            delete.setPopover(delete_popover);
            try self.trackMapActionPopover(delete_popover);
            context.delete_popover = delete_popover;
            connect(
                delete_cancel,
                TabButtonContext,
                tabDeleteCancelClicked,
                context,
            );
            connect(
                delete_submit,
                TabButtonContext,
                tabDeleteSubmitClicked,
                context,
            );
        } else {
            delete.as(gtk.Widget).setSensitive(0);
        }
        delete.setLabel("Delete Tab…");
        card_actions.append(delete.as(gtk.Widget));
        try self.map_bodies.append(self.allocator, view.body);
        for (view.tiles[0..view.count]) |pane| try self.connectPaneTile(tab, pane);
        for (view.visibility[0..view.visibility_count]) |change| {
            const binding = try self.makePaneButtonContext(tab.id, change.id);
            binding.hide = change.hidden;
            change.button.as(gobject.Object).weakRef(paneButtonContextWeakNotify, binding);
            connect(change.button, PaneButtonContext, visibilityClicked, binding);
        }
        return .{ .fingerprint = fingerprint, .root = card.as(gtk.Widget), .tab_number = view.tab_number, .fold_button = fold_widget };
    }

    fn connectPaneTile(self: *Controller, tab: *const control.Tab, pane_ref: PaneButtonRef) !void {
        const tile = pane_ref.tile;
        const context = try self.makePaneButtonContext(
            tab.id,
            pane_ref.pane_id,
        );
        pane_ref.tile.as(gobject.Object).weakRef(
            paneButtonContextWeakNotify,
            context,
        );

        const button = pane_ref.button;
        context.button = button;
        // Selection belongs to the containing card; this is not a primary action.
        connect(button, PaneButtonContext, paneClicked, context);
        // Observe the press without introducing a competing gesture recognizer.
        // GTK still owns drag thresholds, pointer grabs and button arbitration.
        const pointer = gtk.EventControllerLegacy.new();
        pointer.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.EventControllerLegacy.signals.event.connect(pointer, *Controller, panePointerEvent, self, .{});
        button.as(gtk.Widget).addController(pointer.as(gtk.EventController));
        const drag_source = gtk.DragSource.new();
        drag_source.setActions(gdk.DragAction.flags_move);
        drag_source.as(gtk.GestureSingle).setButton(1);
        drag_source.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.DragSource.signals.drag_begin.connect(drag_source, *PaneButtonContext, paneDragBegin, context, .{});
        _ = gtk.DragSource.signals.drag_cancel.connect(drag_source, *PaneButtonContext, paneDragCancel, context, .{});
        _ = gtk.DragSource.signals.drag_end.connect(drag_source, *PaneButtonContext, paneDragEnd, context, .{});
        _ = gtk.DragSource.signals.prepare.connect(
            drag_source,
            *PaneButtonContext,
            paneDragPrepare,
            context,
            .{},
        );
        button.as(gtk.Widget).addController(
            drag_source.as(gtk.EventController),
        );
        const pane_drop = gtk.DropTarget.new(gobject.ext.types.string, gdk.DragAction.flags_move);
        pane_drop.setPreload(1);
        _ = gtk.DropTarget.signals.enter.connect(pane_drop, *PaneButtonContext, paneDropMotion, context, .{});
        _ = gtk.DropTarget.signals.motion.connect(pane_drop, *PaneButtonContext, paneDropMotion, context, .{});
        _ = gtk.DropTarget.signals.leave.connect(pane_drop, *PaneButtonContext, paneDropLeave, context, .{});
        _ = gtk.DropTarget.signals.drop.connect(pane_drop, *PaneButtonContext, paneDroppedOnPane, context, .{});
        button.as(gtk.Widget).addController(pane_drop.as(gtk.EventController));

        if (self.located_pane_id) |id| {
            if (std.mem.eql(u8, id, pane_ref.pane_id)) {
                tile.addCssClass("polar-pane-located");
                tile.setOpacity(self.locateOpacity());
            }
        }
        self.pane_buttons.append(self.allocator, pane_ref) catch {};
        const context_menu = gtk.Popover.new();
        const context_box = menuBox();
        const restart = gtk.Button.newWithLabel("Restart Codex…");
        restart.as(gtk.Widget).setVisible(0);
        context_box.append(restart.as(gtk.Widget));
        context.restart_button = restart;
        connect(restart, PaneButtonContext, paneRestartClicked, context);
        const remove = gtk.Button.newWithLabel(
            if (tab.panes.len == 1)
                "Remove Pane (Keep Empty Tab)"
            else
                "Remove from Tab",
        );
        remove.as(gtk.Widget).addCssClass("destructive-action");
        context_box.append(remove.as(gtk.Widget));
        context_menu.setChild(context_box.as(gtk.Widget));
        context_menu.as(gtk.Widget).setParent(button.as(gtk.Widget));
        self.map_popovers.append(self.allocator, context_menu) catch {};
        self.trackMapActionPopover(context_menu) catch {};
        context.context_menu = context_menu;
        context.remove_button = remove;
        connect(remove, PaneButtonContext, paneRemoveClicked, context);
        const context_click = gtk.GestureClick.new();
        context_click.as(gtk.GestureSingle).setButton(3);
        _ = gtk.GestureClick.signals.released.connect(
            context_click,
            *PaneButtonContext,
            paneContextMenuClicked,
            context,
            .{},
        );
        button.as(gtk.Widget).addController(
            context_click.as(gtk.EventController),
        );
    }

    fn renderBottomBar(
        self: *Controller,
        projection: *const control.Projection,
    ) void {
        if (!self.bottom_inputs.changed(self.allocator, .{ .actions = projection.projected_actions, .bottom = projection.bottom_bar, .header = projection.header, .sessions = self.sessions_visible, .layout = self.active_tab == .layout, .inbox = self.active_tab == .inbox })) return;
        const sessions = projection.action("sessions.toggle");
        const layout = projection.action("presentation.layout.toggle");
        const inbox_action = projection.action("presentation.inbox.toggle");
        const resources = projection.action("resources.open");
        const more = projection.action("more.open");
        if (sessions) |action| {
            var sessions_action = action.*;
            sessions_action.selected = self.sessions_visible;
            renderToggleState(
                self.allocator,
                self.sessions_button,
                self.sessions_button_label,
                &sessions_action,
            );
        }
        if (layout) |action| {
            var mode_action = action.*;
            mode_action.selected = self.active_tab == .layout;
            renderToggleState(
                self.allocator,
                self.mode_button,
                self.mode_button_label,
                &mode_action,
            );
        }
        if (inbox_action) |action| {
            var projected = action.*;
            projected.selected = self.active_tab == .inbox;
            renderToggleState(
                self.allocator,
                self.iphone_button,
                self.iphone_button_label,
                &projected,
            );
        }
        if (resources) |action| {
            var projected = action.*;
            projected.selected = self.active_tab == .settings;
            renderToggleState(self.allocator, self.resources_button, self.resources_button_label, &projected);
        }
        if (more) |action| {
            renderMenuButtonState(
                self.allocator,
                self.more_menu,
                action,
            );
            setLabel(
                self.allocator,
                self.more_menu_label,
                action.label,
            ) catch {};
        }
    }

    fn renderMoreMenu(
        self: *Controller,
        projection: *const control.Projection,
    ) void {
        if (!self.more_inputs.changed(self.allocator, .{ projection.action("managed.terminal.font.size"), projection.action("iphone.open"), projection.action("workspace.create") })) return;
        clearBox(self.more_menu_box);

        const font_size = menuRowButton(
            "font-select-symbolic",
            "Ghostty Font Size…",
        );
        font_size.button.as(gtk.Widget).addCssClass("flat");
        if (projection.action("managed.terminal.font.size")) |action| {
            renderActionState(self.allocator, font_size.button, action);
            connect(font_size.button, Controller, fontSizeClicked, self);
        } else {
            font_size.button.as(gtk.Widget).setSensitive(0);
        }

        const first_divider = gtk.Separator.new(.horizontal);

        const new_workspace = menuRowButton(
            "tab-new-symbolic",
            "New Workspace",
        );

        const iphone = menuRowButton("phone-symbolic", "iPhone Companion…");
        iphone.button.as(gtk.Widget).addCssClass("flat");
        if (projection.action("iphone.open")) |action| {
            renderActionState(self.allocator, iphone.button, action);
            connect(iphone.button, Controller, iphoneClicked, self);
        } else {
            iphone.button.as(gtk.Widget).setSensitive(0);
        }
        new_workspace.button.as(gtk.Widget).addCssClass("flat");
        if (projection.action("workspace.create")) |action| {
            renderActionState(self.allocator, new_workspace.button, action);
            connect(new_workspace.button, Controller, newWorkspaceClicked, self);
        } else {
            new_workspace.button.as(gtk.Widget).setSensitive(0);
        }

        self.more_menu_box.append(font_size.button.as(gtk.Widget));
        self.more_menu_box.append(first_divider.as(gtk.Widget));
        self.more_menu_box.append(new_workspace.button.as(gtk.Widget));
        self.more_menu_box.append(iphone.button.as(gtk.Widget));
    }

    pub const ColumbusSource=struct { owner: []const u8, endpoint: []const u8, thread: []const u8 };
    const ColumbusEvidence = struct { before: [:0]const u8, matched: [:0]const u8, after: [:0]const u8, question: ?[]const u8 = null };
    const ColumbusHit = struct {
        evidence: ?ColumbusEvidence = null,
        paraphrase: ?[]const u8 = null, repo_name: ?[]const u8 = null,
        source: ColumbusSource, keywords:?[]const []const u8=null, input_id:?[]const u8=null,
        host: []const u8, title: [:0]const u8, path: ?[]const u8, repo: ?[]const u8, project: ?[]const u8 = null, excerpt: []const u8,
        confirmed_paths: []const []const u8 = &.{}, reason: ?[]const u8 = null, latest_input_ms: ?i64 = null, relevance: ?[]const u8 = null,
    };
    pub const ColumbusLane = enum { query, preview, open, classification, library, history };
    const ColumbusCursor = struct { revision: []const u8, provider_cursor: ?[]const u8, item_index: u8, bytes_read: u32, anchor_item: ?[]const u8 };
    const Opened = struct { source: ColumbusSource, terminal: ?control.SessionIdentity, @"error": ?[]const u8 };
    const ColumbusHistory = struct {
        page: std.json.Parsed(ColumbusFrame), checked: []bool, query: []u8, group: c_int, order: c_int,
        fn deinit(item: *ColumbusHistory, allocator: std.mem.Allocator) void {
            item.page.deinit(); allocator.free(item.checked); allocator.free(item.query);
        }
    };
    const ColumbusFilter = struct { field: []const u8, label: ?[]const u8 = null, path: []const []const u8, count: usize };
    const ReviewGroup = struct { label: []const u8, members: []const usize };
    const ReviewDisplay = struct {
        result_page_version: u8 = 0,
        groups: struct { topic: []const ReviewGroup, host: []const ReviewGroup, repo: []const ReviewGroup },
        conditions: []const []const u8, suggestions: []const []const u8,
        parent_count: ?usize = null, can_continue: bool = false,
    };
    const SavedRow = struct { id: []const u8, title: []const u8, count: usize, saved_ms: u64 };
    const ColumbusFrame = struct { response: struct { request_id: []const u8, result: struct {
        scopes: []const HistoryScope = &.{}, gaps: []const HistoryScope = &.{}, status: []const u8 = "", step: u64 = 0, done: bool = false, scanned: usize = 0, skipped: usize = 0,
        results: []const SavedRow = &.{}, tree: ?[]const u8 = null, question: []const u8 = "", base: ?classification.Revision = null, draft: ?classification.Draft = null, active: []const classification.ActiveTree = &.{}, entries: []const classification.Entry = &.{}, entry: ?classification.Entry = null, more: bool = false,
        display: ?ReviewDisplay = null, view_id: []const u8 = "", search_id: []const u8 = "", batch: usize = 0, reviewed: usize = 0, narrowed: bool = false, filters: []const ColumbusFilter = &.{},
        ticket: ?[]const u8=null, size: ?usize=null, kind: []const u8, before: ?ColumbusCursor = null, sessions: []const Opened = &.{}, total: usize = 0, hits: []const ColumbusHit = &.{}, code: ?[]const u8 = null, answer:?[]const u8=null, content:?[]const u8=null, digest:?[]const u8=null, offset:usize=0,next:?usize=null,
    } } };

    fn clearColumbusTransfer(self:*Controller) void {
        if(self.columbus_digest)|id| self.allocator.free(id);
        self.columbus_bytes.deinit(self.allocator);
        self.columbus_bytes=.empty;self.columbus_digest=null;
    }
    const HistoryScope = struct { host: []const u8, endpoint: []const u8, harness: []const u8 };
    const HistoryPanel = struct {
        pending: ?[]u8 = null,
        source_page: ?std.json.Parsed(ColumbusFrame) = null,
        checks: std.ArrayList(*gtk.CheckButton) = .empty,
        rows: ?*gtk.Box = null,
        controls: ?*gtk.Box = null,
        status: ?*gtk.Label = null,
        step: u64 = 0,
        paused: bool = true,
        full: ?*gtk.CheckButton = null,
        start: ?*gtk.Button = null,
        pause: ?*gtk.Button = null,
        cancel: ?*gtk.Button = null,

        fn clear(panel: *HistoryPanel, allocator: std.mem.Allocator) void {
            if (panel.pending) |id| allocator.free(id);
            if (panel.source_page) |*page| page.deinit();
            panel.checks.deinit(allocator);
            panel.* = .{};
        }

        fn update(panel: *HistoryPanel, message: []const u8) void {
            const status = panel.status orelse return;
            var buf: [512]u8 = undefined;
            status.setText(std.fmt.bufPrintSentinel(&buf, "{s}", .{message}, 0) catch "History scan failed");
        }
    };

    fn buildHistoryPanel(self: *Controller, parent: *gtk.Box) void {
        const panel = &self.scan_history;
        const ribbon = gtk.Box.new(.horizontal, 6);
        panel.status = label("Unscanned sessions may be missing from search.", "caption");
        panel.status.?.setWrap(1);
        panel.status.?.as(gtk.Widget).setHexpand(1);
        ribbon.append(panel.status.?.as(gtk.Widget));
        const choose = gtk.Button.newWithLabel("Scan history…");
        connect(choose, Controller, historySources, self);
        ribbon.append(choose.as(gtk.Widget));
        parent.append(ribbon.as(gtk.Widget));
        const controls = gtk.Box.new(.vertical, 4);
        panel.controls = controls;
        const info = label("Select up to 16 sources. Only Codex is supported. Incremental scans skip sessions without a baseline.", "caption");
        info.setWrap(1);
        controls.append(info.as(gtk.Widget));
        const scroll = gtk.ScrolledWindow.new();
        scroll.setPolicy(.never, .automatic);
        scroll.as(gtk.Widget).setSizeRequest(-1,100);
        panel.rows = gtk.Box.new(.vertical, 2);
        scroll.setChild(panel.rows.?.as(gtk.Widget));
        controls.append(scroll.as(gtk.Widget));
        const actions = search_panel.actionFlow();
        panel.full = gtk.CheckButton.newWithLabel("Full history (includes closed sessions)");
        _ = gtk.CheckButton.signals.toggled.connect(panel.full.?, *Controller, historyChoiceChanged, self, .{});
        actions.append(panel.full.?.as(gtk.Widget));
        panel.start = gtk.Button.newWithLabel("Start scan");
        panel.pause = gtk.Button.newWithLabel("Pause");
        panel.cancel = gtk.Button.newWithLabel("Cancel");
        connect(panel.start.?,Controller,historyStart,self);
        connect(panel.pause.?,Controller,historyPause,self);
        connect(panel.cancel.?,Controller,historyCancel,self);
        for ([_]*gtk.Button{panel.start.?,panel.pause.?,panel.cancel.?}) |btn| actions.append(btn.as(gtk.Widget));
        controls.append(actions.as(gtk.Widget));
        controls.as(gtk.Widget).setVisible(0);
        parent.append(controls.as(gtk.Widget));
    }

    fn historySources(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const panel = &self.scan_history;
        if (panel.pending != null or panel.step != 0) return;
        panel.update("Reading configured sources…");
        @import("main.zig").requestColumbusResult(self.controller_id,.history,.{.kind="history_sources"});
    }

    fn historyChoiceChanged(_: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        const panel = &self.scan_history;
        if (panel.step != 0 or panel.pending != null) return;
        var count: usize = 0;
        for (panel.checks.items) |check| {
            if (check.getActive() != 0) count += 1;
        }
        panel.start.?.setLabel(if (panel.full.?.getActive() != 0) "Start full scan" else "Start incremental scan");
        panel.start.?.as(gtk.Widget).setSensitive(@intFromBool(count > 0 and count <= 16));
    }

    fn historyStart(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const panel = &self.scan_history;
        if (panel.pending != null) return;
        const source = panel.source_page orelse return;
        const r = source.value.response.result;
        panel.paused = false;
        if (panel.step > 0) return self.historyNext();
        var choices: [16]HistoryScope = undefined;
        var n: usize = 0;
        for (panel.checks.items,0..) |check,i| {
            if (check.getActive() == 0) continue;
            if (n >= choices.len) return panel.update("Select at most 16 sources.");
            choices[n] = r.scopes[i];
            n += 1;
        }
        if (n == 0) return panel.update("Select one or more sources.");
        panel.rows.?.as(gtk.Widget).setSensitive(0);
        panel.full.?.as(gtk.Widget).setSensitive(0);
        panel.start.?.as(gtk.Widget).setSensitive(0);
        panel.pause.?.as(gtk.Widget).setSensitive(1);
        const mode: []const u8 = if (panel.full.?.getActive() != 0) "full" else "incremental";
        @import("main.zig").requestColumbusResult(self.controller_id,.history,.{.kind="history_start",.ticket=r.ticket,.selections=choices[0..n],.mode=mode});
    }

    fn historyNext(self: *Controller) void {
        const panel = &self.scan_history;
        const source = panel.source_page orelse return;
        if (panel.paused or panel.pending != null) return;
        panel.start.?.as(gtk.Widget).setSensitive(0);
        panel.pause.?.as(gtk.Widget).setSensitive(1);
        @import("main.zig").requestColumbusResult(self.controller_id,.history,.{.kind="history_next",.ticket=source.value.response.result.ticket,.step=panel.step});
    }

    fn historyPause(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const panel = &self.scan_history;
        panel.paused = true;
        panel.start.?.setLabel("Resume");
        panel.start.?.as(gtk.Widget).setSensitive(@intFromBool(panel.pending == null));
        panel.pause.?.as(gtk.Widget).setSensitive(0);
        panel.update("Paused after the current batch.");
    }

    fn historyCancel(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const panel = &self.scan_history;
        panel.paused = true;
        if (panel.pending != null) return panel.update("Pausing. Cancel again after this batch.");
        const source = panel.source_page orelse return;
        @import("main.zig").requestColumbusResult(self.controller_id,.history,.{.kind="history_cancel",.ticket=source.value.response.result.ticket});
    }

    fn historyFailed(self: *Controller, reason: []const u8) void {
        const panel = &self.scan_history;
        self.clearRequest(&panel.pending);
        panel.paused = true;
        if (panel.start) |btn| {
            btn.setLabel(if (panel.step > 0) "Resume" else "Retry");
            btn.as(gtk.Widget).setSensitive(1);
        }
        panel.update(reason);
    }

    fn receiveHistory(self: *Controller, page: std.json.Parsed(ColumbusFrame)) void {
        const panel = &self.scan_history;
        self.clearRequest(&panel.pending);
        const result = page.value.response.result;
        if (std.mem.eql(u8,result.kind,"history_sources") and result.ticket != null) {
            if (panel.source_page) |*old| old.deinit();
            panel.source_page = page;
            panel.step = 0;
            panel.checks.clearRetainingCapacity();
            const rows = panel.rows orelse return;
            while (rows.as(gtk.Widget).getFirstChild()) |child| rows.remove(child);
            for (result.scopes) |scope| {
                var buf: [700]u8 = undefined;
                const gap = for (result.gaps) |item| {
                    if (std.mem.eql(u8, scope.endpoint, item.endpoint) and std.mem.eql(u8, scope.host, item.host) and std.mem.eql(u8, scope.harness, item.harness)) break true;
                } else false;
                const text = std.fmt.bufPrintSentinel(&buf,"{s}  /  {s}  /  {s}{s}",.{scope.host,scope.endpoint,scope.harness,if (gap) " · Capture interrupted" else ""},0) catch return;
                const check = gtk.CheckButton.newWithLabel(text);
                panel.checks.append(self.allocator,check) catch return;
                _ = gtk.CheckButton.signals.toggled.connect(check, *Controller, historyChoiceChanged, self, .{});
                rows.append(check.as(gtk.Widget));
            }
            rows.as(gtk.Widget).setSensitive(1);
            panel.full.?.setActive(0);
            panel.full.?.as(gtk.Widget).setSensitive(1);
            panel.controls.?.as(gtk.Widget).setVisible(1);
            historyChoiceChanged(panel.full.?, self);
            panel.pause.?.as(gtk.Widget).setSensitive(0);
            panel.update(if (result.scopes.len == 0) "No available sources." else if (result.gaps.len > 0) "Capture interrupted. Check history coverage." else "Choose sources and mode.");
            return;
        }
        defer page.deinit();
        if (!std.mem.eql(u8,result.kind,"history_progress")) return self.historyFailed(result.code orelse "History unavailable.");
        panel.step = result.step;
        var buf: [200]u8 = undefined;
        const phase: []const u8 = if (std.mem.eql(u8,result.status,"cancelled")) "Cancelled" else if (result.done) "Finished" else if (panel.paused) "Paused" else "Scanning";
        panel.update(std.fmt.bufPrint(&buf,"{s} · {d} sessions · {d} missing a baseline",.{phase,result.scanned,result.skipped}) catch phase);
        if (result.done) {
            panel.step = 0;
            panel.controls.?.as(gtk.Widget).setVisible(0);
        } else if (panel.paused) {
            panel.start.?.as(gtk.Widget).setSensitive(1);
        } else self.historyNext();
    }

    fn resetColumbus(self: *Controller) void {
        self.scan_history.clear(self.allocator);
        self.clearRequest(&self.saved_library_request);
        self.clearRequest(&self.saved_cursor_id);
        self.clearRequest(&self.saved_selection_id);
        self.saved_sidebar = null;
        self.saved_rows = null;
        self.saved_status = null;
        self.saved_more = null;
        self.search_tab_button = null;
        self.saved_tab_button = null;
        self.search_sidebar = null;
        self.clearHistory(&self.columbus_back); self.clearHistory(&self.columbus_forward);
        self.clearRequest(&self.columbus_draft_title);
        self.clearRequest(&self.columbus_filing_target);
        self.columbus_group_indices.deinit(self.allocator); self.columbus_group_indices = .empty;
        self.columbus_review_bar=null; self.columbus_filters=null; self.columbus_refine=null; self.columbus_more=null;
        self.closeColumbusExplorer();self.clearColumbusTransfer();self.columbus_toggle=null;self.columbus_asking=false;self.columbus_all=null; self.clearColumbusDestination(); self.clearRequest(&self.columbus_open_request); self.columbus_checks.deinit(self.allocator); self.columbus_checks=.empty;self.columbus_open=null;
        self.clearRequest(&self.columbus_submitted);
        if (self.columbus_pending) |id| self.allocator.free(id);
        if (self.columbus_page) |*page| page.deinit();
        self.columbus_page = null;
        self.columbus_pending = null;
        self.columbus_search = null;
        self.columbus_rows = null;
        self.columbus_status = null;

    }

    fn appendSearchNavigation(self: *Controller) void {
        const nav = search_panel.Navigation.init();
        self.search_tab_button = nav.search;
        self.saved_tab_button = nav.saved;
        self.columbus_toggle = nav.explorer;
        connect(nav.search, Controller, columbusSearchTab, self);
        connect(nav.saved, Controller, columbusSaved, self);
        _ = gtk.ToggleButton.signals.toggled.connect(nav.explorer, *Controller, columbusExplorerClicked, self, .{});
        self.inbox_box.append(nav.root.as(gtk.Widget));
    }

    fn searchViewControls(self: *Controller) *gtk.Box {
        const choices = gtk.Box.new(.horizontal, 6);
        self.columbus_choices = choices;
        self.columbus_result_count = label("", "heading");
        self.columbus_result_count.?.setWrap(1);
        self.columbus_result_count.?.as(gtk.Widget).setHexpand(1);
        choices.append(self.columbus_result_count.?.as(gtk.Widget));
        const view_menu = gtk.MenuButton.new();
        view_menu.setLabel("View");
        const pop = gtk.Popover.new();
        const options = menuBox();
        options.append(label("Group by", "caption").as(gtk.Widget));
        const grouping = gtk.ComboBoxText.new();
        self.columbus_group_picker = grouping;
        for ([_][*:0]const u8{ "By topic", "By host", "By repo", "Ungrouped" }) |name| grouping.appendText(name);
        grouping.as(gtk.ComboBox).setActive(self.columbus_group);
        _ = gtk.ComboBox.signals.changed.connect(grouping.as(gtk.ComboBox), *Controller, columbusGroupChanged, self, .{});
        options.append(grouping.as(gtk.Widget));
        options.append(label("Sort by", "caption").as(gtk.Widget));
        const sort = gtk.ComboBoxText.new();
        self.columbus_sort_picker = sort;
        for ([_][*:0]const u8{ "Relevance", "Latest input", "Title" }) |name| sort.appendText(name);
        sort.as(gtk.ComboBox).setActive(self.columbus_sort);
        _ = gtk.ComboBox.signals.changed.connect(sort.as(gtk.ComboBox), *Controller, columbusSortChanged, self, .{});
        options.append(sort.as(gtk.Widget));
        pop.setChild(options.as(gtk.Widget));
        view_menu.setPopover(pop);
        choices.append(view_menu.as(gtk.Widget));
        choices.as(gtk.Widget).setVisible(0);
        return choices;
    }

    fn renderInbox(self: *Controller) void {
        if (self.active_tab != .inbox or self.columbus_search != null) return;
        clearBox(self.inbox_box);
        self.appendSearchNavigation();
        const search_body = gtk.Box.new(.vertical, 6);
        self.search_sidebar = search_body;
        self.inbox_box.append(search_body.as(gtk.Widget));
        const library = gtk.Box.new(.vertical, 6);
        const saved_rows = gtk.Box.new(.vertical, 4);
        library.append(saved_rows.as(gtk.Widget));
        self.saved_rows = saved_rows;
        self.saved_status = label("", "caption");
        library.append(self.saved_status.?.as(gtk.Widget));
        self.saved_more = gtk.Button.newWithLabel("Show more");
        connect(self.saved_more.?, Controller, loadSavedPage, self);
        library.append(self.saved_more.?.as(gtk.Widget));
        const saved_scroll = gtk.ScrolledWindow.new();
        saved_scroll.setPolicy(.never, .automatic);
        saved_scroll.setChild(library.as(gtk.Widget));
        saved_scroll.as(gtk.Widget).setVexpand(1);
        saved_scroll.as(gtk.Widget).setVisible(0);
        self.inbox_box.append(saved_scroll.as(gtk.Widget));
        self.saved_sidebar = saved_scroll;
        const nav = gtk.Box.new(.horizontal, 4);
        self.columbus_history_bar = nav;
        nav.as(gtk.Widget).setVisible(0);
        for ([_][*:0]const u8{"‹", "›", "Clear"}, 0..) |name, i| {
            const button = gtk.Button.newWithLabel(name);
            switch (i) {
                0 => connect(button, Controller, columbusBack, self),
                1 => connect(button, Controller, columbusForward, self),
                else => connect(button, Controller, columbusClear, self),
            }
            button.as(gtk.Widget).addCssClass("flat");
            if (i < 2) {
                button.as(gtk.Widget).setSizeRequest(28, -1);
                button.as(gtk.Widget).setTooltipText(if (i == 0) "Back" else "Forward");
            } else {
                button.as(gtk.Widget).setHexpand(1);
                button.as(gtk.Widget).setHalign(.end);
            }
            nav.append(button.as(gtk.Widget));
        }
        self.columbus_question = label("Find sessions", "heading");
        self.columbus_question.?.setWrap(1);
        self.columbus_status = label("Enter a question, quote, or detail you remember.", "caption");
        self.columbus_status.?.setWrap(1);
        const bar = gtk.Box.new(.vertical, 4);
        self.columbus_review_bar = bar;
        const more = gtk.Button.newWithLabel("Review more");
        more.as(gtk.Widget).setVisible(0);
        self.columbus_more = more;
        connect(more, Controller, columbusMore, self);
        self.columbus_filter_title = label("", "heading");
        bar.append(self.columbus_filter_title.?.as(gtk.Widget));
        const filters = search_panel.actionFlow();
        self.columbus_filters = filters;
        const refine = gtk.SearchEntry.new();
        self.columbus_refine = refine;
        refine.setPlaceholderText("Search within these sessions…");
        _ = gtk.SearchEntry.signals.activate.connect(refine, *Controller, columbusRefine, self, .{});
        bar.append(refine.as(gtk.Widget));
        nav.insertChildAfter(filters.as(gtk.Widget), nav.as(gtk.Widget).getLastChild().?.getPrevSibling());

        bar.as(gtk.Widget).setVisible(0);
        const choices = self.searchViewControls();
        self.buildHistoryPanel(search_body);
        search_body.append(self.columbus_question.?.as(gtk.Widget));
        search_body.append(bar.as(gtk.Widget));
        search_body.append(nav.as(gtk.Widget));
        const progress = gtk.Box.new(.horizontal, 6);
        self.columbus_status.?.as(gtk.Widget).setHexpand(1);
        self.columbus_status.?.setWrapMode(.word_char);
        self.columbus_question.?.setWrapMode(.word_char);
        more.as(gtk.Widget).addCssClass("flat");
        progress.append(self.columbus_status.?.as(gtk.Widget));
        progress.append(more.as(gtk.Widget));
        search_body.append(progress.as(gtk.Widget));
        search_body.append(choices.as(gtk.Widget));
        const toolbar = search_panel.actionFlow();
        self.columbus_toolbar = toolbar;
        toolbar.as(gtk.Widget).setVisible(0);
        toolbar.setColumnSpacing(4);
        self.columbus_all = gtk.CheckButton.newWithLabel("Select all");
        _ = gtk.CheckButton.signals.toggled.connect(self.columbus_all.?, *Controller, columbusSelectAll, self, .{});
        toolbar.insert(self.columbus_all.?.as(gtk.Widget), -1);
        self.columbus_open = gtk.Button.newWithLabel("Open in new Tab");
        connect(self.columbus_open.?, Controller, columbusOpenChecked, self);
        self.columbus_save = gtk.Button.newWithLabel("Save…");
        connect(self.columbus_save.?, Controller, columbusEditTree, self);
        self.columbus_save.?.as(gtk.Widget).addCssClass("flat");
        self.columbus_open.?.as(gtk.Widget).addCssClass("flat");
        toolbar.insert(self.columbus_save.?.as(gtk.Widget), -1);
        toolbar.insert(self.columbus_open.?.as(gtk.Widget), -1);
        const rows = gtk.ListBox.new();
        rows.setActivateOnSingleClick(0);
        self.columbus_rows = rows;

        rows.setSortFunc(columbusCompare, self, null);
        rows.setHeaderFunc(columbusHeader, self, null);
        const scroll = gtk.ScrolledWindow.new();
        scroll.setPolicy(.never, .automatic);
        scroll.as(gtk.Widget).setVexpand(1);
        scroll.setChild(rows.as(gtk.Widget));
        search_body.append(scroll.as(gtk.Widget));
        search_body.append(toolbar.as(gtk.Widget));
        _ = gtk.ListBox.signals.row_activated.connect(rows, *Controller, columbusActivated, self, .{});
        self.refreshColumbusChecks();
        const composer = gtk.Box.new(.horizontal, 6);
        self.columbus_composer = composer;
        const search = gtk.SearchEntry.new();
        self.columbus_search = search;
        search.setPlaceholderText("Search Sessions");
        search.as(gtk.Widget).setHexpand(1);
        _ = gtk.SearchEntry.signals.activate.connect(search, *Controller, columbusActivate, self, .{});
        composer.append(search.as(gtk.Widget));
        const ask = gtk.Button.newWithLabel("Search ↵");
        connect(ask,Controller,columbusAskClicked,self);
        composer.append(ask.as(gtk.Widget));
        search_body.insertChildAfter(composer.as(gtk.Widget), self.columbus_question.?.as(gtk.Widget));
    }

    fn columbusAskClicked(_: *gtk.Button,self:*Controller) callconv(.c) void {
        self.askColumbus();
    }
    fn columbusActivate(_: *gtk.SearchEntry, self: *Controller) callconv(.c) void { self.askColumbus(); }
    fn askColumbus(self: *Controller) void {
        const query = std.mem.trim(u8,std.mem.span(self.columbus_search.?.as(gtk.Editable).getText()), " \r\t\n");
        if(query.len==0 or self.columbus_open_request != null or self.columbus_asking)return;
        const saved = self.allocator.dupe(u8, query) catch return;
        self.clearRequest(&self.columbus_draft_title);
        self.columbus_draft_title = saved;
        self.columbus_history_bar.?.as(gtk.Widget).setVisible(1);
        self.columbus_submitted_us = glib.getMonotonicTime();
        self.columbus_asking = true;
        self.refreshColumbusChecks();
        self.columbus_loading_tree = false;
        self.columbus_refresh_tree = true;
        self.clearColumbusTransfer();
        setLabel(self.allocator, self.columbus_question.?, query) catch {};
        self.columbus_status.?.setText("Expanding search terms and updating the index…");
        if (self.columbus_submitted_us) |start| std.log.info("Columbus submission to feedback state: {d} us", .{glib.getMonotonicTime() - start});
        self.dispatch(.{.columbus_search=.{.query=query,.offset=0,.kind="prepare_search"}});
    }
    pub fn closeClassification(self:*Controller) void {
        self.clearRequest(&self.classification_request);
        if (self.classification_editor) |editor| {
            self.classification_editor=null;
            if(self.host_alive) {
                self.host_window.setExpandedWorkspaceLayout(null);
                @import("lgp_workspace.zig").coverWindowComposer(self.host_window,false);
            }
            editor.destroy();
        }
    }
    fn classificationPane(self:*Controller) !*classification.Editor {
        if (self.classification_editor) |editor| return editor;
        self.closeColumbusExplorer();
        const editor=try classification.Editor.create(self);
        self.classification_editor=editor;
        self.host_window.setExpandedWorkspaceLayout(editor.widget.as(gtk.Widget));
        @import("lgp_workspace.zig").coverWindowComposer(self.host_window,true);
        return editor;
    }
    fn columbusSearchTab(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.saved_sidebar.?.as(gtk.Widget).getVisible() == 0) return;
        self.clearRequest(&self.saved_library_request);
        if (self.saved_selection_id != null) self.closeColumbusExplorer();
        self.clearRequest(&self.saved_selection_id);
        self.saved_sidebar.?.as(gtk.Widget).setVisible(0);
        self.search_sidebar.?.as(gtk.Widget).setVisible(1);
        self.search_tab_button.?.as(gtk.Widget).addCssClass("search-destination");
        self.saved_tab_button.?.as(gtk.Widget).removeCssClass("search-destination");
    }

    fn columbusSaved(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.saved_sidebar.?.as(gtk.Widget).getVisible() != 0) return;
        self.closeClassification();
        clearBox(self.saved_rows.?);
        self.clearRequest(&self.saved_cursor_id);
        self.search_sidebar.?.as(gtk.Widget).setVisible(0);
        self.saved_tab_button.?.as(gtk.Widget).addCssClass("search-destination");
        self.search_tab_button.?.as(gtk.Widget).removeCssClass("search-destination");
        self.saved_sidebar.?.as(gtk.Widget).setVisible(1);
        self.fetchSavedPage();
    }

    fn loadSavedPage(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.fetchSavedPage();
    }

    fn fetchSavedPage(self: *Controller) void {
        self.saved_more.?.as(gtk.Widget).setVisible(0);
        self.saved_status.?.setText("Loading saved results…");
        const Cursor = struct { id: []const u8, saved_ms: u64 };
        const cursor: ?Cursor = if (self.saved_cursor_id) |id| .{ .id = id, .saved_ms = self.saved_cursor_ms } else null;
        @import("main.zig").requestColumbusResult(self.controller_id, .library, .{ .kind = "saved_results", .cursor = cursor });
    }

    fn savedPageFailed(self: *Controller) void {
        self.saved_status.?.setText("Could not load saved results");
        self.saved_more.?.setLabel("Retry");
        self.saved_more.?.as(gtk.Widget).setVisible(1);
    }

    fn appendSavedPage(self: *Controller, entries: []const SavedRow, more: bool) !void {
        for (entries) |entry| {
            const b = gtk.Button.new();
            try setWidgetName(self.allocator, b.as(gtk.Widget), entry.id);
            const contents = gtk.Box.new(.vertical, 2);
            const title = label("", "heading");
            try setLabel(self.allocator, title, entry.title);
            contents.append(title.as(gtk.Widget));
            const date = glib.DateTime.newFromUnixLocal(@intCast(entry.saved_ms / 1000));
            defer if (date) |v| v.unref();
            const timestamp = if (date) |v| v.format("%Y-%m-%d %H:%M") else null;
            defer if (timestamp) |v| glib.free(v);
            const detail = try std.fmt.allocPrintSentinel(self.allocator, "{d} sessions · {s}",
                .{ entry.count, if (timestamp) |v| std.mem.span(v) else "Unknown date" }, 0);
            defer self.allocator.free(detail);
            contents.append(label(detail, "caption").as(gtk.Widget));
            b.setChild(contents.as(gtk.Widget));
            connect(b, Controller, openSavedRow, self);
            self.saved_rows.?.append(b.as(gtk.Widget));
        }
        if (entries.len > 0) {
            const last = entries[entries.len-1];
            const id = try self.allocator.dupe(u8, last.id);
            self.clearRequest(&self.saved_cursor_id);
            self.saved_cursor_id = id;
            self.saved_cursor_ms = last.saved_ms;
        }
        self.saved_status.?.setText(if (self.saved_cursor_id == null) "No saved results yet. Select sessions in Search, then choose Save…" else "");
        self.saved_more.?.setLabel("Show more");
        self.saved_more.?.as(gtk.Widget).setVisible(@intFromBool(more));
    }

    fn openSavedRow(b: *gtk.Button, self: *Controller) callconv(.c) void {
        const id = self.allocator.dupe(u8, std.mem.span(b.as(gtk.Widget).getName())) catch return;
        self.clearRequest(&self.saved_selection_id);
        self.saved_selection_id = id;
        var child = self.saved_rows.?.as(gtk.Widget).getFirstChild();
        while (child) |widget| : (child = widget.getNextSibling()) widget.removeCssClass("suggested-action");
        b.as(gtk.Widget).addCssClass("suggested-action");
        self.saved_status.?.setText("");
        self.showSavedSource();
        if (self.columbus_graphics != null)
            @import("main.zig").requestSavedResult(self, id)
        else
            self.saved_status.?.setText("Idea Explorer could not start");
    }

    fn columbusEditTree(_: *gtk.Button,self:*Controller) callconv(.c) void {
        const page=self.columbus_page orelse return;
        var sources:std.ArrayList(ColumbusSource)=.empty;defer sources.deinit(self.allocator);
        for(page.value.response.result.hits,self.columbus_checks.items)|hit,check| {
            if(check.getActive()!=0)sources.append(self.allocator,hit.source) catch return;
        }
        if(sources.items.len>0) @import("main.zig").requestColumbusResult(self.controller_id,.classification,.{.kind="tree_draft",.view_id=page.value.response.result.view_id,.sources=sources.items,.target=self.columbus_filing_target});
    }
    pub fn openSavedRevision(self:*Controller,revision:classification.Revision) void {
        const id=self.allocator.dupe(u8,revision.id) catch return;
        defer self.allocator.free(id);
        self.showSavedSource();
        if(self.columbus_graphics==null)return;
        @import("main.zig").requestColumbusResult(self.controller_id,.query,.{.kind="saved_explorer",.revision=classification.Revision{.id=id,.size_bytes=revision.size_bytes}});
    }
    pub fn openActiveTree(self:*Controller,tree:[]const u8) void {
        const id=self.allocator.dupe(u8,tree) catch return;
        defer self.allocator.free(id);
        self.showSavedSource();
        if(self.columbus_graphics==null)return;
        @import("main.zig").requestColumbusResult(self.controller_id,.query,.{.kind="active_explorer",.tree=id});
    }
    fn showSavedSource(self:*Controller) void {
        self.closeClassification();
        const button=self.columbus_toggle orelse return;
        // Set up the ordinary window-local Explorer, then request this exact revision.
        self.discardColumbusReview();
        self.clearColumbusTransfer();
        self.columbus_opening_saved=true;
        defer self.columbus_opening_saved=false;
        self.columbus_loading_tree=true;
        button.setActive(1);
        if(self.columbus_graphics==null)return;
        self.columbus_refresh_tree=false;

    }
    fn discardColumbusReview(self: *Controller) void {
        if (self.columbus_expected_digest != null) {
            if (self.columbus_graphics) |widget| @import("graphics_surface.zig").subscribe(widget, null, null);
        }
        self.columbus_review_ready = false;
        self.columbus_preparing_review = false;
        self.clearRequest(&self.columbus_review_id);
        self.clearRequest(&self.columbus_review_socket);
        self.clearRequest(&self.columbus_expected_digest);
        if (self.columbus_parked) |widget| {
            self.columbus_parked = null;
            @import("graphics_surface.zig").retire(widget);
            widget.as(gobject.Object).unref();
        }
    }

    fn displayedReviewMatches(self: *Controller) bool {
        if (!self.columbus_review_ready or self.columbus_asking or self.columbus_pending != null) return false;
        const page = self.columbus_page orelse return false;
        const id = self.columbus_review_id orelse return false;
        const endpoint = self.columbus_review_socket orelse return false;
        return std.mem.eql(u8, id, page.value.response.result.view_id) and @import("main.zig").columbusEndpointMatches(endpoint);
    }

    fn columbusGraphicsEvent(bytes: [*:0]const u8, context: ?*anyopaque) callconv(.c) void {
        const self: *Controller = @ptrCast(@alignCast(context orelse return));
        const expected = self.columbus_expected_digest orelse return;
        const Event = struct { state: ?struct { displayed_result_digest: []const u8 = "", prepare_result_digest: []const u8 = "" } = null };
        const event = std.json.parseFromSlice(Event, self.allocator, std.mem.span(bytes), .{.ignore_unknown_fields=true}) catch return;
        defer event.deinit();
        const result = event.value.state orelse return;
        if (std.mem.eql(u8, result.prepare_result_digest, expected)) {
            const widget = self.columbus_graphics orelse self.columbus_parked orelse return;
            @import("graphics_surface.zig").finishPreparation(widget);
            return;
        }
        if (std.mem.eql(u8, result.displayed_result_digest, expected)) {
            if (self.columbus_graphics orelse self.columbus_parked) |widget|
                @import("graphics_surface.zig").command(widget,"confirm_prepared_result","");
            self.columbus_review_ready = true;
            self.columbus_preparing_review = false;
            self.clearRequest(&self.columbus_expected_digest);
            if (self.columbus_graphics) |widget| @import("graphics_surface.zig").subscribe(widget,null,null);
        }
    }

    fn closeColumbusExplorer(self: *Controller) void {
        self.discardColumbusReview();
        self.clearRequest(&self.columbus_result_socket);
        self.closeClassification();
        self.closeColumbusPreview();
        if(self.columbus_loading_tree){
            self.columbus_loading_tree=false;
            if(self.columbus_pending)|id|self.allocator.free(id);
            self.columbus_pending=null;
        }
        if (self.columbus_graphics) |widget| {
            self.columbus_graphics = null;
            @import("graphics_surface.zig").retire(widget);
            if (self.host_alive) {
                self.host_window.setExpandedWorkspaceLayout(null);
                @import("lgp_workspace.zig").coverWindowComposer(self.host_window, false);
            }
            widget.as(gobject.Object).unref();
        }
        self.clearColumbusTransfer();
        if (self.columbus_toggle) |explorer_button| if (self.host_alive and explorer_button.getActive()!=0) explorer_button.setActive(0);
    }
    fn columbusExplorerClicked(button: *gtk.ToggleButton,self:*Controller) callconv(.c) void {
        if (button.getActive()==0) {
            if (self.columbus_graphics != null and (self.displayedReviewMatches() or self.columbus_preparing_review)) {
                self.columbus_parked = self.columbus_graphics;
                self.columbus_graphics = null;
                self.host_window.setExpandedWorkspaceLayout(null);
                @import("lgp_workspace.zig").coverWindowComposer(self.host_window,false);
            } else self.closeColumbusExplorer();
            return;
        }
        self.closeClassification(); self.closeColumbusPreview();
        if (self.columbus_parked) |widget| {
            if (!self.columbus_opening_saved and (self.displayedReviewMatches() or self.columbus_preparing_review)) {
                self.columbus_parked = null;
                self.columbus_graphics = widget;
                @import("lgp_workspace.zig").coverWindowComposer(self.host_window,true);
                self.host_window.setExpandedWorkspaceLayout(widget);
                return;
            }
            self.discardColumbusReview();
        }
        const widget=self.createColumbusGraphics() catch {
            button.setActive(0); self.columbus_status.?.setText("Idea Explorer could not start"); return;
        };
        self.columbus_graphics=widget;
        @import("lgp_workspace.zig").coverWindowComposer(self.host_window, true);
        self.host_window.setExpandedWorkspaceLayout(widget);
        if (!self.columbus_opening_saved) { if (self.columbus_pending != null) self.columbus_refresh_tree=true else self.requestColumbusTree(); }
    }
    fn createColumbusGraphics(self: *Controller) !*gtk.Widget {
        var buffer: [64]u8 = undefined;
        const id = try std.fmt.bufPrint(&buffer, "columbus-{d}", .{self.controller_id});
        const widget = try @import("graphics_surface.zig").create(self.allocator,id);
        _ = widget.as(gobject.Object).refSink();
        return widget;
    }

    fn requestColumbusTree(self:*Controller) void {
        if(self.columbus_graphics==null)return;
        self.discardColumbusReview();
        self.columbus_loading_tree=true;
        self.clearColumbusTransfer();
        if (self.saved_selection_id) |id| {
            @import("main.zig").requestSavedResult(self, id);
            return;
        }
        const query="";
        self.dispatch(.{.columbus_search=.{.query=query,.offset=0,.kind="explorer"}});
    }
    pub fn columbusChanged(self: *Controller) void {
        self.columbus_generation +%= 1;
        self.discardColumbusReview();
    }

    fn clearRequest(self: *Controller, slot: *?[]u8) void {
        if (slot.*) |old| self.allocator.free(old);
        slot.* = null;
    }
    fn requestSlot(self: *Controller, lane: ColumbusLane) *?[]u8 {
        return switch (lane) { .history => &self.scan_history.pending, .classification => &self.classification_request, .library => &self.saved_library_request, .query => &self.columbus_pending, .preview => &self.columbus_preview_request, .open => &self.columbus_open_request };
    }
    pub fn beginColumbusRequest(self: *Controller, lane: ColumbusLane, id: []const u8) !void {
        const next = try self.allocator.dupe(u8, id);
        const slot = self.requestSlot(lane);
        self.clearRequest(slot);
        slot.* = next;
    }
    fn matchesRequest(request: ?[]u8, id: []const u8) bool {
        return request != null and std.mem.eql(u8, request.?, id);
    }
    pub fn columbusFailed(self: *Controller, id: []const u8) void {
        if (matchesRequest(self.scan_history.pending, id)) return self.historyFailed("History interrupted. Check the connection.");
        if (self.columbus_parked != null and self.columbus_preparing_review and matchesRequest(self.columbus_pending,id)) {
            self.clearRequest(&self.columbus_pending);
            self.clearRequest(&self.columbus_result_socket);
            self.discardColumbusReview();
            return;
        }
        if (matchesRequest(self.saved_library_request, id)) {
            self.clearRequest(&self.saved_library_request);
            self.savedPageFailed();
            return;
        }
        if (matchesRequest(self.classification_request,id)) {
            self.clearRequest(&self.classification_request);
            if(self.classification_editor)|editor|editor.body.as(gtk.Widget).setSensitive(1);
            self.columbus_status.?.setText("Could not load or save topic tree");return;
        }
        if (matchesRequest(self.columbus_open_request, id)) {
            self.clearRequest(&self.columbus_open_request);
            self.closeColumbusPreview();
            self.clearColumbusDestination();
            self.refreshColumbusChecks();
        } else if (matchesRequest(self.columbus_preview_request, id)) {
            self.clearRequest(&self.columbus_preview_request);
            self.columbusPreviewFailure("Could not resume Session");
            return;
        } else if (matchesRequest(self.columbus_pending, id)) {
            self.clearRequest(&self.columbus_pending);
            if (self.saved_selection_id != null and self.columbus_loading_tree) {
                self.columbus_loading_tree = false;
                self.saved_status.?.setText("Could not open saved results. Select the result to retry.");
                return;
            }
        } else return;
        if (self.columbus_status) |status| status.setText("Search unavailable");
        self.columbus_asking=false;
        self.clearRequest(&self.columbus_draft_title);
    }

    pub fn receiveColumbus(self: *Controller, payload: []const u8) bool {
        if (self.scan_history.pending == null and self.saved_library_request == null and self.classification_request == null and self.columbus_pending == null and self.columbus_open_request == null and self.columbus_preview_request == null) return false;
        var page = std.json.parseFromSlice(ColumbusFrame,self.allocator,payload,.{ .ignore_unknown_fields=true,.allocate=.alloc_always }) catch return false;
        const id = page.value.response.request_id;
        if (matchesRequest(self.scan_history.pending, id)) {
            self.receiveHistory(page);
            return true;
        }
        if (matchesRequest(self.saved_library_request, id)) {
            defer page.deinit();
            self.clearRequest(&self.saved_library_request);
            const result = page.value.response.result;
            if (std.mem.eql(u8, result.kind, "saved_results")) {
                self.appendSavedPage(result.results, result.more) catch self.savedPageFailed();
            } else self.savedPageFailed();
            return true;
        }
        if (matchesRequest(self.classification_request,id)) {
            defer page.deinit();
            self.clearRequest(&self.classification_request);
            const r=page.value.response.result;
            if (r.code) |code| {
                setLabel(self.allocator,self.columbus_status.?,code) catch {};
                if(self.classification_editor)|editor|editor.body.as(gtk.Widget).setSensitive(1);
            } else if(std.mem.eql(u8,r.kind,"active_tree")) {
                self.clearRequest(&self.columbus_filing_target);
                if(r.tree) |t| self.columbus_filing_target=self.allocator.dupe(u8,t) catch null;
                self.closeClassification();
            } else if(r.entry) |e| self.openSavedRevision(e.revision)
            else if(r.draft) |draft| {
                const editor=self.classificationPane() catch return true;
                editor.showDraft(draft,r.question,r.view_id,r.base) catch self.closeClassification();
            } else if(std.mem.eql(u8,r.kind,"trees")) {
                const editor=self.classificationPane() catch return true;
                editor.showEntries(r.entries,r.active,r.more) catch self.closeClassification();
            }
            return true;
        }
        if (matchesRequest(self.columbus_preview_request, id)) {
            self.clearRequest(&self.columbus_preview_request);
            defer page.deinit();
            const result = page.value.response.result;
            if (result.sessions.len == 1 and result.sessions[0].terminal != null) {
                self.showColumbusTerminal(result.sessions[0].terminal.?);
            } else {
                self.columbusPreviewFailure(if (result.sessions.len == 1) result.sessions[0].@"error" orelse "Could not resume Session" else result.code orelse "Could not resume Session");
            }
            return true;
        }
        if (matchesRequest(self.columbus_open_request, id)) {
            defer page.deinit();
            self.clearRequest(&self.columbus_open_request);
            defer self.clearColumbusDestination();
            self.finishColumbusOpen(page.value.response.result) catch |err| self.columbusPlacementFailed(err);
            self.closeColumbusPreview();
            self.refreshColumbusChecks();
            return true;
        }
        const pending = self.columbus_pending orelse { page.deinit(); return false; };
        if (!std.mem.eql(u8,page.value.response.request_id,pending)) { page.deinit(); return false; }
        const result = page.value.response.result;
        if (std.mem.eql(u8,result.kind,"prepared")) {
            defer page.deinit();
            var buf:[128]u8=undefined;
            self.columbus_status.?.setText(std.mem.printSentinel(&buf,"Reviewing candidates ({d})",.{result.total},0) catch "Reviewing candidates");
            @import("main.zig").requestColumbusResult(self.controller_id,.query,.{.kind="continue_review",.search_id=result.search_id,.offset=@as(usize,0)});
            return true;
        }
        if(std.mem.eql(u8,result.kind,"result_page")){
            defer page.deinit();
            defer self.clearRequest(&self.columbus_result_socket);
            self.clearRequest(&self.columbus_pending);
            self.columbus_loading_tree=false;
            const widget=self.columbus_graphics orelse self.columbus_parked orelse return true;
            if (self.columbus_page_generation != self.columbus_generation) return true;
            const endpoint=self.columbus_result_socket orelse return true;
            const data=std.json.Stringify.valueAlloc(self.allocator,.{.socket=endpoint,.ticket=result.ticket,.size=result.size,.digest=result.digest},.{}) catch return true;
            defer self.allocator.free(data);
            const text=self.allocator.dupeSentinel(u8,data,0) catch return true;
            defer self.allocator.free(text);
            if (self.columbus_page_generation == self.columbus_generation and self.saved_selection_id == null) {
                if (self.columbus_page) |answer| if (result.digest) |digest| {
                    self.columbus_review_id=self.allocator.dupe(u8,answer.value.response.result.view_id) catch null;
                    self.columbus_review_socket=self.allocator.dupe(u8,endpoint) catch null;
                    self.columbus_expected_digest=self.allocator.dupe(u8,digest) catch null;
                    @import("graphics_surface.zig").subscribe(widget,columbusGraphicsEvent,self);
                };
            }
            if (self.columbus_parked == widget) {
                const content = self.host_window.getTabView().as(gtk.Widget);
                @import("graphics_surface.zig").preparePage(widget,text,content.getWidth(),@import("lgp_workspace.zig").coveredContentHeight(self.host_window),content.getScaleFactor());
            } else @import("graphics_surface.zig").command(widget,"open_result_page",text);
            return true;
        }
        if(std.mem.eql(u8,result.kind,"chunk")){
            defer page.deinit();
            if(self.columbus_graphics==null and !self.columbus_asking){
                self.allocator.free(pending);
                self.columbus_pending=null;
                self.clearColumbusTransfer();
                return true;
            }
            self.acceptColumbusChunk(result) catch {self.clearColumbusTransfer();self.columbus_asking=false;self.columbus_loading_tree=false;self.clearRequest(&self.columbus_pending);self.columbus_status.?.setText("Could not read Columbus response");};
            return true;
        }
        if (!std.mem.eql(u8,result.kind,"answer")) { self.columbusFailed(pending); if(self.columbus_status)|status| { const msg=self.allocator.dupeSentinel(u8,result.code orelse "Search unavailable",0) catch {page.deinit();return true;}; defer self.allocator.free(msg); status.setText(msg); } page.deinit();return true; }
        const received_us = glib.getMonotonicTime();
        self.allocator.free(pending);
        self.columbus_pending=null;
        self.columbus_asking=false;
        self.rememberColumbus(&self.columbus_back);
        self.clearHistory(&self.columbus_forward);
        if (self.columbus_draft_title) |title| {
            self.clearRequest(&self.columbus_submitted); self.columbus_submitted = title; self.columbus_draft_title = null;
        }
        self.presentColumbusResults(page);
        if (self.columbus_submitted_us) |start| {
            std.log.info("First Columbus results applied in {d} ms", .{@divTrunc(glib.getMonotonicTime() - start, 1000)});
            self.columbus_submitted_us = null;
        }
        if (self.columbus_back.getLastOrNull()) |previous| {
            const old = previous.page.value.response.result;
            if (result.narrowed or std.mem.eql(u8, old.search_id, result.search_id)) {
                for (result.hits, self.columbus_checks.items) |hit, check| {
                    for (old.hits, previous.checked) |former, checked| {
                        if ((std.mem.eql(u8,hit.source.owner,former.source.owner) and std.mem.eql(u8,hit.source.endpoint,former.source.endpoint) and std.mem.eql(u8,hit.source.thread,former.source.thread))) {
                            check.setActive(@intFromBool(checked)); break;
                        }
                    }
                }
            }
        }
        std.log.info("Columbus result to list state: {d} us", .{glib.getMonotonicTime() - received_us});
        return true;
    }

    fn clearColumbusRows(self: *Controller) void {
        self.closeColumbusPreview();
        self.columbus_checks.clearRetainingCapacity();
        if (self.columbus_rows) |rows| clearList(rows);
        if (self.columbus_page) |*page| page.deinit();
        self.columbus_page = null;
    }

    fn presentColumbusResults(self: *Controller, page: std.json.Parsed(ColumbusFrame)) void {
        self.clearColumbusRows();
        self.discardColumbusReview();
        self.columbus_page = page;
        const rows = self.columbus_rows orelse return;
        const result = page.value.response.result;
        const display = result.display;
        var progress: [192]u8 = undefined;
        const counts = std.mem.printSentinel(&progress,"{d} of {d} reviewed · {d} remaining", .{ result.reviewed, result.total, result.total -| result.reviewed },0) catch "Results";
        self.columbus_status.?.setText(counts);
        setLabel(self.allocator, self.columbus_question.?, self.columbus_submitted orelse "") catch {};
        if (display) |d| if (d.parent_count != null) {
            const conditions = std.mem.join(self.allocator, " › ", d.conditions) catch return;
            defer self.allocator.free(conditions);
            const text = std.fmt.allocPrintSentinel(self.allocator, "{s}\n{s}", .{conditions, counts},0) catch return;
            defer self.allocator.free(text);
            self.columbus_status.?.setText(text);
        };
        self.columbus_composer.?.as(gtk.Widget).setVisible(0);
        self.columbus_toolbar.?.as(gtk.Widget).setVisible(@intFromBool(result.hits.len != 0));
        self.columbus_choices.?.as(gtk.Widget).setVisible(1);
        self.columbus_review_bar.?.as(gtk.Widget).setVisible(1);
        self.columbus_more.?.as(gtk.Widget).setVisible(@intFromBool(if (display) |d| d.can_continue else !result.narrowed and result.total > result.reviewed));
        const filters = self.columbus_filters.?;
        while (filters.as(gtk.Widget).getFirstChild()) |child| filters.remove(child);
        var buf: [128]u8 = undefined;
        const empty = result.hits.len == 0;
        const noun = if (result.hits.len == 1) "session" else "sessions";
        self.columbus_result_count.?.setText(std.mem.printSentinel(&buf, "{d} recommended {s}", .{result.hits.len, noun}, 0) catch return);
        self.columbus_filter_title.?.as(gtk.Widget).setVisible(@intFromBool(empty));
        if (empty) {
            self.columbus_filter_title.?.setText(if (result.reviewed < result.total) "No recommendations yet." else if (result.narrowed) "No sessions match these conditions." else "No matching sessions");
        }
        if (result.total > 0) {
            self.columbus_refine.?.setPlaceholderText(std.mem.printSentinel(&buf, "Refine {d} {s}…", .{ result.total, if (result.total == 1) "candidate" else "candidates" }, 0) catch return);
            const suggestions = if (display) |d| d.suggestions else &.{};
            if (result.filters.len > 0 or suggestions.len > 0) {
                const menu = gtk.MenuButton.new();
                menu.setLabel("Filters…");
                const popover = gtk.Popover.new();
                const choices = gtk.Box.new(.vertical, 2);
                const scroll = gtk.ScrolledWindow.new();
                scroll.setPolicy(.never, .automatic);
                _ = gtk.Widget.signals.show.connect(popover.as(gtk.Widget), *Controller, sizeFilterMenu, self, .{});
                scroll.setMaxContentHeight(360);
                scroll.setPropagateNaturalHeight(1);
                scroll.setChild(choices.as(gtk.Widget));
                popover.setChild(scroll.as(gtk.Widget));
                menu.setPopover(popover);
                filters.insert(menu.as(gtk.Widget), -1);
                if (suggestions.len > 0) appendFilterHeading(choices, "Suggested searches");
                for (suggestions, 0..) |suggestion, i| {
                    const name = self.allocator.dupeSentinel(u8, suggestion, 0) catch continue;
                    defer self.allocator.free(name);
                    choices.append(self.filterButton(name, result.filters.len + i).as(gtk.Widget));
                }
                for ([_]struct { field: []const u8, title: [:0]const u8 }{
                    .{ .field = "topic", .title = "Suggested topics" },
                    .{ .field = "confirmed_topic", .title = "Saved topics" },
                    .{ .field = "repo", .title = "Repositories" },
                    .{ .field = "host", .title = "Hosts" },
                }) |section| {
                    var has_heading = false;
                    for (result.filters, 0..) |filter, i| {
                        if (!std.mem.eql(u8, filter.field, section.field)) continue;
                        if (!has_heading) appendFilterHeading(choices, section.title);
                        has_heading = true;
                        const path = if (filter.label != null) null else std.mem.join(self.allocator, " › ", filter.path) catch continue;
                        defer if (path) |value| self.allocator.free(value);
                        const qualifier: []const u8 = if (result.reviewed < result.total and std.mem.eql(u8, filter.field, "topic")) " reviewed" else "";
                        const name = std.fmt.allocPrintSentinel(self.allocator, "{s} · {d}{s}", .{ filter.label orelse path.?, filter.count, qualifier }, 0) catch continue;
                        defer self.allocator.free(name);
                        choices.append(self.filterButton(name, i).as(gtk.Widget));
                    }
                }
            }
        }
        self.columbus_refine.?.as(gtk.Editable).setText("");
        self.columbus_refine.?.as(gtk.Widget).setVisible(@intFromBool(result.total > 0));
        self.renderColumbusRows(rows);
        self.refreshColumbusChecks();
        if (self.columbus_graphics == null and result.total > 0 and result.view_id.len > 0 and self.active_tab == .inbox and self.isVisible()) {
            if (display) |descriptor| if (descriptor.result_page_version == 1) {
                @import("graphics_surface.zig").prepareSearchPipelines();
                self.columbus_parked = self.createColumbusGraphics() catch return;
                self.columbus_preparing_review = true;
                self.dispatch(.{.columbus_search=.{.query="",.offset=0,.kind="explorer"}});
                self.columbus_refresh_tree = false;
                return;
            };
        }
        if(self.columbus_refresh_tree){self.columbus_refresh_tree=false;self.requestColumbusTree();}
    }

    fn renderColumbusRows(self:*Controller,rows:*gtk.ListBox) void {
        const result=(self.columbus_page orelse return).value.response.result;
        self.indexColumbusGroups();
        for (result.hits,0..) |_,i| self.appendColumbusRow(rows,i,self.columbus_group_indices.items[i],true);
        for (self.columbusGroups(),0..) |g,gi| for(g.members) |i| {
            if(i<result.hits.len and self.columbus_group_indices.items[i]!=gi and i<self.columbus_checks.items.len)
                self.appendColumbusRow(rows,i,gi,false);
        };
    }
    fn appendColumbusRow(self:*Controller, rows:*gtk.ListBox,index:usize,group:usize,primary:bool) void {
        const hit=self.hitAt(index) orelse return;
            const row = gtk.Box.new(.horizontal, 6);
            const check = gtk.CheckButton.new();
            check.setActive(1);
            tryAppend: {
                if (primary) {
                    self.columbus_checks.append(self.allocator, check) catch break :tryAppend;
                } else {
                    _ = self.columbus_checks.items[index].as(gobject.Object).bindProperty("active",check.as(gobject.Object),"active",.{.sync_create=true,.bidirectional=true});
                }
                var group_buf: [32]u8=undefined;
                row.as(gtk.Widget).setName(std.mem.printSentinel(&group_buf,"{d}",.{group},0) catch return);
                row.append(check.as(gtk.Widget));
                _ = gtk.CheckButton.signals.toggled.connect(check, *Controller, columbusCheckChanged, self, .{});
                const box = gtk.Box.new(.vertical, 2);
                box.as(gtk.Widget).setHexpand(1);
                const row_name = std.fmt.allocPrint(self.allocator, "{d}", .{index}) catch break :tryAppend;
                defer self.allocator.free(row_name);
                setWidgetName(self.allocator, box.as(gtk.Widget), row_name) catch break :tryAppend;
                check.as(gtk.Widget).setValign(.start);
                const title = ownedLabel(self.allocator, hit.title, "heading") catch break :tryAppend;
                title.setWrap(1); title.setWrapMode(.word_char); title.setLines(2); title.setEllipsize(.end);
                box.append(title.as(gtk.Widget));
                if (hit.paraphrase) |line| {
                    const detail = ownedLabel(self.allocator, line, "body") catch break :tryAppend;
                    detail.setWrap(1); detail.setWrapMode(.word_char); detail.setLines(2); detail.setEllipsize(.end);
                    box.append(detail.as(gtk.Widget));
                }
                const repo = hit.repo_name orelse "";
                const meta = std.fmt.allocPrint(self.allocator, "{s}{s}{s}", .{
                    repo, if (repo.len > 0) " · " else "", hit.host,
                }) catch break :tryAppend;
                defer self.allocator.free(meta);
                const location_label = ownedLabel(self.allocator, meta, "caption") catch break :tryAppend;
                location_label.setEllipsize(.end);
                box.append(location_label.as(gtk.Widget));
                const item = gtk.ListBoxRow.new();
                const click = gtk.GestureClick.new();
                click.as(gtk.GestureSingle).setButton(1);
                click.as(gtk.EventController).setPropagationPhase(.capture);
                _ = gtk.GestureClick.signals.pressed.connect(click, *Controller, columbusClicked, self, .{});
                item.as(gtk.Widget).addController(click.as(gtk.EventController));
                self.bindPreviewMenu(box.as(gtk.Widget));
                row.append(box.as(gtk.Widget));
                item.setChild(row.as(gtk.Widget));
                setWidgetName(self.allocator, item.as(gtk.Widget), row_name) catch break :tryAppend;
                rows.append(item.as(gtk.Widget));
                if (primary and self.columbus_preview_index == index) rows.selectRow(item);
            }
    }

    fn clearHistory(self: *Controller, stack: *std.ArrayList(ColumbusHistory)) void {
        for (stack.items) |*item| item.deinit(self.allocator);
        stack.deinit(self.allocator); stack.* = .empty;
    }
    fn rememberColumbus(self: *Controller, stack: *std.ArrayList(ColumbusHistory)) void {
        const page = self.columbus_page orelse return;
        const query = self.allocator.dupe(u8,self.columbus_submitted orelse "") catch return;
        const checked = self.allocator.alloc(bool,self.columbus_checks.items.len) catch { self.allocator.free(query); return; };
        for (self.columbus_checks.items,checked) |check,*value| value.* = check.getActive()!=0;
        stack.append(self.allocator,.{.page=page,.query=query,.checked=checked,.group=self.columbus_group,.order=self.columbus_sort}) catch {
            self.allocator.free(query); self.allocator.free(checked); return;
        };
        self.columbus_page=null;
    }
    fn navigateColumbus(self: *Controller, from: *std.ArrayList(ColumbusHistory), to: *std.ArrayList(ColumbusHistory)) void {
        if (self.columbus_asking or self.columbus_open_request != null or from.items.len==0) return;
        const item = from.pop().?;
        self.rememberColumbus(to);
        self.clearRequest(&self.columbus_submitted); self.columbus_submitted=item.query;
        const text=self.allocator.dupeSentinel(u8,item.query,0) catch null;
        if(text)|q| { self.columbus_search.?.as(gtk.Editable).setText(q); self.allocator.free(q); }
        self.columbus_refresh_tree=true;
        self.columbus_group_picker.?.as(gtk.ComboBox).setActive(item.group);
        self.columbus_sort_picker.?.as(gtk.ComboBox).setActive(item.order);
        self.presentColumbusResults(item.page);
        for (self.columbus_checks.items, item.checked) |check, value| check.setActive(@intFromBool(value));
        self.allocator.free(item.checked);
    }
    fn columbusBack(_: *gtk.Button,self:*Controller) callconv(.c) void { self.navigateColumbus(&self.columbus_back,&self.columbus_forward); }
    fn columbusForward(_: *gtk.Button,self:*Controller) callconv(.c) void { self.navigateColumbus(&self.columbus_forward,&self.columbus_back); }
    fn columbusClear(_: *gtk.Button,self:*Controller) callconv(.c) void {
        self.closeColumbusExplorer(); self.clearRequest(&self.columbus_pending); self.clearRequest(&self.columbus_submitted);
        self.clearRequest(&self.columbus_draft_title); self.columbus_asking=false; self.clearColumbusRows();
        self.clearHistory(&self.columbus_back); self.clearHistory(&self.columbus_forward); self.columbus_search.?.as(gtk.Editable).setText("");
        self.columbus_more.?.as(gtk.Widget).setVisible(0);
        self.columbus_review_bar.?.as(gtk.Widget).setVisible(0); self.columbus_status.?.setText("Enter a question, quote, or detail you remember."); self.refreshColumbusChecks();
        self.columbus_composer.?.as(gtk.Widget).setVisible(1);
        self.columbus_toolbar.?.as(gtk.Widget).setVisible(0);
        self.columbus_choices.?.as(gtk.Widget).setVisible(0);
        while (self.columbus_filters.?.as(gtk.Widget).getFirstChild()) |child| self.columbus_filters.?.remove(child);
        self.columbus_history_bar.?.as(gtk.Widget).setVisible(0);
        self.columbus_group_picker.?.as(gtk.ComboBox).setActive(0);
        self.columbus_sort_picker.?.as(gtk.ComboBox).setActive(0);
        self.columbus_question.?.setText("Find sessions");
        _ = self.columbus_search.?.as(gtk.Widget).grabFocus();
    }
    fn reviewRequest(self:*Controller, command:anytype) void {
        if (self.columbus_asking or self.columbus_open_request != null) return;
        self.columbus_submitted_us=null; self.columbus_asking=true; self.columbus_refresh_tree=true; self.columbus_status.?.setText("Working…");
        @import("main.zig").requestColumbusResult(self.controller_id,.query,command);
    }
    fn columbusMore(_: *gtk.Button,self:*Controller) callconv(.c) void {
        const page=self.columbus_page orelse return;
        const r=page.value.response.result;
        self.reviewRequest(.{.kind="continue_review",.search_id=r.search_id,.offset=r.reviewed});
    }
    fn sizeFilterMenu(widget: *gtk.Widget, self: *Controller) callconv(.c) void {
        const popover = gobject.ext.cast(gtk.Popover, widget) orelse return;
        const content = popover.getChild() orelse return;
        content.setSizeRequest(std.math.clamp(self.controllerWidth() - 40, 180, 420), -1);
    }
    fn appendFilterHeading(box: *gtk.Box, title: [:0]const u8) void {
        const heading = label(title, "heading");
        heading.as(gtk.Widget).setMarginTop(8);
        heading.as(gtk.Widget).setMarginStart(10);
        box.append(heading.as(gtk.Widget));
    }
    fn filterButton(self: *Controller, text: [:0]const u8, index: usize) *gtk.Button {
        const button = gtk.Button.newWithLabel(text);
        button.as(gtk.Widget).addCssClass("flat");
        if (gobject.ext.cast(gtk.Label, button.getChild().?)) |caption| {
            caption.setXalign(0);
            caption.setWrap(1);
            caption.setWrapMode(.word_char);
        }
        var buf: [32]u8 = undefined;
        button.as(gtk.Widget).setName(std.mem.printSentinel(&buf, "{d}", .{index}, 0) catch unreachable);
        connect(button, Controller, columbusNarrow, self);
        return button;
    }
    fn columbusNarrow(button:*gtk.Button,self:*Controller) callconv(.c) void {
        const page=self.columbus_page orelse return;
        const r=page.value.response.result;
        const index=std.fmt.parseInt(usize,std.mem.span(button.as(gtk.Widget).getName()),10) catch return;
        if (button.as(gtk.Widget).getAncestor(gtk.Popover.getGObjectType())) |widget| {
            if (gobject.ext.cast(gtk.Popover, widget)) |popover| popover.popdown();
        }
        if(index < r.filters.len) self.reviewRequest(.{.kind="narrow",.view_id=r.view_id,.filter=index})
        else if(r.display) |d| {
            const i=index-r.filters.len;
            if (i < d.suggestions.len) self.reviewRequest(.{.kind="refine",.view_id=r.view_id,.query=d.suggestions[i]});
        }
    }
    fn columbusGroups(self:*Controller) []const ReviewGroup {
        const page=self.columbus_page orelse return &.{};
        const d=page.value.response.result.display orelse return &.{};
        return switch (self.columbus_group) { 0 => d.groups.topic, 1 => d.groups.host, 2 => d.groups.repo, else => &.{} };
    }
    fn indexColumbusGroups(self:*Controller) void {
        self.columbus_group_indices.clearRetainingCapacity();
        const page=self.columbus_page orelse return;
        self.columbus_group_indices.resize(self.allocator,page.value.response.result.hits.len) catch return;
        @memset(self.columbus_group_indices.items,0);
        for (self.columbusGroups(),0..) |group,i| for (group.members) |member| {
            if(member<self.columbus_group_indices.items.len) self.columbus_group_indices.items[member]=i;
        };
    }
    fn columbusGroupChanged(combo:*gtk.ComboBox,self:*Controller) callconv(.c) void {
        self.columbus_group=combo.getActive();
        if (self.columbus_page == null) return;
        const rows=self.columbus_rows orelse return;
        const previous=self.allocator.alloc(bool,self.columbus_checks.items.len) catch return;
        defer self.allocator.free(previous);
        for(self.columbus_checks.items,previous) |c,*v| v.*=c.getActive()!=0;
        self.columbus_checks.clearRetainingCapacity();
        clearList(rows);
        self.renderColumbusRows(rows);
        for(self.columbus_checks.items,previous) |c,v| c.setActive(@intFromBool(v));
    }
    fn columbusRefine(field:*gtk.SearchEntry,self:*Controller) callconv(.c) void {
        const page=self.columbus_page orelse return;
        const text=std.mem.trim(u8,std.mem.span(field.as(gtk.Editable).getText())," \t\r\n");
        if(text.len>0) self.reviewRequest(.{.kind="refine",.view_id=page.value.response.result.view_id,.query=text});
    }
    fn columbusSortChanged(combo: *gtk.ComboBox, self: *Controller) callconv(.c) void {
        self.columbus_sort = combo.getActive();
        if (self.columbus_rows) |rows| { rows.invalidateSort(); rows.invalidateHeaders(); }
    }
    fn rowGroup(row:*gtk.ListBoxRow) usize {
        const box=row.getChild() orelse return std.math.maxInt(usize);
        return std.fmt.parseInt(usize,std.mem.span(box.getName()),10) catch std.math.maxInt(usize);
    }
    fn indexOfResult(row: *gtk.ListBoxRow) usize {
        return std.fmt.parseInt(usize, std.mem.span(row.as(gtk.Widget).getName()), 10) catch std.math.maxInt(usize);
    }
    fn columbusCompare(left: *gtk.ListBoxRow, right: *gtk.ListBoxRow, data: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(data orelse return 0));
        const li = indexOfResult(left);
        const ri = indexOfResult(right);
        const a = self.hitAt(li) orelse return 0;
        const b = self.hitAt(ri) orelse return 0;
        const lg=rowGroup(left); const rg=rowGroup(right);
        if (lg != rg) return if (lg < rg) -1 else 1;
        if (self.columbus_sort == 0) return if (li < ri) -1 else @intFromBool(li > ri);
        if (self.columbus_sort == 1 and a.latest_input_ms != b.latest_input_ms) {
            const lhs = a.latest_input_ms orelse return 1;
            const rhs = b.latest_input_ms orelse return -1;
            return if (lhs > rhs) -1 else 1;
        }
        if (self.columbus_sort == 2) {
            const sorted = glib.utf8Collate(a.title, b.title);
            if (sorted != 0) return sorted;
        }
        for ([_][]const u8{a.source.owner,a.source.endpoint,a.source.thread}, [_][]const u8{b.source.owner,b.source.endpoint,b.source.thread}) |x,y| {
            switch (std.mem.order(u8,x,y)) { .lt => return -1, .gt => return 1, .eq => {} }
        }
        return 0;
    }
    fn columbusHeader(row: *gtk.ListBoxRow, previous: ?*gtk.ListBoxRow, data: ?*anyopaque) callconv(.c) void {
        const self: *Controller = @ptrCast(@alignCast(data orelse return));
        const index=rowGroup(row);
        const groups=self.columbusGroups();
        if(index>=groups.len) return row.setHeader(null);
        if(previous) |before| if(rowGroup(before)==index) return row.setHeader(null);
        const group=groups[index];
        const text=std.fmt.allocPrintSentinel(self.allocator,"{s}   ·   {d}",.{group.label,group.members.len},0) catch return;
        defer self.allocator.free(text);
        const header=label(text,"heading");
        header.setWrap(1); header.setWrapMode(.word_char);
        row.setHeader(header.as(gtk.Widget));
    }

    fn acceptColumbusChunk(self:*Controller,result:anytype) !void {
        const digest=result.digest orelse return error.MissingDigest;
        const chunk=result.content orelse return error.MissingContent;
        if(self.columbus_digest==null)self.columbus_digest=try self.allocator.dupe(u8,digest);
        if(!std.mem.eql(u8,digest,self.columbus_digest.?) or result.offset!=self.columbus_bytes.items.len or chunk.len==0)return error.InvalidChunk;
        try self.columbus_bytes.appendSlice(self.allocator,chunk);
        if(result.next)|next|{
            if(next!=self.columbus_bytes.items.len)return error.InvalidChunk;
            self.dispatch(.{.columbus_chunk=.{.digest=digest,.offset=next}});
            return;
        }
        var hash:[32]u8=undefined;
        std.crypto.hash.sha2.Sha256.hash(self.columbus_bytes.items,&hash,.{});
        if(!std.mem.eql(u8,&std.fmt.bytesToHex(hash,.lower),digest))return error.InvalidDigest;
        if (self.columbus_asking and !self.columbus_loading_tree) {
            const id = self.columbus_pending orelse return error.MissingRequest;
            const envelope = try std.fmt.allocPrint(self.allocator,"{{\"response\":{{\"request_id\":\"{s}\",\"result\":{s}}}}}",.{id,self.columbus_bytes.items});
            defer self.allocator.free(envelope);
            self.clearColumbusTransfer();
            if (!self.receiveColumbus(envelope)) return error.InvalidChunk;
            return;
        }
        if(self.columbus_pending)|old|self.allocator.free(old);
        self.columbus_pending=null;
        self.columbus_loading_tree=false;
        if(self.columbus_graphics)|widget|{
            const text=try self.allocator.dupeSentinel(u8,self.columbus_bytes.items,0);defer self.allocator.free(text);
            @import("graphics_surface.zig").command(widget,"open_columbus",text);
        }
        self.clearColumbusTransfer();
    }
    fn columbusCheckChanged(_: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        self.refreshColumbusChecks();
    }
    fn refreshColumbusChecks(self: *Controller) void {
        if (self.saved_tab_button) |saved| saved.as(gtk.Widget).setSensitive(@intFromBool(!self.columbus_asking));
        const button = self.columbus_open orelse return;
        if (self.columbus_syncing) return;
        self.columbus_syncing = true;
        defer self.columbus_syncing = false;
        var count: usize = 0;
        for (self.columbus_checks.items) |check| count += @intFromBool(check.getActive() != 0);
        const tabs = (count + 8) / 9;
        var buf: [96]u8 = undefined;
        button.setLabel(if(tabs>1) std.mem.printSentinel(&buf, "Open in {d} new tabs", .{tabs}, 0) catch return else "Open in new tab");
        if(self.columbus_all)|all|all.setLabel(std.mem.printSentinel(&buf,"{d} selected",.{count},0) catch return);
        if(self.columbus_save)|save|save.as(gtk.Widget).setSensitive(@intFromBool(count != 0 and !self.columbus_asking));
        button.as(gtk.Widget).setSensitive(@intFromBool(count != 0 and self.columbus_open_request == null and !self.columbus_asking));
        if (self.columbus_all) |all| {
            all.setActive(@intFromBool(count != 0 and count == self.columbus_checks.items.len));
            all.setInconsistent(@intFromBool(count != 0 and count < self.columbus_checks.items.len));
        }
    }
    fn columbusSelectAll(all: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (self.columbus_syncing) return;
        self.columbus_syncing = true;
        for (self.columbus_checks.items) |check| check.setActive(all.getActive());
        self.columbus_syncing = false;
        self.refreshColumbusChecks();
    }
    fn hitAt(self: *Controller, index: usize) ?ColumbusHit {
        const page = self.columbus_page orelse return null;
        const hits = page.value.response.result.hits;
        return if (index < hits.len) hits[index] else null;
    }
    fn columbusAgent(self: *Controller, hit: ColumbusHit) ?*const control.AgentSession {
        if (self.model.projection()) |projection| for (projection.agent_sessions) |*agent| {
            if (std.mem.eql(u8, agent.owner_host_id, hit.source.owner) and std.mem.eql(u8, agent.endpoint_id, hit.source.endpoint) and std.mem.eql(u8, agent.thread_id, hit.source.thread)) return agent;
        };
        return null;
    }
    // The shared terminal can be anywhere. Only a Pane in this Tab can be reused.
    fn columbusTerminal(self: *Controller, hit: ColumbusHit) !?control.SessionIdentity {
        const executor = self.native_executor orelse return error.NativeWorkspaceUnavailable;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const tab = workspace.tab(workspace.selected_tab_id) orelse return error.UnknownTab;
        if (self.columbusAgent(hit)) |agent| {
            for (agent.live_terminals) |terminal| {
                if (tab.sessionPane(terminal.execution_target_id, terminal.tmux_session_id) != null) return terminal;
            }
            if (agent.live_terminals.len > 0) return agent.live_terminals[0];
            // An associated but offline Pane may be resumed in place. Only
            // verified live bindings may bypass the normal Host Open above.
            if (paneForSession(tab.*, agent.terminals) != null) return null;
        }
        try executor.checkColumbusCapacity();
        return null;
    }

    fn columbusPlacementFailed(self: *Controller, err: anyerror) void {
        if (self.columbus_status) |status| status.setText(switch (err) {
            error.TabFull => "This Tab is full. Free a Pane or choose another Tab.",
            error.WorkspaceChanged, error.UnknownTab => "The selected Tab changed. Choose the Session again.",
            else => @errorName(err),
        });
    }

    fn closeColumbusPreview(self: *Controller) void {
        self.clearRequest(&self.columbus_preview_request);
        self.cancelColumbusClick();
        if (self.columbus_preview != null and self.host_alive) self.host_window.setExpandedWorkspaceLayout(null);
        if (self.columbus_preview != null and self.host_alive) if (self.native_executor) |executor| {
            executor.closeColumbusPane() catch |err| std.log.warn("Restore Columbus layout: {s}", .{@errorName(err)});
        };
        self.columbus_preview_index = null;
        if (self.columbus_preview) |box| {
            self.columbus_preview = null;
            if (self.host_alive) {
                @import("lgp_workspace.zig").coverWindowComposer(self.host_window, false);
                if (self.columbus_rows) |rows| rows.unselectAll();
                if (self.native_executor) |executor| executor.activateSelectedConversation();
            }
            box.as(gobject.Object).unref();
        }
    }
    fn bindPreviewMenu(self: *Controller, widget: *gtk.Widget) void {
        const click = gtk.GestureClick.new();
        click.as(gtk.GestureSingle).setButton(3);
        click.as(gtk.EventController).setPropagationPhase(.capture);
        _ = gtk.GestureClick.signals.pressed.connect(click, *Controller, previewMenu, self, .{});
        widget.addController(click.as(gtk.EventController));
    }
    fn previewMenu(click: *gtk.GestureClick, _: c_int, x: f64, y: f64, self: *Controller) callconv(.c) void {
        const widget = click.as(gtk.EventController).getWidget() orelse return;
        const preview = self.columbus_preview orelse return;
        if (widget != preview.as(gtk.Widget)) {
            const index = std.fmt.parseInt(usize, std.mem.span(widget.getName()), 10) catch return;
            if (self.columbus_preview_index != index) return;
        }
        const popup = gtk.Popover.new();
        const close = gtk.Button.newWithLabel("Close preview");
        connect(close, Controller, closePreviewClicked, self);
        popup.setChild(close.as(gtk.Widget));
        popup.as(gtk.Widget).setParent(widget);
        const rect = gdk.Rectangle{ .f_x = @intFromFloat(x), .f_y = @intFromFloat(y), .f_width = 1, .f_height = 1 };
        popup.setPointingTo(&rect);
        _ = gtk.Popover.signals.closed.connect(popup, *Controller, previewMenuClosed, self, .{});
        popup.popup();
    }
    fn previewMenuClosed(popup: *gtk.Popover, _: *Controller) callconv(.c) void {
        popup.as(gtk.Widget).unparent();
    }
    fn closePreviewClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        if (button.as(gtk.Widget).getAncestor(gtk.Popover.getGObjectType())) |parent| {
            const popover = gobject.ext.cast(gtk.Popover, parent) orelse return;
            popover.popdown();
        }
        self.closeColumbusPreview();
    }
    fn columbusClicked(click: *gtk.GestureClick, count: c_int, x: f64, y: f64, self: *Controller) callconv(.c) void {
        self.cancelColumbusClick();
        if (self.active_tab != .inbox or count > 2) return;
        const widget = click.as(gtk.EventController).getWidget() orelse return;
        if (widget.pick(x, y, .{})) |target| {
            if (target.getAncestor(gtk.CheckButton.getGObjectType()) != null or gobject.ext.cast(gtk.CheckButton, target) != null) return;
        }
        const row = gobject.ext.cast(gtk.ListBoxRow, widget) orelse return;
        const index = indexOfResult(row);
        if (count == 2) {
            _ = click.as(gtk.Gesture).setState(.claimed);
            self.openColumbusRow(index);
            return;
        }
        if (self.columbus_open_request != null or self.columbus_asking) return;
        // Capture before GTK's double-click delay. An existing preview still
        // owns its destination until it is dismissed or promoted.
        if (self.columbus_preview == null) self.captureColumbusDestination(false) catch return;
        self.columbus_click_index = index;
        var interval: c_int = 400;
        if (gtk.Settings.getDefault()) |settings| {
            var value = gobject.ext.Value.new(c_int);
            defer value.unset();
            settings.as(gobject.Object).getProperty("gtk-double-click-time", &value);
            interval = value.getInt();
        }
        self.columbus_click_timer = glib.timeoutAdd(@intCast(@max(1, interval)), columbusClickReady, self);
    }

    fn cancelColumbusClick(self: *Controller) void {
        if (self.columbus_click_timer) |timer| _ = glib.Source.remove(timer);
        self.columbus_click_timer = null;
        self.columbus_click_index = null;
    }

    fn columbusClickReady(data: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(data orelse return 0));
        const index = self.columbus_click_index orelse return 0;
        self.columbus_click_timer = null;
        self.columbus_click_index = null;
        if (self.active_tab != .inbox) return 0;
        const hit = self.hitAt(index) orelse return 0;
        if (self.columbus_open_request != null) return 0;
        if (self.columbus_preview_index == index) {
            self.closeColumbusPreview();
            return 0;
        }
        self.closeColumbusExplorer();
        if (!self.columbusDestinationIsCurrent()) {
            self.columbusPlacementFailed(error.WorkspaceChanged);
            return 0;
        }
        const terminal = self.columbusTerminal(hit) catch |err| {
            self.columbusPlacementFailed(err);
            return 0;
        };
        const box = gtk.Box.new(.vertical, 0);
        _ = box.as(gobject.Object).refSink();
        box.as(gtk.Widget).addCssClass("background");
        box.as(gtk.Widget).setHexpand(1);
        box.as(gtk.Widget).setVexpand(1);
        self.columbus_preview = box;
        self.columbus_preview_index = index;
        if (self.columbus_rows) |rows| if (self.columbus_checks.items[index].as(gtk.Widget).getAncestor(gtk.ListBoxRow.getGObjectType())) |w| rows.selectRow(gobject.ext.cast(gtk.ListBoxRow, w));
        if (terminal) |live| self.showColumbusTerminal(live) else self.resumeColumbusPreview();
        return 0;
    }

    fn resumeColumbusPreview(self: *Controller) void {
        const hit = self.hitAt(self.columbus_preview_index orelse return) orelse return;
        const box = self.columbus_preview orelse return;
        clearBox(box);
        box.append(label("Resuming Session…", "body").as(gtk.Widget));
        self.host_window.setExpandedWorkspaceLayout(box.as(gtk.Widget));
        @import("lgp_workspace.zig").coverWindowComposer(self.host_window, true);
        @import("main.zig").requestColumbusResult(self.controller_id, .preview, .{ .kind = "open", .sources = &.{hit.source} });
    }
    fn retryColumbusPreview(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.resumeColumbusPreview();
    }
    fn columbusPreviewFailure(self: *Controller, message: []const u8) void {
        const box = self.columbus_preview orelse return;
        clearBox(box);
        @import("lgp_workspace.zig").coverWindowComposer(self.host_window, true);
        box.append((ownedLabel(self.allocator, message, "body") catch return).as(gtk.Widget));
        const retry = gtk.Button.newWithLabel("Retry");
        connect(retry, Controller, retryColumbusPreview, self);
        box.append(retry.as(gtk.Widget));
    }
    fn showColumbusTerminal(self: *Controller, identity: control.SessionIdentity) void {
        const box = self.columbus_preview orelse return;
        const executor = self.native_executor orelse return;
        if (!self.columbusDestinationIsCurrent()) {
            self.closeColumbusPreview();
            self.columbusPlacementFailed(error.WorkspaceChanged);
            return;
        }
        self.host_window.setExpandedWorkspaceLayout(null);
        @import("lgp_workspace.zig").coverWindowComposer(self.host_window, false);
        executor.previewColumbusPane(identity) catch |err| {
            if (err == error.TabFull or err == error.WorkspaceChanged) {
                self.closeColumbusPreview();
                self.columbusPlacementFailed(err);
                return;
            }
            self.host_window.setExpandedWorkspaceLayout(box.as(gtk.Widget));
            self.columbusPreviewFailure(@errorName(err));
        };
    }

    fn columbusActivated(_: *gtk.ListBox, row: *gtk.ListBoxRow, self: *Controller) callconv(.c) void {
        self.cancelColumbusClick();
        self.openColumbusRow(indexOfResult(row));
    }
    fn openColumbusRow(self: *Controller, index: usize) void {
        if (self.active_tab != .inbox or self.columbus_open_request != null or self.columbus_asking) return;
        const hit = self.hitAt(index) orelse return;
        const executor = self.native_executor orelse return;
        const retaining = self.columbus_preview_index == index;
        if (!retaining) self.closeColumbusPreview();
        if (retaining and self.columbus_preview_request != null) {
            // Keep the loading view until the same Open finishes placing the Pane.
            self.columbus_open_request = self.columbus_preview_request;
            self.columbus_preview_request = null;
            self.refreshColumbusChecks();
            return;
        }
        const preview = if (retaining) executor.columbusPreviewSession() else null;
        const live = preview orelse (self.columbusTerminal(hit) catch |err| {
            self.columbusPlacementFailed(err);
            return;
        }) orelse {
            self.openColumbusSources(&.{hit.source}, false);
            return;
        };
        if (!retaining) self.captureColumbusDestination(false) catch return;
        const destination = self.columbus_destination orelse return;
        executor.placeColumbus(destination.workspace, destination.tab, &.{live}, false) catch |err| {
            self.columbusPlacementFailed(err);
            return;
        };
        self.closeColumbusPreview();
        self.clearColumbusDestination();
        self.openCompactLayout();
    }
    fn columbusOpenChecked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        var sources: std.ArrayList(ColumbusSource) = .empty;
        defer sources.deinit(self.allocator);
        const rows = self.columbus_rows orelse return;
        var position: c_int = 0;
        var seen:std.AutoHashMapUnmanaged(usize,void)=.empty;
        defer seen.deinit(self.allocator);
        while (rows.getRowAtIndex(position)) |row| : (position += 1) {
            const i = indexOfResult(row);
            const hit = self.hitAt(i) orelse continue;
            if ((seen.getOrPut(self.allocator,i) catch return).found_existing) continue;
            if (self.columbus_checks.items[i].getActive() != 0) sources.append(self.allocator, hit.source) catch return;
        }
        self.openColumbusSources(sources.items, true);
    }
    fn clearColumbusDestination(self: *Controller) void {
        if (self.columbus_destination) |destination| {
            self.allocator.free(destination.workspace);
            self.allocator.free(destination.tab);
            self.columbus_destination = null;
        }
    }
    fn columbusDestinationIsCurrent(self: *Controller) bool {
        const destination = self.columbus_destination orelse return false;
        const executor = self.native_executor orelse return false;
        const current = executor.nativeWorkspaceSnapshot() orelse return false;
        return std.mem.eql(u8, destination.workspace, current.workspace_id) and
            std.mem.eql(u8, destination.tab, current.selected_tab_id);
    }
    fn captureColumbusDestination(self: *Controller, batch: bool) !void {
        const snapshot = (self.native_executor orelse return error.NativeWorkspaceUnavailable).nativeWorkspaceSnapshot() orelse return error.NativeWorkspaceUnavailable;
        const workspace = try self.allocator.dupe(u8, snapshot.workspace_id);
        errdefer self.allocator.free(workspace);
        const tab = try self.allocator.dupe(u8, snapshot.selected_tab_id);
        self.clearColumbusDestination();
        self.columbus_destination = .{ .workspace = workspace, .tab = tab, .batch = batch };
    }
    fn openColumbusSources(self: *Controller, sources: []const ColumbusSource, batch: bool) void {
        if (sources.len == 0 or self.columbus_open_request != null or self.columbus_asking) return;
        self.closeColumbusPreview();
        self.captureColumbusDestination(batch) catch return;
        self.columbus_status.?.setText("Opening Sessions…");
        @import("main.zig").requestColumbusResult(self.controller_id, .open, .{ .kind = "open", .sources = sources });
        self.refreshColumbusChecks();
    }
    fn finishColumbusOpen(self: *Controller, result: anytype) !void {
        const destination = self.columbus_destination orelse return;
        if (result.code) |code| return setLabel(self.allocator, self.columbus_status.?, code);
        var ids: std.ArrayList(control.SessionIdentity) = .empty;
        defer ids.deinit(self.allocator);
        var errors: std.ArrayList(u8) = .empty;
        defer errors.deinit(self.allocator);
        for (result.sessions) |opened| {
            if (opened.terminal) |terminal| try ids.append(self.allocator, terminal);
            if (opened.@"error") |message| try errors.print(self.allocator, "{s}: {s}\n", .{opened.source.thread, message});
        }
        if (ids.items.len > 0) try (self.native_executor orelse return).placeColumbus(destination.workspace, destination.tab, ids.items, destination.batch);
        if (errors.items.len == 0) {
            self.columbus_status.?.setText("");
            self.openCompactLayout();
        } else {
            for (self.columbus_checks.items, 0..) |check, i| {
                const hit = self.hitAt(i) orelse continue;
                const failed = for (result.sessions) |opened| {
                    if (opened.@"error" != null and (std.mem.eql(u8, opened.source.owner, hit.source.owner) and std.mem.eql(u8, opened.source.endpoint, hit.source.endpoint) and std.mem.eql(u8, opened.source.thread, hit.source.thread))) break true;
                } else false;
                check.setActive(@intFromBool(failed));
            }
            try setLabel(self.allocator, self.columbus_status.?, errors.items);
        }
    }

    fn renderInboxMessage(self: *Controller, message: inbox.Message, row: ?inbox.OverviewRow) void {
        const card = gtk.Box.new(.vertical, 7);
        card.as(gtk.Widget).addCssClass("card");
        setMargins(card.as(gtk.Widget), 10);
        const title_text = std.fmt.allocPrint(self.allocator, "{s}{s}", .{ message.session_label, if (message.unread) " · NEW" else "" }) catch return;
        defer self.allocator.free(title_text);
        card.append((ownedLabel(self.allocator, title_text, "heading") catch return).as(gtk.Widget));
        card.append((ownedLabel(self.allocator, message.summary, "caption") catch return).as(gtk.Widget));
        if (message.ai_invocation) |ai| {
            const ai_text = if (ai.@"error") |failure|
                std.fmt.allocPrint(self.allocator, "AI failed: {s}", .{failure}) catch null
            else
                std.fmt.allocPrint(self.allocator, "AI · {s} · {d} ms", .{ ai.model orelse "Auto", ai.duration_ms }) catch null;
            if (ai_text) |value| {
                defer self.allocator.free(value);
                card.append((ownedLabel(self.allocator, value, "caption") catch return).as(gtk.Widget));
            }
        }
        if (message.draft) |draft| {
            const draft_entry = gtk.Entry.new();
            setEntryText(self.allocator, draft_entry, draft) catch return;
            const save = gtk.Button.newWithLabel("Save Draft");
            const edit_context = self.makeInboxContext(message.id, message.revision, draft_entry) catch return;
            save.as(gobject.Object).weakRef(inboxContextWeakNotify, edit_context);
            connect(save, InboxContext, inboxEditClicked, edit_context);
            appendRow(card, draft_entry.as(gtk.Widget), save.as(gtk.Widget));
        }
        const reply = gtk.Entry.new();
        reply.setPlaceholderText("Reply to this message");
        const generate = gtk.Button.newWithLabel("Generate Draft");
        const reply_context = self.makeInboxContext(message.id, message.revision, reply) catch return;
        generate.as(gobject.Object).weakRef(inboxContextWeakNotify, reply_context);
        connect(generate, InboxContext, inboxReplyClicked, reply_context);
        appendRow(card, reply.as(gtk.Widget), generate.as(gtk.Widget));
        const actions = gtk.Box.new(.horizontal, 7);
        const open = gtk.Button.newWithLabel("Open Pane");
        const open_context = self.makeInboxContext(message.id, message.revision, null) catch return;
        open.as(gobject.Object).weakRef(inboxContextWeakNotify, open_context);
        connect(open, InboxContext, inboxOpenClicked, open_context);
        actions.append(open.as(gtk.Widget));
        if (std.mem.eql(u8, message.draft_status, "ready")) {
            const approve = gtk.Button.newWithLabel(if (message.stale_context)
                if (self.terminal_delivery_mode == .send) "Restore & Send" else "Restore & Insert"
            else if (self.terminal_delivery_mode == .send)
                "Approve & Send"
            else
                "Approve & Insert");
            approve.as(gtk.Widget).addCssClass("suggested-action");
            const approve_context = self.makeInboxContext(message.id, message.revision, null) catch return;
            approve.as(gobject.Object).weakRef(inboxContextWeakNotify, approve_context);
            connect(approve, InboxContext, inboxApproveClicked, approve_context);
            actions.append(approve.as(gtk.Widget));
        }
        card.append(actions.as(gtk.Widget));
        self.inbox_box.append(card.as(gtk.Widget));
        if (row) |value| self.applyInboxRowVisibility(card.as(gtk.Widget), value);
    }

    fn renderInboxFilters(self: *Controller, overview: inbox.Overview) void {
        const row = gtk.Box.new(.horizontal, 6);
        self.inbox_box.append(row.as(gtk.Widget));
        for (0..3) |i| {
            const combo = gtk.ComboBoxText.new();
            self.inbox_filters[i] = combo;
            combo.append("", switch (i) {
                0 => "All sources",
                1 => "All machines",
                else => "All states",
            });
            var seen = std.StringHashMap(void).init(self.allocator);
            defer seen.deinit();
            for ([_][]const inbox.OverviewRow{ overview.activity, overview.records }) |items| for (items) |item| {
                const value = switch (i) {
                    0 => item.source,
                    1 => item.execution_target_id,
                    else => item.task_status,
                };
                const entry = seen.getOrPut(value) catch continue;
                if (entry.found_existing) continue;
                const id = self.allocator.dupeSentinel(u8, value, 0) catch continue;
                defer self.allocator.free(id);
                const title = self.allocator.dupeSentinel(u8, if (i == 2) item.task_label else value, 0) catch continue;
                defer self.allocator.free(title);
                combo.append(id, title);
            };
            if (i == 2) combo.append("disconnected", "Observation disconnected");
            const selected = self.allocator.dupeSentinel(u8, self.inbox_filter_values[i] orelse "", 0) catch continue;
            defer self.allocator.free(selected);
            if (combo.as(gtk.ComboBox).setActiveId(selected) == 0) {
                combo.append(selected, selected);
                _ = combo.as(gtk.ComboBox).setActiveId(selected);
            }
            _ = gtk.ComboBox.signals.changed.connect(combo.as(gtk.ComboBox), *Controller, inboxFilterChanged, self, .{});
            combo.as(gtk.Widget).setHexpand(1);
            if (i < 2) row.append(combo.as(gtk.Widget)) else self.inbox_box.append(combo.as(gtk.Widget));
        }
    }
    fn inboxRowVisible(self: *Controller, row: inbox.OverviewRow) bool {
        const values = [_][]const u8{ row.source, row.execution_target_id, row.task_status };
        for (values, 0..) |value, i| if (self.inbox_filter_values[i]) |filter| {
            if (filter.len == 0) continue;
            if (i == 2 and std.mem.eql(u8, filter, "disconnected")) {
                if (!row.stale) return false;
            } else if (!std.mem.eql(u8, value, filter)) return false;
        };
        return true;
    }
    fn applyInboxRowVisibility(self: *Controller, widget: *gtk.Widget, row: inbox.OverviewRow) void {
        setWidgetName(self.allocator, widget, row.id) catch {};
        widget.setVisible(@intFromBool(self.inboxRowVisible(row)));
    }
    fn inboxFilterChanged(combo: *gtk.ComboBox, self: *Controller) callconv(.c) void {
        for (self.inbox_filters, 0..) |candidate, i| {
            if (candidate == null or candidate.?.as(gtk.ComboBox) != combo) continue;
            const active = combo.getActiveId() orelse return;
            const copy = self.allocator.dupe(u8, std.mem.span(active)) catch return;
            if (self.inbox_filter_values[i]) |old| self.allocator.free(old);
            self.inbox_filter_values[i] = copy;
        }
        const overview = (self.inbox_model.page() orelse return).overview orelse return;
        // Filter existing cards in place; don't destroy a focused GTK control
        // while its changed signal is being dispatched.
        var child = self.inbox_box.as(gtk.Widget).getFirstChild();
        while (child) |widget| : (child = widget.getNextSibling()) {
            const name = std.mem.span(widget.getName());
            for ([_][]const inbox.OverviewRow{ overview.activity, overview.records }) |items| for (items) |row| {
                if (std.mem.eql(u8, name, row.id)) widget.setVisible(@intFromBool(self.inboxRowVisible(row)));
            };
        }
    }
    fn renderInboxOverviewRow(self: *Controller, row: inbox.OverviewRow) void {
        const card = gtk.Box.new(.vertical, 6);
        card.as(gtk.Widget).addCssClass("card");
        setMargins(card.as(gtk.Widget), 10);
        card.append((ownedLabel(self.allocator, row.title, "heading") catch return).as(gtk.Widget));
        const origin = std.fmt.allocPrint(self.allocator, "{s} · {s}", .{ row.source, row.execution_target_id }) catch return;
        defer self.allocator.free(origin);
        card.append((ownedLabel(self.allocator, origin, "caption") catch return).as(gtk.Widget));
        card.append((ownedLabel(self.allocator, row.task_label, "heading") catch return).as(gtk.Widget));
        card.append((ownedLabel(self.allocator, row.observation_label, if (row.stale) "warning" else "caption") catch return).as(gtk.Widget));
        if (row.summary.len > 0) card.append((ownedLabel(self.allocator, row.summary, "caption") catch return).as(gtk.Widget));
        for (row.deliveries) |delivery| {
            card.append((ownedLabel(self.allocator, delivery.label, "caption") catch continue).as(gtk.Widget));
            if (delivery.error_code) |code| card.append((ownedLabel(self.allocator, code, "error") catch continue).as(gtk.Widget));
        }
        if (row.codex_binding_id != null or row.session != null) {
            const open = gtk.Button.newWithLabel(if (row.codex_binding_id != null) "Open original Thread" else "Open Session");
            const context = self.makeInboxContext(row.id, 0, null) catch return;
            open.as(gobject.Object).weakRef(inboxContextWeakNotify, context);
            connect(open, InboxContext, inboxOverviewOpenClicked, context);
            card.append(open.as(gtk.Widget));
        }
        self.applyInboxRowVisibility(card.as(gtk.Widget), row);
        self.inbox_box.append(card.as(gtk.Widget));
    }
    fn inboxOverviewOpenClicked(_: *gtk.Button, context: *InboxContext) callconv(.c) void {
        const self = context.controller;
        const overview = (self.inbox_model.page() orelse return).overview orelse return;
        for ([_][]const inbox.OverviewRow{ overview.activity, overview.records }) |items| for (items) |row| {
            if (!std.mem.eql(u8, context.message_id, row.id)) continue;
            if (row.codex_binding_id) |binding| {
                self.dispatch(.{ .open_codex_thread = .{ .owner = row.codex_owner_id orelse return, .binding = binding } });
            } else if (row.session) |session| self.dispatch(.{ .open_inbox_session = .{ .execution_target_id = session.execution_target, .tmux_session_id = session.tmux_session_id } });
            return;
        };
    }

    fn makeInboxContext(self: *Controller, id: []const u8, revision: u64, entry: ?*gtk.Entry) !*InboxContext {
        const context = try self.allocator.create(InboxContext);
        errdefer self.allocator.destroy(context);
        context.* = .{ .controller = self, .message_id = try self.allocator.dupe(u8, id), .revision = revision, .entry = entry };
        return context;
    }

    pub fn presentIdeaSessionPicker(self:*Controller,pane:[]const u8,view:[]const u8,context:?*anyopaque,callback:*const fn (?*anyopaque,[]const u8,[]const u8,[]const u8,[]const u8,[]const u8,[]const u8) void) void {
        const projection=self.model.projection() orelse return;
        self.idea_binding_context=context;self.idea_binding_callback=callback;
        self.presentSessionEditor(.codex_agent, projection.sessions.local_execution_target_id, pane, view, null);
    }
    fn presentSessionCreateEditor(self:*Controller,kind:SessionCreateKind,target_id:[]const u8) void {
        self.presentSessionEditor(kind, target_id, null, null, null);
    }
    fn sessionEditorWindowForPresentation(self: *Controller) ?*adw.Window {
        if (self.session_create_window == null) session_editor_window.create(Controller, self);
        const window = self.session_create_window orelse return null;
        if (window.as(gtk.Widget).getVisible() != 0) {
            window.as(gtk.Window).present();
            return null;
        }
        return window;
    }

    fn presentCodexRestart(self: *Controller, identity: control.SessionIdentity) void {
        _ = self.restartableSession(&.{identity}) orelse return;
        const window = self.sessionEditorWindowForPresentation() orelse return;
        self.editor.restarting = true;
        self.editor_open = true;
        session_editor_window.setRestartMode(self, true);
        session_editor_window.resize(self, false, false);
        self.editorInput(.{ .type = "open_restart", .request = .{
            .type = "preview_codex_restart", .execution_target_id = identity.execution_target_id,
            .tmux_session_id = identity.tmux_session_id,
        } });
        window.as(gtk.Window).present();
    }

    pub fn sessionRestartOptionsChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Controller) callconv(.c) void {
        if (self.editor.restarting and !self.session_create_configuring and self.editor.restart.?.options.getExpanded() != 0) {
            self.editorInput(.{ .type = "show_codex_run_settings" });
        }
    }

    pub fn codexRestartStatusChanged(self: *Controller) void {
        if (self.editor_open and self.editor.restarting)
            self.editorInput(.{ .type = "restart_status_changed" });
    }

    pub fn sessionRestartRefresh(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.editorInput(.{ .type = "refresh_restart" });
    }

    pub fn sessionRestartInterrupt(button: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (!self.editor_applying) self.editorInput(.{ .type = "restart_interrupt", .interrupt = button.getActive() != 0 });
    }
    pub fn sessionRestartAppServer(button: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (!self.editor_applying) self.editorInput(.{ .type = "restart_app_server", .restart = button.getActive() != 0 });
    }

    fn presentSessionEditor(self:*Controller,kind:SessionCreateKind,target_id:[]const u8,bind_pane:?[]const u8,bind_view:?[]const u8,explicit_tab:?[]const u8) void {
        const projection = self.model.projection() orelse return;
        _ = self.sessionEditorWindowForPresentation() orelse return;
        if (self.editor.restarting) {
            self.editor.restarting = false;
            session_editor_window.setRestartMode(self, false);
        }
        const initiating = if(self.native_executor) |executor| blk: {
            if (bind_pane != null or explicit_tab != null) {
                const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
                const tab_id = explicit_tab orelse snapshot.selected_tab_id;
                if (snapshot.tab(tab_id) == null) return;
                break :blk presentation_executor.Executor.QuickCreateTarget{ .workspace_id = snapshot.workspace_id, .tab_id = tab_id, .source = null };
            }
            break :blk executor.quickCreateTarget(self.host_window) catch return;
        } else return;
        if(self.idea_binding_pane) |v| self.allocator.free(v);
        if(self.idea_binding_view) |v| self.allocator.free(v);
        self.idea_binding_pane=if(bind_pane) |v| self.allocator.dupe(u8,v) catch null else null;
        self.idea_binding_view=if(bind_view) |v| self.allocator.dupe(u8,v) catch null else null;
        const workspace_copy = self.allocator.dupe(u8, initiating.workspace_id) catch return;
        const tab_copy = self.allocator.dupe(u8, initiating.tab_id) catch {
            self.allocator.free(workspace_copy);
            return;
        };
        if (self.session_create_workspace_id) |old| self.allocator.free(old);
        if (self.session_create_tab_id) |old| self.allocator.free(old);
        self.session_create_workspace_id = workspace_copy;
        self.session_create_tab_id = tab_copy;

        if (self.session_create_pending) {
            self.session_create_window.?.as(gtk.Window).present();
            return;
        }
        self.session_create_configuring = true;
        if (self.session_create_target_id) |value| {
            self.allocator.free(value);
        }
        self.session_create_target_id = self.allocator.dupe(
            u8,
            target_id,
        ) catch return;
        self.session_create_error.?.setLabel("");
        self.session_create_kind = kind;
        const group_json = std.json.Stringify.valueAlloc(self.allocator, projection.session_groups, .{}) catch return;
        defer self.allocator.free(group_json);
        const groups = std.json.parseFromSlice([]control.SessionTargetGroup, self.allocator, group_json, .{ .allocate = .alloc_always }) catch return;
        const endpoint_json = std.json.Stringify.valueAlloc(self.allocator, projection.codex_endpoints, .{}) catch return;
        defer self.allocator.free(endpoint_json);
        const endpoints = std.json.parseFromSlice([]control.CodexEndpoint, self.allocator, endpoint_json, .{ .allocate = .alloc_always, .ignore_unknown_fields = true }) catch return;
        if (self.session_create_endpoints) |old| old.deinit();
        self.session_create_endpoints = endpoints;
        if (self.session_create_groups) |old| old.deinit();
        self.session_create_groups = groups;
        const choices = gtk.StringList.new(null);
        defer choices.unref();
        var selected: u32 = 0;
        for (groups.value, 0..) |group, i| {
            const z = self.allocator.dupeSentinel(u8, group.title, 0) catch continue;
            defer self.allocator.free(z);
            choices.append(z);
            if (std.mem.eql(u8, group.id, target_id)) selected = @intCast(i);
        }
        self.session_create_machine.?.setModel(choices.as(@import("gio").ListModel));
        self.session_create_machine.?.setSelected(selected);
        self.session_create_type.?.setSelected(if (kind == .local_command) 1 else if (kind == .codex_agent) 2 else if (kind == .claude_agent) 3 else 0);
        self.session_create_mode.?.setSelected(if(bind_pane!=null) 1 else 0);
        self.session_create_resume_id.?.as(gtk.Editable).setText("");
        self.session_create_local_cli.?.setActive(0);
        self.setSessionCreateEditing(true);
        self.closeSharedEditor();
        self.session_create_name.?.as(gtk.Editable).setText("");
        self.session_create_directory.?.as(gtk.Editable).setText("");
        self.session_create_command.?.as(gtk.Editable).setText("");
        const command_visible = kind == .local_command;
        self.session_create_auto_restart.?.setActive(0);
        self.session_create_auto_restart.?.as(gtk.Widget).setVisible(@intFromBool(command_visible));
        self.session_create_command.?.as(gtk.Widget).setVisible(
            @intFromBool(command_visible),
        );
        self.session_create_command_label.?.as(gtk.Widget).setVisible(
            @intFromBool(command_visible),
        );
        self.session_create_yolo.?.setActive(1);
        self.session_create_advanced.?.setExpanded(1);
        self.session_create_configuring = false;
        self.updateSessionCreateChoices();
        self.session_create_window.?.as(gtk.Window).present();
        self.refreshEditorEndpoints(projection);
        self.requestCreationDirectory();
        self.focusNewSessionField();
    }

    fn focusNewSessionField(self: *Controller) void {
        const kind = self.session_create_kind;
        const focus = if (self.session_create_mode.?.getSelected() == 1)
            self.session_history_search
        else if (kind == .codex_agent or kind == .codex)
            self.session_create_name else self.session_create_directory;
        if (focus) |entry| _ = entry.as(gtk.Widget).grabFocus();
    }

    fn presentNewWorkspaceEditor(self: *Controller) void {
        if (self.new_workspace_window == null) {
            const window = auxiliary.create(self.app);
            window.as(gtk.Window).setTitle("New Workspace");
            window.as(gtk.Window).setIconName(
                "com.polarealm.PolarStation",
            );
            window.as(gtk.Window).setDefaultSize(340, 170);
            window.as(gtk.Window).setHideOnClose(1);
            window.as(gtk.Window).setTransientFor(
                self.host_window.as(gtk.Window),
            );
            const content = gtk.Box.new(.vertical, 16);
            setMargins(content.as(gtk.Widget), 22);
            content.append(
                label("New Workspace", "title-2")
                    .as(gtk.Widget),
            );
            const entry = gtk.Entry.new();
            entry.setPlaceholderText("Workspace name");
            content.append(entry.as(gtk.Widget));
            const buttons = gtk.Box.new(.horizontal, 8);
            buttons.as(gtk.Widget).setHalign(.end);
            const cancel = gtk.Button.newWithLabel("Cancel");
            const create_button = gtk.Button.newWithLabel("Create");
            create_button.as(gtk.Widget).addCssClass("suggested-action");
            connect(cancel, Controller, newWorkspaceCancelClicked, self);
            connect(create_button, Controller, newWorkspaceApplyClicked, self);
            buttons.append(cancel.as(gtk.Widget));
            buttons.append(create_button.as(gtk.Widget));
            content.append(buttons.as(gtk.Widget));
            window.setContent(content.as(gtk.Widget));
            self.new_workspace_window = window;
            self.new_workspace_entry = entry;
        }
        self.new_workspace_entry.?.as(gtk.Editable).setText(
            "Workspace",
        );
        self.new_workspace_window.?.as(gtk.Window).present();
    }

    fn presentRenameWorkspaceEditor(self: *Controller) void {
        const executor = self.native_executor orelse return;
        self.presentRenameEditor(
            .workspace,
            "Rename Workspace",
            "Workspace name",
            executor.nativeWorkspaceName() orelse "Workspace",
        ) catch {};
    }

    // Only widget mechanics and owned native draft identity live here. The
    // existing native catalog or Rust Host still validates and applies intents.
    fn presentRenameEditor(
        self: *Controller,
        target: RenameTarget,
        title: [:0]const u8,
        placeholder: [:0]const u8,
        current: []const u8,
    ) !void {
        if (self.rename_target != null) {
            self.rename_window.?.as(gtk.Window).present();
            return;
        }
        const owned_target = try target.clone(self.allocator);
        errdefer owned_target.deinit(self.allocator);
        const current_name = try self.allocator.dupeSentinel(u8, current, 0);
        defer self.allocator.free(current_name);
        if (self.rename_window == null) {
            const window = auxiliary.create(self.app);
            window.as(gtk.Window).setIconName("com.polarealm.PolarStation");
            window.as(gtk.Window).setDefaultSize(360, 200);
            window.as(gtk.Window).setHideOnClose(1);
            window.as(gtk.Window).setTransientFor(self.host_window.as(gtk.Window));
            window.as(gtk.Window).setModal(1);
            const toolbar = adw.ToolbarView.new();
            toolbar.addTopBar(adw.HeaderBar.new().as(gtk.Widget));
            const content = gtk.Box.new(.vertical, 12);
            setMargins(content.as(gtk.Widget), 22);
            const heading = label("", "title-2");
            content.append(heading.as(gtk.Widget));
            const entry = gtk.Entry.new();
            entry.setActivatesDefault(1);
            _ = gtk.Editable.signals.changed.connect(entry.as(gtk.Editable), *Controller, renameChanged, self, .{});
            content.append(entry.as(gtk.Widget));
            const message = label("", "error");
            message.setWrap(1);
            content.append(message.as(gtk.Widget));
            const buttons = gtk.Box.new(.horizontal, 8);
            buttons.as(gtk.Widget).setHalign(.end);
            const cancel = gtk.Button.newWithLabel("Cancel");
            const submit = gtk.Button.newWithLabel("Rename");
            submit.as(gtk.Widget).addCssClass("suggested-action");
            connect(cancel, Controller, renameCancelClicked, self);
            connect(submit, Controller, renameSubmitClicked, self);
            buttons.append(cancel.as(gtk.Widget));
            buttons.append(submit.as(gtk.Widget));
            content.append(buttons.as(gtk.Widget));
            toolbar.setContent(content.as(gtk.Widget));
            window.setContent(toolbar.as(gtk.Widget));
            window.as(gtk.Window).setDefaultWidget(submit.as(gtk.Widget));
            _ = gtk.Window.signals.close_request.connect(window.as(gtk.Window), *Controller, renameCloseRequested, self, .{});
            const keys = gtk.EventControllerKey.new();
            _ = gtk.EventControllerKey.signals.key_pressed.connect(keys, *Controller, renameKeyPressed, self, .{});
            window.as(gtk.Widget).addController(keys.as(gtk.EventController));
            self.rename_window = window;
            self.rename_heading = heading;
            self.rename_entry = entry;
            self.rename_submit = submit;
            self.rename_cancel = cancel;
            self.rename_error = message;
        }
        self.rename_target = owned_target;
        self.rename_pending = false;
        self.rename_window.?.as(gtk.Window).setTitle(title);
        self.rename_heading.?.setText(title);
        self.rename_entry.?.setPlaceholderText(placeholder);
        self.rename_entry.?.as(gtk.Editable).setText(current_name);
        self.rename_entry.?.as(gtk.Widget).setSensitive(1);
        self.rename_cancel.?.as(gtk.Widget).setSensitive(1);
        self.rename_error.?.as(gtk.Widget).setVisible(0);
        renameChanged(self.rename_entry.?.as(gtk.Editable), self);
        self.rename_window.?.as(gtk.Window).present();
        _ = self.rename_entry.?.as(gtk.Widget).grabFocus();
        self.rename_entry.?.as(gtk.Editable).selectRegion(0, -1);
    }

    fn ensureConnections(self: *Controller) void {
        if (self.connections == null) {
            const window = self.allocator.create(connections_window.Panel) catch return;
            window.* = connections_window.Panel.init(self.allocator, self.app, connectionChanged, self);
            window.codex_send = self.codex_send;
            window.codex_context = self.codex_context;
            window.open_saved_host = openSavedHost;
            window.check = connectionCheck;
            window.ssh_read = connectionSshRead;
            window.controller_id = self.controller_id;
            self.connections = window;
        }
        self.connections.?.connectCodex(self.model.host_id);

    }
    pub fn importWorkspaceHosts(self:*Controller,bytes:[]const u8,parent:?*gtk.Window,inline_parent:?*gtk.Box,callback:*const fn(?*anyopaque) void,context:?*anyopaque) void {
        self.ensureConnections();
        const projection=self.model.projection() orelse return;
        if(self.connections)|connections|{
            connections.update(projection.connections);
            const review=connections.transfer() orelse return;
            review.parent=parent;review.inline_parent=inline_parent;review.on_review_closed=callback;review.review_context=context;
            if(review.window)|window|window.setTransientFor(parent);
            connections.importHostsBundle(bytes);
        }
    }
    pub fn embedConnections(self: *Controller, target: []const u8, page: []const u8, object_id: []const u8) ?@import("auxiliary_window.zig").ContentLease {
        const projection = self.model.projection() orelse return null;
        self.ensureConnections();
        return if (self.connections) |connections| connections.embed(self.host_window.as(gtk.Window), projection.connections, target, page, object_id) else null;
    }
    fn connectionSshRead(context: ?*anyopaque, token: u64, request: control_center_intent.EditorRequest) void {
        const self: *Controller = @ptrCast(@alignCast(context.?));
        self.dispatch(.{ .session_editor = .{ .request = request, .generation = token, .connections = true } });
    }
    fn openSavedHost(context: ?*anyopaque, id: []const u8) void {
        const self: *Controller = @ptrCast(@alignCast(context.?));
        self.openSettings(.{ .page="agent_host", .target=id });
    }
    fn connectionCheck(context: ?*anyopaque, id: []const u8, polar: bool) void {
        const self: *Controller = @ptrCast(@alignCast(context.?));
        self.dispatch(.{ .check_connection = .{ .target_id = id, .polar = polar } });
    }
    fn connectionChanged(context: ?*anyopaque, update: control_center_intent.ConnectionUpdate) void {
        const self: *Controller = @ptrCast(@alignCast(context.?));
        self.dispatch(.{ .update_connection = update });
    }
    pub fn connectionResult(self: *Controller, message: ?[]const u8) void {
        if (self.connections) |window| {
            if (self.model.projection()) |p| window.update(p.connections);
            window.result(message);
        }
    }

    pub fn presentSshTargetEditor(self: *Controller) void {
        const editor = if (self.model.projection()) |projection|
            &projection.header.ssh_target_editor
        else
            null;
        if(editor) |target| if(target.route_profile) |route| {
            if(route.addresses != null) {
                self.openSettings(.{.page="connections",.target=target.target_id,.section="connection"});
                return;
            }
        };
        self.ssh_target_draft.begin(self.allocator, editor) catch return;
        if (self.ssh_target_window == null) {
            const window = auxiliary.create(self.app);
            window.as(gtk.Window).setIconName(
                "com.polarealm.PolarStation",
            );
            window.as(gtk.Window).setDefaultSize(470, 560);
            window.as(gtk.Window).setHideOnClose(1);
            window.as(gtk.Window).setTransientFor(
                self.host_window.as(gtk.Window),
            );
            const content = gtk.Box.new(.vertical, 12);
            setMargins(content.as(gtk.Widget), 22);
            const title = label("", "title-2");
            content.append(title.as(gtk.Widget));
            const workspace_name = label("", "caption");
            workspace_name.as(gtk.Widget).addCssClass("dim-label");
            content.append(workspace_name.as(gtk.Widget));
            const destination_label = label("", "heading");
            content.append(destination_label.as(gtk.Widget));
            const entry = gtk.Entry.new();
            content.append(entry.as(gtk.Widget));
            const route_toggle = gtk.ToggleButton.new();
            route_toggle.as(gtk.Button).setLabel("Use explicit LAN/WAN route");
            content.append(route_toggle.as(gtk.Widget));
            const lan_address_label = label("LAN address", "caption");
            const lan_address = gtk.Entry.new();
            lan_address.setPlaceholderText("192.0.2.10");
            content.append(lan_address_label.as(gtk.Widget));
            content.append(lan_address.as(gtk.Widget));
            const lan_port_label = label("LAN SSH port", "caption");
            const lan_port = gtk.Entry.new();
            lan_port.setPlaceholderText("22");
            content.append(lan_port_label.as(gtk.Widget));
            content.append(lan_port.as(gtk.Widget));
            const wan_host_label = label("WAN DNS host", "caption");
            const wan_host = gtk.Entry.new();
            wan_host.setPlaceholderText("remote.example");
            content.append(wan_host_label.as(gtk.Widget));
            content.append(wan_host.as(gtk.Widget));
            const wan_port_label = label("WAN SSH port", "caption");
            const wan_port = gtk.Entry.new();
            wan_port.setPlaceholderText("22888");
            content.append(wan_port_label.as(gtk.Widget));
            content.append(wan_port.as(gtk.Widget));
            const doh_primary_label = label("DoH provider 1", "caption");
            const doh_primary = gtk.Entry.new();
            doh_primary.setPlaceholderText("google");
            content.append(doh_primary_label.as(gtk.Widget));
            content.append(doh_primary.as(gtk.Widget));
            const doh_secondary_label = label("DoH provider 2", "caption");
            const doh_secondary = gtk.Entry.new();
            doh_secondary.setPlaceholderText("cloudflare");
            content.append(doh_secondary_label.as(gtk.Widget));
            content.append(doh_secondary.as(gtk.Widget));
            const status_label = label("", "caption");
            status_label.setWrap(1);
            status_label.setSelectable(1);
            content.append(status_label.as(gtk.Widget));
            const error_label = label("", "caption");
            error_label.setSelectable(1);
            error_label.as(gtk.Widget).addCssClass("error");
            error_label.as(gtk.Widget).setVisible(0);
            content.append(error_label.as(gtk.Widget));
            const buttons = gtk.Box.new(.horizontal, 8);
            buttons.as(gtk.Widget).setHalign(.end);
            const cancel = gtk.Button.new();
            const save = gtk.Button.new();
            save.as(gtk.Widget).addCssClass("suggested-action");
            connect(cancel, Controller, sshTargetCancelClicked, self);
            connect(save, Controller, sshTargetSaveClicked, self);
            buttons.append(cancel.as(gtk.Widget));
            buttons.append(save.as(gtk.Widget));
            content.append(buttons.as(gtk.Widget));
            window.setContent(content.as(gtk.Widget));
            self.ssh_target_window = window;
            self.ssh_target_title = title;
            self.ssh_target_workspace = workspace_name;
            self.ssh_target_destination_label = destination_label;
            self.ssh_target_entry = entry;
            self.ssh_target_route_toggle = route_toggle;
            self.ssh_target_lan_address = lan_address;
            self.ssh_target_lan_port = lan_port;
            self.ssh_target_wan_host = wan_host;
            self.ssh_target_wan_port = wan_port;
            self.ssh_target_doh_primary = doh_primary;
            self.ssh_target_doh_secondary = doh_secondary;
            self.ssh_target_error = error_label;
            self.ssh_target_status = status_label;
            self.ssh_target_cancel = cancel;
            self.ssh_target_save = save;
            _ = gtk.Editable.signals.changed.connect(
                entry.as(gtk.Editable),
                *Controller,
                sshTargetChanged,
                self,
                .{},
            );
            _ = gtk.ToggleButton.signals.toggled.connect(
                route_toggle,
                *Controller,
                sshTargetRouteToggled,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                lan_address.as(gtk.Editable),
                *Controller,
                sshTargetLanAddressChanged,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                lan_port.as(gtk.Editable),
                *Controller,
                sshTargetLanPortChanged,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                wan_host.as(gtk.Editable),
                *Controller,
                sshTargetWanHostChanged,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                wan_port.as(gtk.Editable),
                *Controller,
                sshTargetWanPortChanged,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                doh_primary.as(gtk.Editable),
                *Controller,
                sshTargetDohPrimaryChanged,
                self,
                .{},
            );
            _ = gtk.Editable.signals.changed.connect(
                doh_secondary.as(gtk.Editable),
                *Controller,
                sshTargetDohSecondaryChanged,
                self,
                .{},
            );
        }
        const recovery = self.sshTargetRecovery();
        setWindowTitle(self.allocator, self.ssh_target_window.?, std.mem.span(recovery.host_label)) catch return;
        setLabel(self.allocator, self.ssh_target_title.?, std.mem.span(recovery.host_label)) catch return;
        setLabel(
            self.allocator,
            self.ssh_target_workspace.?,
            self.ssh_target_draft.target_id orelse "Host configuration unavailable",
        ) catch return;
        setLabel(
            self.allocator,
            self.ssh_target_destination_label.?,
            std.mem.span(recovery.destination_label),
        ) catch return;
        setEntryPlaceholder(
            self.allocator,
            self.ssh_target_entry.?,
            if (editor) |value| value.destination_placeholder else "user@host",
        ) catch return;
        setButtonLabel(
            self.allocator,
            self.ssh_target_cancel.?,
            if (editor) |value| value.cancel_label else "Close",
        ) catch return;
        setButtonLabel(
            self.allocator,
            self.ssh_target_save.?,
            std.mem.span(recovery.save_label),
        ) catch return;
        const destination = self.allocator.dupeSentinel(
            u8,
            self.ssh_target_draft.destination orelse "", 0) catch return;
        defer self.allocator.free(destination);
        self.ssh_target_syncing = true;
        self.ssh_target_entry.?.as(gtk.Editable).setText(destination);
        self.ssh_target_route_toggle.?.setActive(@intFromBool(self.ssh_target_draft.route.enabled));
        setEntryText(self.allocator, self.ssh_target_lan_address.?, self.ssh_target_draft.route.lan_address orelse "") catch return;
        setEntryText(self.allocator, self.ssh_target_lan_port.?, self.ssh_target_draft.route.lan_port orelse "22") catch return;
        setEntryText(self.allocator, self.ssh_target_wan_host.?, self.ssh_target_draft.route.wan_host orelse "") catch return;
        setEntryText(self.allocator, self.ssh_target_wan_port.?, self.ssh_target_draft.route.wan_port orelse "22888") catch return;
        setEntryText(self.allocator, self.ssh_target_doh_primary.?, self.ssh_target_draft.route.doh_primary orelse "google") catch return;
        setEntryText(self.allocator, self.ssh_target_doh_secondary.?, self.ssh_target_draft.route.doh_secondary orelse "cloudflare") catch return;
        self.ssh_target_syncing = false;
        self.refreshSshTargetRouteFields();
        self.refreshSshTargetRecovery();
        self.ssh_target_window.?.as(gtk.Window).present();
    }

    fn sshTargetRecovery(self: *Controller) control.RecoveryView {
        return control.polar_station_recovery_view(
            self.model.connection == .connected,
            self.ssh_target_draft.target_id != null,
            self.ssh_target_draft.pending,
        );
    }

    fn refreshSshTargetRouteFields(self: *Controller) void {
        const enabled = if (self.ssh_target_route_toggle) |route_button|
            route_button.getActive() != 0
        else
            false;
        const sensitive: c_int = @intFromBool(enabled);
        if (self.ssh_target_lan_address) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
        if (self.ssh_target_lan_port) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
        if (self.ssh_target_wan_host) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
        if (self.ssh_target_wan_port) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
        if (self.ssh_target_doh_primary) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
        if (self.ssh_target_doh_secondary) |entry| entry.as(gtk.Widget).setSensitive(sensitive);
    }

    fn refreshSshTargetRecovery(self: *Controller) void {
        const recovery = self.sshTargetRecovery();
        if (self.ssh_target_status) |status| status.setText(recovery.status);
        if (self.ssh_target_save) |save| {
            save.setLabel(recovery.save_label);
            save.as(gtk.Widget).setSensitive(@intFromBool(!self.ssh_target_draft.pending));
        }
        if (self.ssh_target_error) |message| {
            setLabel(self.allocator, message, self.model.last_error orelse "") catch {};
            message.as(gtk.Widget).setVisible(@intFromBool(self.model.last_error != null));
        }
    }

    pub fn sshTargetAccepted(self: *Controller) void {
        self.ssh_target_draft.accept(self.allocator);
        self.refreshSshTargetRecovery();
        if (self.ssh_target_window) |window| {
            if (!self.ssh_target_draft.dirty) window.as(gtk.Widget).setVisible(0);
        }
        if (self.ssh_target_save) |save| {
            save.as(gtk.Widget).setSensitive(1);
        }
    }

    pub fn sshTargetRejected(self: *Controller) void {
        self.ssh_target_draft.pending = false;
        self.refreshSshTargetRecovery();
        if (self.ssh_target_error) |error_label| {
            const message = self.model.last_error orelse
                "Polar Station could not save the SSH target.";
            setLabel(self.allocator, error_label, message) catch {};
            error_label.as(gtk.Widget).setVisible(1);
        }
        if (self.ssh_target_save) |save| {
            save.as(gtk.Widget).setSensitive(1);
        }
        if (self.ssh_target_window) |window| {
            window.as(gtk.Window).present();
        }
    }

    fn isWorkspaceMutation(action: Action) bool {
        return switch (action) {
            .place_sessions, .toggle_session_assignment, .quick_create_session, .use_existing_session, .create_session,
            .create_codex_session, .create_agent_session, .rename_workspace,
            .select_tab, .rename_tab, .add_tab, .delete_tab, .reorder_tab, .tab_group, .set_pane_hidden,
            .reorder_pane, .move_pane, .remove_pane, .select_pane, .activate_pane,
            .toggle_display_mode => true,
            else => false,
        };
    }

    fn dispatch(self: *Controller, action: Action) void {
        if (self.sessions_visible) if (self.workspace_manager) |manager| {
            if (manager.isPreview() and isWorkspaceMutation(action)) {
                manager.problem("Switch to this Workspace before assigning or editing Sessions.");
                return;
            }
        };
        self.action_fn(self.action_context, self.controller_id, action);
    }

    pub fn presentAcceptedAuxiliary(
        self: *Controller,
        kind: AuxiliaryKind,
    ) void {
        switch (kind) {
            .iphone => @import("station_pairing_window.zig").present(
                self.app,
                if (self.host_alive) self.host_window.as(gtk.Window) else null,
            ),
        }
    }

    fn makeSessionButtonContext(
        self: *Controller,
        identity: *const control.SessionIdentity,
    ) !*SessionButtonContext {
        const context = try self.allocator.create(SessionButtonContext);
        errdefer self.allocator.destroy(context);
        const execution_target_id = try self.allocator.dupe(
            u8,
            identity.execution_target_id,
        );
        errdefer self.allocator.free(execution_target_id);
        const tmux_session_id = try self.allocator.dupe(
            u8,
            identity.tmux_session_id,
        );
        errdefer self.allocator.free(tmux_session_id);
        context.* = .{
            .allocator = self.allocator,
            .controller = self,
            .execution_target_id = execution_target_id,
            .tmux_session_id = tmux_session_id,
        };
        return context;
    }

    fn makeSessionCreateTargetContext(
        self: *Controller,
        target_id: []const u8,
    ) !*SessionCreateTargetContext {
        const context = try self.allocator.create(SessionCreateTargetContext);
        errdefer self.allocator.destroy(context);
        const owned_target_id = try self.allocator.dupe(u8, target_id);
        errdefer self.allocator.free(owned_target_id);
        context.* = .{
            .allocator = self.allocator,
            .controller = self,
            .target_id = owned_target_id,
        };
        return context;
    }

    fn clearSessionRows(self: *Controller) void {
        self.cancelSessionScrollAnchor();
        self.cancelSessionClick();
        if (self.session_pressed_key) |key| self.allocator.free(key);
        self.session_pressed_key = null;
        self.clearSidebarSelection();
        if (self.session_selection_anchor) |old| self.allocator.free(old);
        self.session_selection_anchor = null;
        self.sessions_hint.as(gtk.Widget).setVisible(0);
        if (self.session_details_key) |old| self.allocator.free(old);
        self.session_details_key = null;
        var rows = self.session_rows.iterator();
        while (rows.next()) |entry| {
            self.retireSessionPopover(entry.value_ptr);
            const row = entry.value_ptr.widget;
            if (row.as(gtk.Widget).getParent() != null) self.sessions_list.remove(row.as(gtk.Widget));
            row.as(gobject.Object).unref();
            self.allocator.free(entry.key_ptr.*);
        }
        self.session_rows.clearRetainingCapacity();
        self.session_order.clearRetainingCapacity();
        self.session_popovers.clearRetainingCapacity();
        clearList(self.sessions_list);
    }

    fn makeTabButtonContext(
        self: *Controller,
        tab: *const control.Tab,
        tab_index: usize,
        tab_count: usize,
    ) !*TabButtonContext {
        const context = try self.allocator.create(TabButtonContext);
        errdefer self.allocator.destroy(context);
        const tab_id = try self.allocator.dupe(u8, tab.id);
        errdefer self.allocator.free(tab_id);
        const delete_confirmation_id = if (tab.delete_action.confirmation) |confirmation|
            try self.allocator.dupe(u8, confirmation.id)
        else
            null;
        errdefer if (delete_confirmation_id) |value|
            self.allocator.free(value);
        context.* = .{
            .allocator = self.allocator,
            .controller = self,
            .tab_id = tab_id,
            .tab_index = tab_index,
            .tab_count = tab_count,
            .pane_count = tab.panes.len,
            .delete_confirmation_id = delete_confirmation_id,
        };
        return context;
    }

    fn makePaneButtonContext(
        self: *Controller,
        tab_id_value: []const u8,
        pane_id_value: []const u8,
    ) !*PaneButtonContext {
        const context = try self.allocator.create(PaneButtonContext);
        errdefer self.allocator.destroy(context);
        const tab_id = try self.allocator.dupe(u8, tab_id_value);
        errdefer self.allocator.free(tab_id);
        const pane_id = try self.allocator.dupe(u8, pane_id_value);
        errdefer self.allocator.free(pane_id);
        context.* = .{
            .allocator = self.allocator,
            .controller = self,
            .tab_id = tab_id,
            .pane_id = pane_id,
        };
        return context;
    }

    fn clearWorkspaceMap(self: *Controller) void {
        self.cancelLayoutScrollAnchor();
        self.closePaneSummaryPopover();
        for (self.layout_cards.items) |card| self.retireLayoutCard(card.root);
        self.layout_cards.clearRetainingCapacity();
        self.compact_folded_header.as(gtk.Widget).setVisible(0);
        self.expanded_folded_header.as(gtk.Widget).setVisible(0);
        self.expanded_folded_cards.as(gtk.Widget).setVisible(0);
    }

    fn trackMapActionPopover(self: *Controller, popover: *gtk.Popover) !void {
        try self.map_action_popovers.append(self.allocator, popover);
        _ = gtk.Popover.signals.closed.connect(popover, *Controller, mapActionClosed, self, .{});
    }

    fn mapActionClosed(_: *gtk.Popover, self: *Controller) callconv(.c) void {
        // Destroying an old card may emit closed while it is being replaced.
        if (self.rendering) return;
        if (self.pending_map_render_source != null) return;
        self.pending_map_render_source = glib.idleAdd(mapActionRender, self);
    }

    fn mapActionRender(ud: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(ud orelse return 0));
        self.pending_map_render_source = null;
        if (self.active_tab_drag) |tab_id| {
            if (self.active_drag_source != null) return 0;
            self.active_tab_drag = null;
            defer self.allocator.free(tab_id);
            const index = self.pending_tab_move_index;
            self.pending_tab_move_index = null;
            if (index) |to_index| {
                if (self.host_alive) self.dispatch(.{ .reorder_tab = .{ .tab_id = tab_id, .to_index = to_index } });
            }
        }
        if (self.host_alive) self.render();
        return 0;
    }

    fn archiveExpanded(_: *gobject.Object, _: *gobject.ParamSpec, expander: *gtk.Expander) callconv(.c) void {
        expander.setLabel(if (expander.getExpanded() != 0) "− Archived" else "+ Archived");
    }

    fn collapseArchived(_: *gtk.Popover, rows: *gtk.Box) callconv(.c) void {
        var child = rows.as(gtk.Widget).getFirstChild();
        while (child) |widget| : (child = widget.getNextSibling()) {
            if (gobject.ext.cast(gtk.Expander, widget)) |expander| expander.setExpanded(0);
        }
    }

    fn workspacePreviewClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const id = self.allocator.dupe(u8, std.mem.span(button.as(gtk.Widget).getName())) catch return;
        defer self.allocator.free(id);
        self.workspace_menu.popdown();
        self.openExpandedLayout(id);
    }

    fn workspaceClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        self.workspace_menu.popdown();
        self.dispatch(.{ .select_workspace = .{
            .workspace_id = std.mem.span(button.as(gtk.Widget).getName()),
        } });
    }

    fn tabClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        self.queueTabSelection(std.mem.span(button.as(gtk.Widget).getName()));
    }

    fn tabDragPrepare(source: *gtk.DragSource, _: f64, _: f64, context: *TabButtonContext) callconv(.c) ?*gdk.ContentProvider {
        const self = context.controller;
        if (self.active_pane_drag != null or self.active_tab_drag != null) return null;
        self.active_tab_drag = self.allocator.dupe(u8, context.tab_id) catch return null;
        self.pending_tab_move_index = null;
        self.active_tab_drag_index = context.tab_index;
        self.active_drag_source = source;
        const text = self.allocator.dupeSentinel(u8, context.tab_id, 0) catch {
            self.allocator.free(self.active_tab_drag.?);
            self.active_tab_drag = null;
            self.active_drag_source = null;
            return null;
        };
        defer self.allocator.free(text);
        var value = gobject.ext.Value.newFrom(text);
        defer value.unset();
        return gdk.ContentProvider.newForValue(&value);
    }

    fn tabDragEnd(_: *gtk.DragSource, _: *gdk.Drag, _: c_int, context: *TabButtonContext) callconv(.c) void {
        context.controller.finishTabDrag(false);
    }

    fn tabDragCancel(_: *gtk.DragSource, _: *gdk.Drag, _: gdk.DragCancelReason, context: *TabButtonContext) callconv(.c) c_int {
        context.controller.finishTabDrag(true);
        return 0;
    }

    fn finishTabDrag(self: *Controller, cancelled: bool) void {
        if (cancelled) self.pending_tab_move_index = null;
        self.active_drag_source = null;
        if (self.pending_map_render_source == null) self.pending_map_render_source = glib.idleAdd(mapActionRender, self);
    }

    fn acceptsTabDrop(context: *TabButtonContext, value: ?*const gobject.Value) bool {
        const id = context.controller.active_tab_drag orelse return false;
        const data = value orelse return false;
        const text = data.getString() orelse return false;
        return !std.mem.eql(u8, id, context.tab_id) and std.mem.eql(u8, id, std.mem.span(text));
    }

    fn paneDragPrepare(
        source: *gtk.DragSource,
        _: f64,
        _: f64,
        context: *PaneButtonContext,
    ) callconv(.c) ?*gdk.ContentProvider {
        const self = context.controller;
        const executor = self.native_executor orelse return null;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return null;
        const tab = workspace.tab(context.tab_id) orelse return null;
        _ = tab.pane(context.pane_id) orelse return null;
        if (self.active_pane_drag != null) return null;
        const payload = std.fmt.allocPrint(
            context.allocator,
            "{s}\n{s}",
            .{ context.tab_id, context.pane_id },
        ) catch return null;
        defer context.allocator.free(payload);
        const payload_z = context.allocator.dupeSentinel(u8, payload, 0) catch return null;
        defer context.allocator.free(payload_z);
        var value = gobject.ext.Value.newFrom(payload_z);
        defer value.unset();
        self.active_pane_drag = (pane_interaction.PaneDrop{
            .workspace_id = workspace.workspace_id,
            .from_tab_id = context.tab_id,
            .pane_id = context.pane_id,
            .to_tab_id = context.tab_id,
        }).clone(self.allocator) catch return null;
        self.active_drag_source = source;
        self.suppress_pane_click = true;
        self.cancelPendingPaneSummary();
        self.closePaneSummaryPopover();
        self.clearPendingPaneAction();
        log.info("Pane drag prepared", .{});
        return gdk.ContentProvider.newForValue(&value);
    }

    fn panePointerEvent(_: *gtk.EventControllerLegacy, event: *gdk.Event, self: *Controller) callconv(.c) c_int {
        const kind = event.getEventType();
        if (kind == .button_press or kind == .button_release) {
            const button: *gdk.ButtonEvent = @ptrCast(event);
            if (button.getButton() != 1) return 0;
        }
        switch (kind) {
            .button_press, .touch_begin => {
                self.pane_pointer_down = true;
                self.suppress_pane_click = false;
                self.cancelPendingPaneSummary();
            },
            .button_release, .touch_end, .touch_cancel => {
                self.pane_pointer_down = false;
                self.resumePointerRender();
            },
            else => {},
        }
        return 0;
    }

    fn paneDragBegin(_: *gtk.DragSource, _: *gdk.Drag, context: *PaneButtonContext) callconv(.c) void {
        context.controller.suppress_pane_click = true;
        log.info("Pane drag began", .{});
    }

    fn paneDragCancel(_: *gtk.DragSource, _: *gdk.Drag, _: gdk.DragCancelReason, context: *PaneButtonContext) callconv(.c) c_int {
        context.controller.finishPaneDrag(true);
        return 0;
    }

    fn paneDragEnd(_: *gtk.DragSource, _: *gdk.Drag, _: c_int, context: *PaneButtonContext) callconv(.c) void {
        // A move is committed by the native executor once, never deleted again
        // from the DragSource's delete_data notification.
        context.controller.finishPaneDrag(false);
    }

    fn finishPaneDrag(self: *Controller, cancelled: bool) void {
        if (cancelled) self.clearPendingPaneMove();
        if (self.active_pane_drag) |drag| drag.deinit(self.allocator);
        self.active_pane_drag = null;
        self.active_drag_source = null;
        self.pane_pointer_down = false;
        if (self.pending_pane_move != null and self.pending_pane_move_source == null) {
            self.pending_pane_move_source = glib.idleAdd(paneMoveIdle, self);
        }
        // Clear all previews after GTK has left the callback, even if there
        // was no backend refresh during the gesture.
        self.deferred_pointer_render = true;
        self.resumePointerRender();
        log.info("Pane drag ended cancelled={}", .{cancelled});
    }

    fn cancelPaneDrag(self: *Controller) void {
        if (self.active_drag_source) |source| source.dragCancel();
        if (self.active_pane_drag != null) self.finishPaneDrag(true);
        if (self.active_tab_drag) |id| self.allocator.free(id);
        self.active_tab_drag = null;
        self.pending_tab_move_index = null;
        self.pane_pointer_down = false;
        self.clearPendingPaneMove();
    }

    fn resumePointerRender(self: *Controller) void {
        if (self.pane_pointer_down or self.active_pane_drag != null or self.active_tab_drag != null or !self.deferred_pointer_render) return;
        if (self.pending_map_render_source == null) self.pending_map_render_source = glib.idleAdd(mapActionRender, self);
    }

    fn acceptedPaneDrop(
        self: *Controller,
        value: ?*const gobject.Value,
        to_tab_id: []const u8,
        anchor: ?[]const u8,
        placement: pane_interaction.Placement,
    ) ?pane_interaction.PaneDrop {
        var drop = self.active_pane_drag orelse return null;
        const payload = gobject.ext.Value.get(value orelse return null, ?[:0]const u8) orelse return null;
        const separator = std.mem.indexOfScalar(u8, payload, '\n') orelse return null;
        if (!std.mem.eql(u8, payload[0..separator], drop.from_tab_id) or
            !std.mem.eql(u8, payload[separator + 1 ..], drop.pane_id)) return null;
        drop.to_tab_id = to_tab_id;
        drop.anchor_pane_id = anchor;
        drop.placement = placement;
        const executor = self.native_executor orelse return null;
        const current = executor.nativeWorkspaceSnapshot() orelse return null;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        _ = (pane_interaction.planDrop(arena.allocator(), current, drop) catch return null) orelse return null;
        return drop;
    }

    fn clearDropHighlight(widget: *gtk.Widget) void {
        inline for (.{ "pane-drop-left", "pane-drop-right", "pane-drop-up", "pane-drop-down", "pane-drop-append" }) |name| widget.removeCssClass(name);
    }

    fn paneDropMotion(target: *gtk.DropTarget, x: f64, y: f64, context: *PaneButtonContext) callconv(.c) gdk.DragAction {
        const widget = (context.button orelse return .{}).as(gtk.Widget);
        clearDropHighlight(widget);
        const edge = pane_interaction.dropEdge(x, y, @floatFromInt(widget.getWidth()), @floatFromInt(widget.getHeight())) orelse return .{};
        _ = context.controller.acceptedPaneDrop(target.getValue(), context.tab_id, context.pane_id, edge.placement()) orelse return .{};
        widget.addCssClass(switch (edge) {
            .left => "pane-drop-left",
            .right => "pane-drop-right",
            .up => "pane-drop-up",
            .down => "pane-drop-down",
        });
        return gdk.DragAction.flags_move;
    }

    fn paneDropLeave(_: *gtk.DropTarget, context: *PaneButtonContext) callconv(.c) void {
        if (context.button) |button| clearDropHighlight(button.as(gtk.Widget));
    }

    fn paneDroppedOnPane(_: *gtk.DropTarget, value: *gobject.Value, x: f64, y: f64, context: *PaneButtonContext) callconv(.c) c_int {
        const widget = (context.button orelse return 0).as(gtk.Widget);
        clearDropHighlight(widget);
        const edge = pane_interaction.dropEdge(x, y, @floatFromInt(widget.getWidth()), @floatFromInt(widget.getHeight())) orelse return 0;
        const drop = context.controller.acceptedPaneDrop(value, context.tab_id, context.pane_id, edge.placement()) orelse return 0;
        return @intFromBool(context.controller.queuePaneMove(drop));
    }

    fn tabDropPointIsPane(context: *TabButtonContext, x: f64, y: f64) bool {
        const card = context.card orelse return true;
        var picked = card.pick(x, y, .{});
        while (picked) |widget| {
            if (widget.hasCssClass("polar-station-pane-action") != 0) return true;
            if (widget == card) break;
            picked = widget.getParent();
        }
        return false;
    }

    fn tabDropMotion(target: *gtk.DropTarget, x: f64, y: f64, context: *TabButtonContext) callconv(.c) gdk.DragAction {
        const card = context.card orelse return .{};
        clearDropHighlight(card);
        if (acceptsTabDrop(context, target.getValue())) {
            card.addCssClass(if (y < @as(f64, @floatFromInt(if (card.getFirstChild()) |header| header.getHeight() else layout_policy.tab_header_height)) / 2) "pane-drop-up" else "pane-drop-down");
            return gdk.DragAction.flags_move;
        }
        if (tabDropPointIsPane(context, x, y)) return .{};
        _ = context.controller.acceptedPaneDrop(target.getValue(), context.tab_id, null, .append) orelse return .{};
        card.addCssClass("pane-drop-append");
        return gdk.DragAction.flags_move;
    }

    fn tabDropLeave(_: *gtk.DropTarget, context: *TabButtonContext) callconv(.c) void {
        if (context.card) |card| clearDropHighlight(card);
    }

    fn paneDroppedOnTab(
        _: *gtk.DropTarget,
        value: *gobject.Value,
        x: f64,
        y: f64,
        context: *TabButtonContext,
    ) callconv(.c) c_int {
        if (context.card) |card| clearDropHighlight(card);
        if (acceptsTabDrop(context, value)) {
            const after = if (context.card) |card| y >= @as(f64, @floatFromInt(if (card.getFirstChild()) |header| header.getHeight() else layout_policy.tab_header_height)) / 2 else false;
            const insertion = context.tab_index + @intFromBool(after);
            context.controller.pending_tab_move_index = insertion - @intFromBool(context.controller.active_tab_drag_index < insertion);
            return 1;
        }
        if (tabDropPointIsPane(context, x, y)) return 0;
        const drop = context.controller.acceptedPaneDrop(value, context.tab_id, null, .append) orelse return 0;
        return @intFromBool(context.controller.queuePaneMove(drop));
    }

    fn tabMoveEarlierClicked(
        _: *gtk.Button,
        context: *TabButtonContext,
    ) callconv(.c) void {
        if (context.tab_index == 0) return;
        dispatchTabMove(context, context.tab_index - 1);
    }

    fn tabMoveLaterClicked(
        _: *gtk.Button,
        context: *TabButtonContext,
    ) callconv(.c) void {
        if (context.tab_index + 1 >= context.tab_count) return;
        dispatchTabMove(context, context.tab_index + 1);
    }

    fn dispatchTabMove(context: *TabButtonContext, to_index: usize) void {
        if (context.move_submitted) return;
        const controller = context.controller;
        const allocator = context.allocator;
        const tab_id = allocator.dupe(u8, context.tab_id) catch return;
        defer allocator.free(tab_id);
        const move_popover = context.move_popover;
        const actions_popover = context.actions_popover;
        if (move_popover) |popover| _ = popover.ref();
        defer if (move_popover) |popover| popover.unref();
        if (actions_popover) |popover| _ = popover.ref();
        defer if (actions_popover) |popover| popover.unref();
        context.move_submitted = true;
        // Dismissal and native dispatch can retire the card context.
        if (move_popover) |popover| popover.popdown();
        if (actions_popover) |popover| popover.popdown();
        controller.dispatch(.{ .reorder_tab = .{
            .tab_id = tab_id,
            .to_index = to_index,
        } });
    }

    fn queuePaneAction(
        self: *Controller,
        kind: PendingPaneActionKind,
        pane_id: []const u8,
    ) void {
        if (self.pending_pane_action) |pending| {
            switch (pending) {
                .select => |pending_id| {
                    if (kind == .activate and
                        std.mem.eql(u8, pending_id, pane_id))
                    {
                        self.allocator.free(pending_id);
                        const owned = self.allocator.dupe(u8, pane_id) catch {
                            self.pending_pane_action = null;
                            return;
                        };
                        self.pending_pane_action = .{
                            .select_then_activate = owned,
                        };
                        return;
                    }
                    self.allocator.free(pending_id);
                },
                .activate, .select_then_activate, .remove => |pending_id| {
                    self.allocator.free(pending_id);
                },
            }
            self.pending_pane_action = null;
        }
        const owned = self.allocator.dupe(u8, pane_id) catch return;
        self.pending_pane_action = switch (kind) {
            .select => .{ .select = owned },
            .activate => .{ .activate = owned },
            .remove => .{ .remove = owned },
        };
        if (self.pending_pane_action_source == null) {
            self.pending_pane_action_source = glib.idleAdd(
                paneActionIdle,
                self,
            );
        }
    }

    fn paneActionIdle(ud: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(ud orelse return 0));
        self.pending_pane_action_source = null;
        const pending = self.pending_pane_action orelse return 0;
        self.pending_pane_action = null;
        switch (pending) {
            .select => |pane_id| {
                defer self.allocator.free(pane_id);
                self.dispatch(.{ .select_pane = .{ .pane_id = pane_id } });
            },
            .activate => |pane_id| {
                defer self.allocator.free(pane_id);
                self.dispatch(.{ .activate_pane = .{ .pane_id = pane_id } });
            },
            .select_then_activate => |pane_id| {
                defer self.allocator.free(pane_id);
                self.dispatch(.{ .select_pane = .{ .pane_id = pane_id } });
                self.dispatch(.{ .activate_pane = .{ .pane_id = pane_id } });
            },
            .remove => |pane_id| {
                defer self.allocator.free(pane_id);
                if (self.host_alive) self.dispatch(.{ .remove_pane = .{ .pane_id = pane_id } });
            },
        }
        return 0;
    }

    fn clearPendingPaneAction(self: *Controller) void {
        if (self.pending_pane_action_source) |source| {
            _ = glib.Source.remove(source);
            self.pending_pane_action_source = null;
        }
        if (self.pending_pane_action) |pending| {
            switch (pending) {
                .select, .activate, .select_then_activate, .remove => |pane_id| {
                    self.allocator.free(pane_id);
                },
            }
            self.pending_pane_action = null;
        }
    }

    fn schedulePaneSummary(self: *Controller, pane_id: []const u8) void {
        self.cancelPendingPaneSummary();
        self.pending_pane_summary_id = self.allocator.dupe(u8, pane_id) catch null;
        if (self.pending_pane_summary_id == null) return;
        self.pending_pane_summary_source = glib.timeoutAdd(
            pane_interaction.double_click_interval_us / 1000,
            paneSummaryTimer,
            self,
        );
    }

    fn paneSummaryTimer(ud: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(ud orelse return 0));
        self.pending_pane_summary_source = null;
        const pane_id = self.pending_pane_summary_id orelse return 0;
        self.pending_pane_summary_id = null;
        defer self.allocator.free(pane_id);
        self.presentPaneSummaryById(pane_id);
        return 0;
    }

    fn cancelPendingPaneSummary(self: *Controller) void {
        if (self.pending_pane_summary_source) |source| {
            _ = glib.Source.remove(source);
            self.pending_pane_summary_source = null;
        }
        if (self.pending_pane_summary_id) |pane_id| {
            self.allocator.free(pane_id);
            self.pending_pane_summary_id = null;
        }
    }

    fn queuePaneMove(
        self: *Controller,
        drop: pane_interaction.PaneDrop,
    ) bool {
        const owned = drop.clone(self.allocator) catch return false;
        self.clearPendingPaneMove();
        self.pending_pane_move = owned;
        if (self.active_pane_drag == null and self.pending_pane_move_source == null) {
            self.pending_pane_move_source = glib.idleAdd(
                paneMoveIdle,
                self,
            );
        }
        log.info("Pane drop queued placement={s}", .{@tagName(drop.placement)});
        return true;
    }

    fn paneMoveIdle(ud: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(ud orelse return 0));
        self.pending_pane_move_source = null;
        if (self.active_pane_drag != null) return 0;
        const pending = self.pending_pane_move orelse return 0;
        self.pending_pane_move = null;
        defer pending.deinit(self.allocator);
        self.clearSessionLocate();
        if (self.host_alive) self.pane_drop_fn(self.action_context, self.controller_id, pending);
        return 0;
    }

    fn clearPendingPaneMove(self: *Controller) void {
        if (self.pending_pane_move_source) |source| {
            _ = glib.Source.remove(source);
            self.pending_pane_move_source = null;
        }
        if (self.pending_pane_move) |pending| {
            pending.deinit(self.allocator);
            self.pending_pane_move = null;
        }
    }

    pub fn reportPaneDropError(self: *Controller, err: anyerror) void {
        self.window_title.setSubtitle(switch (err) {
            error.TabFull => "Cannot move Pane: destination Tab is full",
            error.UnknownPane, error.UnknownTab, error.WorkspaceUnavailable => "Cannot move Pane: drop target is no longer available",
            else => "Could not save the Pane move; see application log",
        });
    }

    fn queueTabSelection(self: *Controller, tab_id: []const u8) void {
        if (self.pending_tab_selection_id) |pending| {
            self.allocator.free(pending);
        }
        self.pending_tab_selection_id = self.allocator.dupe(u8, tab_id) catch null;
        if (self.pending_tab_selection_id == null or
            self.pending_tab_selection_source != null) return;
        self.pending_tab_selection_source = glib.idleAdd(
            tabSelectionIdle,
            self,
        );
    }

    fn tabSelectionIdle(ud: ?*anyopaque) callconv(.c) c_int {
        const self: *Controller = @ptrCast(@alignCast(ud orelse return 0));
        self.pending_tab_selection_source = null;
        const tab_id = self.pending_tab_selection_id orelse return 0;
        self.pending_tab_selection_id = null;
        defer self.allocator.free(tab_id);
        self.dispatch(.{ .select_tab = .{ .tab_id = tab_id } });
        return 0;
    }

    fn clearPendingTabSelection(self: *Controller) void {
        if (self.pending_tab_selection_source) |source| {
            _ = glib.Source.remove(source);
            self.pending_tab_selection_source = null;
        }
        if (self.pending_tab_selection_id) |tab_id| {
            self.allocator.free(tab_id);
            self.pending_tab_selection_id = null;
        }
    }

    fn findPaneButton(self: *const Controller, pane_id: []const u8) ?*gtk.Button {
        for (self.pane_buttons.items) |entry| {
            if (std.mem.eql(u8, entry.pane_id, pane_id)) return entry.button;
        }
        return null;
    }

    pub fn prepareTerminalFocus(self: *Controller, preserve_pending_summary: bool) void {
        if (!preserve_pending_summary) self.cancelPendingPaneSummary();
        self.closePaneSummaryPopover();
    }

    fn closePaneSummaryPopover(self: *Controller) void {
        const popover = self.pane_summary_popover orelse return;
        self.pane_summary_popover = null;
        popover.popdown();
        popover.setChild(null);
        popover.as(gtk.Widget).unparent();
    }

    fn visibilityClicked(_: *gtk.Button, context: *PaneButtonContext) callconv(.c) void {
        context.controller.dispatch(.{ .set_pane_hidden = .{
            .tab_id = context.tab_id, .pane_id = context.pane_id, .hidden = context.hide,
        } });
    }

    fn paneClicked(
        _: *gtk.Button,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        const controller = context.controller;
        if (controller.suppress_pane_click or controller.active_pane_drag != null) return;
        const now_us = @as(i64, @intCast(std.Io.Timestamp.now(global.io(), .real).toMicroseconds()));
        const is_double = pane_interaction.isDoubleClick(
            if (controller.last_pane_click_id) |value| value else null,
            controller.last_pane_click_at_us,
            context.pane_id,
            now_us,
        );
        if (controller.last_pane_click_id) |value| {
            controller.allocator.free(value);
            controller.last_pane_click_id = null;
        }
        if (is_double) {
            controller.last_pane_click_at_us = 0;
            controller.cancelPendingPaneSummary();
            controller.queuePaneAction(.activate, context.pane_id);
            return;
        }
        controller.last_pane_click_id = controller.allocator.dupe(
            u8,
            context.pane_id,
        ) catch null;
        controller.last_pane_click_at_us = now_us;
        controller.queuePaneAction(.select, context.pane_id);
        controller.schedulePaneSummary(context.pane_id);
    }

    fn presentPaneSummaryById(
        self: *Controller,
        pane_id: []const u8,
    ) void {
        const anchor = if (self.findPaneButton(pane_id)) |button| button.as(gtk.Widget) else self.mode_button.as(gtk.Widget);
        const executor = self.native_executor orelse return;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const map = (executor.nativeWorkspaceMap(arena.allocator(), &self.map_rows, self.model) catch return) orelse return;
        var pane: ?control.Pane = null;
        for (map.tabs) |tab| for (tab.panes) |candidate| {
            if (std.mem.eql(u8, candidate.id, pane_id)) {
                pane = candidate;
                break;
            }
        };
        const value = pane orelse return;
        self.closePaneSummaryPopover();
        const popover = gtk.Popover.new();
        const box = menuBox();
        const title = ownedLabel(self.allocator, value.session_name, "heading") catch return;
        box.append(title.as(gtk.Widget));
        const source = ownedLabel(
            self.allocator,
            switch (value.target_kind) {
                .local => "Local",
                .ssh => "SSH",
                .wsl => "WSL",
            },
            "caption",
        ) catch return;
        source.as(gtk.Widget).addCssClass("dim-label");
        box.append(source.as(gtk.Widget));
        if (value.attention.summary_sections.len == 0) {
            const empty = label("No summary is available yet.", "caption");
            empty.as(gtk.Widget).addCssClass("dim-label");
            box.append(empty.as(gtk.Widget));
        } else {
            for (value.attention.summary_sections) |section| {
                const line = ownedLabel(self.allocator, section, "body") catch continue;
                line.setWrap(1);
                line.setXalign(0);
                box.append(line.as(gtk.Widget));
            }
        }
        popover.setChild(box.as(gtk.Widget));
        popover.as(gtk.Widget).setParent(anchor);
        self.pane_summary_popover = popover;
        popover.popup();
        if (value.attention.summary_revision > 0) {
            self.dispatch(.{ .mark_attention_notification_handled = .{
                .pane_id = value.id,
                .summary_revision = value.attention.summary_revision,
            } });
        }
    }

    fn paneRemoveClicked(
        _: *gtk.Button,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        const controller = context.controller;
        const allocator = context.allocator;
        const pane_id = allocator.dupe(u8, context.pane_id) catch return;
        defer allocator.free(pane_id);
        const popover = context.context_menu orelse return;
        _ = popover.ref();
        defer popover.unref();
        // Dismissal can retire the card context. Structural removal must also
        // wait until GTK has returned from this menu's activation callback.
        controller.cancelPendingPaneSummary();
        popover.popdown();
        controller.queuePaneAction(.remove, pane_id);
    }

    fn paneRestartClicked(_: *gtk.Button, context: *PaneButtonContext) callconv(.c) void {
        const controller = context.controller;
        const identity = controller.paneRestartIdentity(context.pane_id) orelse return;
        const target = controller.allocator.dupe(u8, identity.execution_target_id) catch return;
        defer controller.allocator.free(target);
        const session = controller.allocator.dupe(u8, identity.tmux_session_id) catch return;
        defer controller.allocator.free(session);
        const popover = context.context_menu orelse return;
        _ = popover.ref();
        defer popover.unref();
        popover.popdown();
        controller.presentCodexRestart(.{ .execution_target_id = target, .tmux_session_id = session });
    }

    fn paneContextMenuClicked(
        gesture: *gtk.GestureClick,
        _: c_int,
        x: f64,
        y: f64,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        if (gesture.as(gtk.GestureSingle).getCurrentButton() != 3) return;
        const controller = context.controller;
        const popover = context.context_menu orelse return;
        _ = popover.ref();
        defer popover.unref();
        if (context.restart_button) |restart| {
            restart.as(gtk.Widget).setVisible(@intFromBool(controller.paneRestartIdentity(context.pane_id) != null));
        }
        // The click summary and this menu share the same parent. Retire the
        // summary before mapping another grabbing popup on that parent.
        controller.prepareTerminalFocus(false);
        const rect: gdk.Rectangle = .{
            .f_x = @intFromFloat(x),
            .f_y = @intFromFloat(y),
            .f_width = 1,
            .f_height = 1,
        };
        popover.setPointingTo(&rect);
        popover.popup();
    }

    fn panePointerEntered(
        _: *gtk.EventControllerMotion,
        _: f64,
        _: f64,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        context.hovered = true;
        context.updateRemoveVisibility();
    }

    fn panePointerLeft(
        _: *gtk.EventControllerMotion,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        context.hovered = false;
        context.updateRemoveVisibility();
    }

    fn paneFocusEntered(
        _: *gtk.EventControllerFocus,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        context.focused = true;
        context.updateRemoveVisibility();
        context.controller.resetLayoutHorizontalPosition();
    }

    fn paneFocusLeft(
        _: *gtk.EventControllerFocus,
        context: *PaneButtonContext,
    ) callconv(.c) void {
        context.focused = false;
        context.updateRemoveVisibility();
    }

    fn tabRenameClicked(
        _: *gtk.Button,
        context: *TabButtonContext,
    ) callconv(.c) void {
        const controller = context.controller;
        const allocator = context.allocator;
        const tab_id = allocator.dupe(u8, context.tab_id) catch return;
        defer allocator.free(tab_id);
        const executor = controller.native_executor orelse return;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
        const tab = snapshot.tab(tab_id) orelse return;
        const title = allocator.dupe(u8, tab.title) catch return;
        defer allocator.free(title);
        const actions_popover = context.actions_popover orelse return;
        _ = actions_popover.ref();
        defer actions_popover.unref();
        // Closing can synchronously retire this card. Nothing below borrows it.
        actions_popover.popdown();
        controller.presentRenameEditor(.{ .tab = tab_id }, "Rename Tab", "Tab title", title) catch {};
    }

    fn tabDeleteCancelClicked(
        _: *gtk.Button,
        context: *TabButtonContext,
    ) callconv(.c) void {
        context.delete_popover.?.popdown();
    }

    fn tabDeleteSubmitClicked(
        button: *gtk.Button,
        context: *TabButtonContext,
    ) callconv(.c) void {
        if (context.delete_submitted) return;
        const confirmation_id =
            context.delete_confirmation_id orelse return;
        const controller = context.controller;
        const allocator = context.allocator;
        const tab_id = allocator.dupe(u8, context.tab_id) catch return;
        defer allocator.free(tab_id);
        const owned_confirmation_id = allocator.dupe(u8, confirmation_id) catch return;
        defer allocator.free(owned_confirmation_id);
        const delete_popover = context.delete_popover orelse return;
        const actions_popover = context.actions_popover orelse return;
        // Closing a popover can emit signals; native dispatch can synchronously
        // rebuild the card and free its callback context. Retain the widgets
        // and own the payload before either operation, then never use context.
        _ = delete_popover.ref();
        defer delete_popover.unref();
        _ = actions_popover.ref();
        defer actions_popover.unref();
        context.delete_submitted = true;
        button.as(gtk.Widget).setSensitive(0);
        delete_popover.popdown();
        actions_popover.popdown();
        controller.dispatch(.{ .delete_tab = .{
            .tab_id = tab_id,
            .confirmation_id = owned_confirmation_id,
        } });
    }

    fn sessionAssignmentKeyPressed(
        _: *gtk.EventControllerKey,
        keyval: c_uint,
        _: c_uint,
        mods: gdk.ModifierType,
        context: *SessionButtonContext,
    ) callconv(.c) c_int {
        if (keyval == gdk.KEY_Menu or (keyval == gdk.KEY_F10 and mods.shift_mask)) {
            if (context.context_menu) |popover| popover.popup();
            return 1;
        }
        if (keyval != gdk.KEY_Return and
            keyval != gdk.KEY_KP_Enter and
            keyval != gdk.KEY_space) return 0;
        return @intFromBool(dispatchNativeSessionAssignment(context));
    }

    fn dispatchNativeSessionAssignment(
        context: *SessionButtonContext,
    ) bool {
        const assignment = context.controller.nativeSessionAssignment(
            context.execution_target_id,
            context.tmux_session_id,
        ) orelse {
            context.controller.dispatch(.{ .toggle_session_assignment = .{
                .execution_target_id = context.execution_target_id,
                .tmux_session_id = context.tmux_session_id,
            } });
            return true;
        };
        switch (assignment) {
            .available => |target| {
                context.controller.clearSessionLocate();
                context.controller.dispatch(.{ .toggle_session_assignment = .{
                    .tab_id = target.tab_id,
                    .execution_target_id = context.execution_target_id,
                    .tmux_session_id = context.tmux_session_id,
                } });
                return true;
            },
            .assigned_here => |target| {
                const controller = context.controller;
                const allocator = controller.allocator;
                const pane_id = allocator.dupe(u8, target.pane_id) catch return false;
                defer allocator.free(pane_id);
                // Dispatch rebuilds the Sessions list and may free context.
                controller.dispatch(.{ .remove_pane = .{ .pane_id = pane_id } });
                return true;
            },
            .assigned_elsewhere => {
                const tab_id = context.controller.nativeSelectedTabID() orelse return false;
                context.controller.dispatch(.{ .toggle_session_assignment = .{
                    .tab_id = tab_id,
                    .execution_target_id = context.execution_target_id,
                    .tmux_session_id = context.tmux_session_id,
                } });
                return true;
            },
            .tab_full, .no_managed_tab => return false,
        }
    }

    fn sessionRemoveViewClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        const controller = context.controller;
        const assignment = controller.nativeSessionAssignment(context.execution_target_id, context.tmux_session_id) orelse return;
        if (assignment != .assigned_here) return;
        // Closing the popover and reconciling native selection may retire borrowed rows.
        const pane_id = controller.allocator.dupe(u8, assignment.assigned_here.pane_id) catch return;
        defer controller.allocator.free(pane_id);
        if (context.context_menu) |menu| menu.popdown();
        controller.dispatch(.{ .remove_pane = .{ .pane_id = pane_id } });
    }

    fn sessionAssignmentClicked(
        _: *gtk.Button,
        context: *SessionButtonContext,
    ) callconv(.c) void {
        _ = dispatchNativeSessionAssignment(context);
    }

    fn sessionReplacementCancelClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        if (context.replacement_popover) |popover| popover.popdown();
    }

    fn sessionReplacementSubmitClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        const json = context.replacement_json orelse return;
        const parsed = std.json.parseFromSlice(control_center_intent.SessionReplacementSelection, context.allocator, json, .{}) catch return;
        defer parsed.deinit();
        // Dispatch may rebuild and free the row: close before using the context.
        if (context.replacement_popover) |popover| popover.popdown();
        if (context.context_menu) |popover| popover.popdown();
        context.controller.dispatch(.{ .use_existing_session = parsed.value });
    }

    fn sessionReplacementShowClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        const json = context.replacement_json orelse return;
        const parsed = std.json.parseFromSlice(control_center_intent.SessionReplacementSelection, context.allocator, json, .{}) catch return;
        defer parsed.deinit();
        const executor = context.controller.native_executor orelse return;
        const workspace = executor.nativeWorkspaceSnapshot() orelse return;
        if (!std.mem.eql(u8, workspace.workspace_id, parsed.value.workspace_id)) return;
        if (workspace.preferredSessionPane(parsed.value.replacement.execution_target_id, parsed.value.replacement.tmux_session_id)) |pane| {
            if (context.context_menu) |popover| popover.popdown();
            @import("main.zig").activateSessionLocation(parsed.value.workspace_id, pane.id, context.controller) catch return;
        }
    }

    fn sessionRenameClicked(
        _: *gtk.Button,
        context: *SessionButtonContext,
    ) callconv(.c) void {
        const controller = context.controller;
        if (controller.session_end) |window| if (window.pending) {
            window.native.as(gtk.Window).present();
            return;
        };
        const projection = controller.model.projection() orelse return;
        for (projection.sessions.rows) |row| {
            if (!std.mem.eql(u8, row.identity.execution_target_id, context.execution_target_id) or
                !std.mem.eql(u8, row.identity.tmux_session_id, context.tmux_session_id)) continue;
            const allocator = controller.allocator;
            const target = (RenameTarget{ .session = row.identity }).clone(allocator) catch return;
            defer target.deinit(allocator);
            const name = allocator.dupe(u8, row.display_name) catch return;
            defer allocator.free(name);
            const context_menu = context.context_menu orelse return;
            _ = context_menu.ref();
            defer context_menu.unref();
            // The Session row can be replaced as soon as its menu closes.
            context_menu.popdown();
            controller.presentRenameEditor(target, "Rename Session", "Session name", name) catch {};
            return;
        }
    }

    fn sessionKillClicked(_: *gtk.Button, context: *SessionButtonContext) callconv(.c) void {
        const controller = context.controller;
        if (controller.session_end) |window| if (window.pending) {
            window.native.as(gtk.Window).present();
            return;
        };
        const projection = controller.model.projection() orelse return;
        for (projection.sessions.rows) |row| {
            if (!std.mem.eql(u8, row.identity.execution_target_id, context.execution_target_id) or
                !std.mem.eql(u8, row.identity.tmux_session_id, context.tmux_session_id)) continue;
            const confirmation = row.kill_action.confirmation orelse return;
            if (!row.kill_action.enabled) return;
            if (controller.session_end == null) {
                controller.session_end = session_end_window.Window.create(controller.allocator, controller.app, controller.host_window.as(gtk.Window), controller, sessionEndSubmit, sessionEndReview, sessionEndClose) catch return;
            }
            // Copy the complete draft before closing a menu can retire its row.
            controller.session_end.?.present(.{
                .execution_target_id = row.identity.execution_target_id,
                .tmux_session_id = row.identity.tmux_session_id,
                .confirmation_id = confirmation.id,
            }, confirmation.message) catch return;
            const window = controller.session_end.?;
            window.submit.as(gtk.Widget).setSensitive(0);
            window.status.setLabel("Checking the original Session…");
            if (context.context_menu) |popover| popover.popdown();
            sessionEndReview(controller, window.request.?.value);
            return;
        }
    }

    fn sessionEndReview(data: ?*anyopaque, request: session_end_window.Request) void {
        const self: *Controller = @ptrCast(@alignCast(data orelse return));
        self.endInput(.{ .type = "open_end", .request = .{
            .type = if (request.thread_id != null) "preview_end_agent" else "preview_end",
            .execution_target_id = request.execution_target_id,
            .tmux_session_id = if (request.thread_id == null) request.tmux_session_id else null,
            .owner_host_id = request.owner_host_id, .endpoint_id = request.endpoint_id, .thread_id = request.thread_id,
        } });
    }
    fn sessionEndClose(data: ?*anyopaque) void {
        const self: *Controller = @ptrCast(@alignCast(data orelse return));
        self.endInput(.{ .type = "close" });
    }
    fn sessionEndSubmit(data: ?*anyopaque, _: session_end_window.Request) void {
        const self: *Controller = @ptrCast(@alignCast(data orelse return));
        self.endInput(.{ .type = "submit" });
    }
    pub fn sessionEndResult(self: *Controller, token: u64, failure: ?[]const u8) void {
        self.endInput(.{ .type = "submitted", .token = token, .@"error" = failure, .completed = @as([]const []const u8, &.{}) });
    }
    fn endInput(self: *Controller, input: anytype) void {
        var output = self.end_engine.dispatch(self.allocator, input) catch return;
        defer output.deinit();
        if (self.session_end) |window| window.apply(output.value.view);
        for (output.value.effects) |effect| {
            if ((std.mem.eql(u8, effect.type, "read") or std.mem.eql(u8, effect.type, "save_preference"))) {
                self.dispatch(.{ .session_editor = .{ .generation = effect.token, .request = effect.request orelse continue, .ending = true } });
            } else if (std.mem.eql(u8, effect.type, "cancel")) {
                self.dispatch(.{ .cancel_session_editor = .{ .token = effect.token, .ending = true } });
            } else if (std.mem.eql(u8, effect.type, "submit")) {
                self.end_submission = effect.token;
                const operation = effect.operation orelse continue;
                const kind = (operation.object.get("intent") orelse continue).string;
                inline for (.{ .kill_session, .end_agent_session }) |tag| {
                    if (std.mem.eql(u8, kind, @tagName(tag))) {
                        const value = std.json.parseFromValue(@FieldType(Action, @tagName(tag)), self.allocator, operation, .{ .ignore_unknown_fields = true }) catch return;
                        defer value.deinit();
                        self.dispatch(@unionInit(Action, @tagName(tag), value.value));
                    }
                }
            }
        }
    }

    fn addTabClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        if (!projection.header.add_tab.enabled) return;
        const title = std.fmt.allocPrint(
            self.allocator,
            "Tab {d}",
            .{
                if (self.native_executor) |executor|
                    executor.nativeTabCount() + 1
                else
                    1,
            },
        ) catch return;
        defer self.allocator.free(title);
        self.dispatch(.{ .add_tab = .{ .title = title } });
    }

    fn renameWorkspaceClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        self.presentRenameWorkspaceEditor();
    }

    fn sshTargetClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        self.openSettings(.{ .page = "setup", .remote = true });
    }

    fn sshTargetChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.edit(self.allocator, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetRouteToggled(button: *gtk.ToggleButton, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.setRouteEnabled(button.getActive() != 0);
        self.refreshSshTargetRouteFields();
    }

    fn sshTargetLanAddressChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .lan_address, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetLanPortChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .lan_port, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetWanHostChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .wan_host, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetWanPortChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .wan_port, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetDohPrimaryChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .doh_primary, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetDohSecondaryChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        if (self.ssh_target_syncing) return;
        self.ssh_target_draft.editRouteField(self.allocator, .doh_secondary, std.mem.span(entry.getText())) catch return;
    }

    fn sshTargetCancelClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        self.ssh_target_window.?.as(gtk.Widget).setVisible(0);
    }

    fn sshTargetSaveClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        const entry = self.ssh_target_entry orelse return;
        if (!self.sshTargetRecovery().can_submit) {
            self.refreshSshTargetRecovery();
            return;
        }
        const destination = std.mem.trim(
            u8,
            std.mem.span(entry.as(gtk.Editable).getText()),
            " \t\r\n",
        );
        if (destination.len == 0) return;
        self.ssh_target_draft.edit(self.allocator, destination) catch return;
        self.ssh_target_draft.submit(self.allocator) catch return;
        const route_profile = self.ssh_target_draft.routeProfile();
        self.ssh_target_error.?.as(gtk.Widget).setVisible(0);
        self.ssh_target_save.?.as(gtk.Widget).setSensitive(0);
        self.dispatch(.{ .set_workspace_ssh_target = .{
            .target_id = self.ssh_target_draft.target_id.?,
            .target_revision = self.ssh_target_draft.target_revision,
            .destination = destination,
            .route_profile = route_profile,
        } });
    }

    fn clearRenameTarget(self: *Controller) void {
        if (self.rename_target) |target| target.deinit(self.allocator);
        self.rename_target = null;
    }

    fn cancelRenameEditor(self: *Controller) void {
        if (self.rename_pending) return;
        if (self.rename_window) |window| window.as(gtk.Widget).setVisible(0);
        self.clearRenameTarget();
    }

    fn renameCancelClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.cancelRenameEditor();
    }

    fn renameKeyPressed(
        _: *gtk.EventControllerKey,
        keyval: c_uint,
        _: c_uint,
        _: gdk.ModifierType,
        self: *Controller,
    ) callconv(.c) c_int {
        if (keyval != gdk.KEY_Escape) return 0;
        self.cancelRenameEditor();
        return 1;
    }

    fn renameCloseRequested(_: *gtk.Window, self: *Controller) callconv(.c) c_int {
        self.cancelRenameEditor();
        return 1;
    }

    fn renameChanged(entry: *gtk.Editable, self: *Controller) callconv(.c) void {
        const name = std.mem.trim(u8, std.mem.span(entry.getText()), " \t\r\n");
        if (self.rename_submit) |submit| submit.as(gtk.Widget).setSensitive(
            @intFromBool(self.rename_target != null and !self.rename_pending and name.len > 0),
        );
    }

    fn renameSubmitClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.rename_pending) return;
        const target = self.rename_target orelse return;
        const entry = self.rename_entry orelse return;
        const name = std.mem.trim(u8, std.mem.span(entry.as(gtk.Editable).getText()), " \t\r\n");
        if (name.len == 0) return;
        const owned_name = self.allocator.dupe(u8, name) catch return;
        defer self.allocator.free(owned_name);
        // A synchronous accepted callback can clear the editor's target.
        const owned_target = target.clone(self.allocator) catch return;
        defer owned_target.deinit(self.allocator);
        self.rename_pending = true;
        self.rename_submit.?.as(gtk.Widget).setSensitive(0);
        self.rename_entry.?.as(gtk.Widget).setSensitive(0);
        self.rename_cancel.?.as(gtk.Widget).setSensitive(0);
        self.rename_error.?.as(gtk.Widget).setVisible(0);
        self.dispatch(switch (owned_target) {
            .agent => |agent| .{ .rename_agent_session = .{ .owner_host_id = agent.owner_host_id, .endpoint_id = agent.endpoint_id, .thread_id = agent.thread_id, .name = owned_name } },
            .tab => |tab_id| .{ .rename_tab = .{ .tab_id = tab_id, .title = owned_name } },
            .workspace => .{ .rename_workspace = .{ .name = owned_name } },
            .session => |identity| .{ .rename_session = .{
                .execution_target_id = identity.execution_target_id,
                .tmux_session_id = identity.tmux_session_id,
                .name = owned_name,
            } },
        });
    }

    pub fn renameAccepted(self: *Controller) void {
        if (!self.rename_pending) return;
        self.rename_pending = false;
        if (self.rename_window) |window| window.as(gtk.Widget).setVisible(0);
        self.clearRenameTarget();
    }

    pub fn renameRejected(self: *Controller, message: ?[]const u8) void {
        if (!self.rename_pending) return;
        self.rename_pending = false;
        setLabel(self.allocator, self.rename_error.?, message orelse self.model.last_error orelse "Rename could not be saved") catch {};
        self.rename_error.?.as(gtk.Widget).setVisible(1);
        self.rename_entry.?.as(gtk.Widget).setSensitive(1);
        self.rename_cancel.?.as(gtk.Widget).setSensitive(1);
        renameChanged(self.rename_entry.?.as(gtk.Editable), self);
        _ = self.rename_entry.?.as(gtk.Widget).grabFocus();
    }

    fn newLocalShellClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        const source = if (self.native_executor) |executor| source: {
            const target = executor.quickCreateTarget(self.host_window) catch break :source null;
            break :source target.source;
        } else null;
        self.presentSessionCreateEditor(.local_shell, if (source) |value| value.execution_target_id else projection.sessions.local_execution_target_id);
    }

    fn newLocalCommandClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        self.presentSessionCreateEditor(
            .local_command,
            projection.sessions.local_execution_target_id,
        );
    }

    fn newRemoteSessionClicked(
        _: *gtk.Button,
        context: *SessionCreateTargetContext,
    ) callconv(.c) void {
        context.controller.presentSessionCreateEditor(
            .remote,
            context.target_id,
        );
    }

    pub fn sessionCreateCancelClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        if (self.session_create_pending) return;
        if (self.editor.forking) {
            self.editorInput(.{ .type = "cancel_fork" });
            return;
        }
        self.closeSharedEditor();
        session_editor_window.saveSize(self);
        self.session_create_window.?.as(gtk.Widget).setVisible(0);
    }

    pub fn sessionCreateSubmitClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        self.submitSessionCreate();
    }

    fn submitSessionCreate(self: *Controller) void {
        self.syncSharedEditor();
        self.editorInput(.{ .type = "submit" });
    }

    pub fn sessionCreateAccepted(self: *Controller) void {
        if (self.creation_request_id) |old| self.allocator.free(old);
        if (self.creation_request_intent) |old| self.allocator.free(old);
        self.creation_request_id = null;
        self.creation_request_intent = null;
        self.editorInput(.{ .type = "submitted", .token = self.editor_submission, .@"error" = @as(?[]const u8, null), .completed = @as([]const []const u8, &.{}) });
        self.closeSharedEditor();
        session_editor_window.saveSize(self);
        if (self.session_create_window) |window| window.as(gtk.Widget).setVisible(0);
    }

    pub fn sessionCreationRecovery(self: *Controller, payload: []const u8) void {
        const parsed = std.json.parseFromSlice(std.json.Value, self.allocator, payload, .{}) catch return;
        defer parsed.deinit();
        const response = parsed.value.object.get("response") orelse return;
        const result = response.object.get("result") orelse return;
        const failure = result.object.get("error") orelse return;
        const raw = failure.object.get("resume") orelse return;
        if (raw != .object) return;
        const thread = raw.object.get("thread_id") orelse return;
        if (thread != .string) return;
        if (self.session_create_window == null) return;
        self.session_create_mode.?.setSelected(1);
        setEntryText(self.allocator, self.session_create_resume_id.?, thread.string) catch {};
    }

    pub fn sessionBatchCompleted(self: *Controller, items: anytype) void {
        for (items) |item| {
            if (item.session == null) continue;
            var row_index: c_int = 0;
            while (self.session_history_rows.?.getRowAtIndex(row_index)) |row| : (row_index += 1) {
                if (std.mem.eql(u8, std.mem.span(row.as(gtk.Widget).getName()), item.thread_id)) {
                    if (row.getChild()) |content| if (content.getFirstChild()) |child| {
                        if (gobject.ext.cast(gtk.CheckButton, child)) |checkbox| checkbox.setActive(0);
                    };
                    break;
                }
            }
        }

    }

    pub fn sessionCreateRejected(self: *Controller, message: ?[]const u8) void {
        self.editorInput(.{ .type = "submitted", .token = self.editor_submission, .@"error" = message orelse self.model.last_error orelse "Creation result is unknown. Refresh Sessions before retrying.", .completed = @as([]const []const u8, &.{}) });
    }

    fn setSessionCreateEditing(self: *Controller, enabled: bool) void {
        if (self.session_create_browse) |button| button.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_editor_scroll) |scroll| scroll.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_yolo) |yolo_toggle| yolo_toggle.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_endpoint) |picker| picker.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_machine) |picker| picker.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_type) |picker| picker.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_mode_bar) |bar| bar.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_history_box) |box| box.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_mode) |picker| picker.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_local_cli) |button| button.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        inline for (.{ "session_create_name", "session_create_directory", "session_create_command", "session_create_resume_id" }) |field| {
            if (@field(self, field)) |entry| entry.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        }
        if (self.editor.command_view) |view| view.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_cancel) |button| button.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        if (self.session_create_auto_restart) |restart_toggle| restart_toggle.as(gtk.Widget).setSensitive(@intFromBool(enabled));
    }

    const EditorMeta = struct { kind: []const u8, generation: u64 };
    pub fn sessionEditorResult(self: *Controller, meta_json: []const u8, payload: []const u8) void {
        const meta = std.json.parseFromSlice(EditorMeta, self.allocator, meta_json, .{}) catch return;
        defer meta.deinit();
        // Background acknowledgements must never complete an editor operation.
        if (std.mem.eql(u8, meta.value.kind, "sessions_visible") or
            std.mem.eql(u8, meta.value.kind, "begin_ssh_startup")) return;
        const raw = std.json.parseFromSlice(std.json.Value, self.allocator, payload, .{}) catch {
            self.sessionEditorFailure(meta_json, "The Host returned an invalid editor response.", null);
            return;
        };
        defer raw.deinit();
        const response = raw.value.object.get("response") orelse return;
        const result = response.object.get("result") orelse return;
        const input = .{ .type = "complete", .token = meta.value.generation, .result = result.object.get("result") orelse std.json.Value.null, .@"error" = @as(?[]const u8, null) };
        if (std.mem.eql(u8, meta.value.kind, "connections")) {
            if (self.connections) |panel| panel.sshReply(meta.value.generation, input.result, null, null);
            return;
        }
        if (std.mem.eql(u8, meta.value.kind, "shared_end")) self.endInput(input) else self.editorInput(input);
    }

    pub fn sessionEditorFailure(self: *Controller, meta_json: []const u8, message: []const u8, code: ?[]const u8) void {
        const meta = std.json.parseFromSlice(EditorMeta, self.allocator, meta_json, .{}) catch return;
        defer meta.deinit();
        // Background acknowledgements must never complete an editor operation.
        if (std.mem.eql(u8, meta.value.kind, "sessions_visible") or
            std.mem.eql(u8, meta.value.kind, "begin_ssh_startup")) return;
        const input = .{ .type = "complete", .token = meta.value.generation, .result = @as(?u8, null), .@"error" = message };
        if (std.mem.eql(u8, meta.value.kind, "connections")) {
            if (self.connections) |panel| panel.sshReply(meta.value.generation, .null, message, code);
            return;
        }
        if (std.mem.eql(u8, meta.value.kind, "shared_end")) self.endInput(input) else self.editorInput(input);
    }

    pub fn sessionNewModeClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.session_create_mode.?.setSelected(0);
    }
    pub fn sessionResumeModeClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.session_create_mode.?.setSelected(1);
    }
    pub fn sessionManageConnectionsClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.openSettings(.{ .page="connections",.target=self.session_create_target_id orelse "local",.section="codex" });
    }
    pub fn historyFilterChanged(_: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (self.editor_applying) return;
        const count: u8 = @as(u8, @intFromBool(self.session_history_archived.?.getActive() != 0)) + @as(u8, @intFromBool(self.session_history_subagents.?.getActive() != 0));
        self.editor.filters.?.setLabel(if (count == 0) "Filters" else if (count == 1) "Filters (1)" else "Filters (2)");
        self.requestSessionHistory(true);
    }
    pub fn historySearchChanged(_: *gtk.Editable, self: *Controller) callconv(.c) void { self.syncSharedEditor(); }
    pub fn prepareToolsClicked(button: *gtk.Button,self:*Controller) callconv(.c) void {
        const section = std.mem.span(button.as(gtk.Widget).getName());
        for ([_][]const u8{"tmux", "codex", "claude"}) |id| {
            if (!std.mem.eql(u8, section, id)) continue;
            const target = self.session_create_target_id orelse "local";
            self.editor_behind_diagnostics = true;
            if (self.session_create_window) |window| window.as(gtk.Widget).setVisible(0);
            self.openSettings(.{ .page = "setup", .remote = !std.mem.eql(u8, target, "local"), .target = target, .section = id });
            return;
        }
        self.editorInput(.{.type="prepare_tools"});
    }
    pub fn editorBecameActive(_: *gobject.Object,_:*gobject.ParamSpec,self:*Controller) callconv(.c) void {
        if(self.session_create_window) |w| if(w.as(gtk.Window).isActive()!=0) self.editorInput(.{.type="returned_from_tools"});
    }
    pub fn startLocalCodexClicked(_: *gtk.Button,self:*Controller) callconv(.c) void {self.editorInput(.{.type="app_server_action"});}
    pub fn historyMoreClicked(_: *gtk.Button, self: *Controller) callconv(.c) void { self.editorInput(.{ .type = "retry_history" }); }
    pub fn historyUpgradeClicked(_: *gtk.Button, self: *Controller) callconv(.c) void { self.editorInput(.{ .type = "upgrade_history" }); }
    pub fn historyDetailRetryClicked(_: *gtk.Button, self: *Controller) callconv(.c) void { self.editorInput(.{ .type = "retry_detail" }); }
    pub fn historyCopyClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const identity = self.editor.detail_identity orelse return;
        if (identity.getText()[0] != 0) identity.as(gtk.Widget).getClipboard().setText(identity.getText());
    }
    pub fn historyRowSelected(_: *gtk.ListBox, row: ?*gtk.ListBoxRow, self: *Controller) callconv(.c) void {
        if (self.editor_applying) return;
        const selected = row orelse return;
        self.editorInput(.{ .type = "select", .id = std.mem.span(selected.as(gtk.Widget).getName()), .checked = @as(?bool, null) });
    }

    pub fn historyRowActivated(_: *gtk.ListBox, row: *gtk.ListBoxRow, self: *Controller) callconv(.c) void {
        self.editorInput(.{.type="activate",.id=std.mem.span(row.as(gtk.Widget).getName())});
    }
    pub fn historyViewportChanged(adjustment: *gtk.Adjustment, self: *Controller) callconv(.c) void {
        if (self.editor_applying) return;
        if (adjustment.getUpper() - adjustment.getValue() - adjustment.getPageSize() <= 160) self.editorInput(.{ .type = "more" });
    }

    pub fn historyAlreadyAssigned(self: *Controller, terminals: []const control.SessionIdentity) bool {
        const executor = self.native_executor orelse return false;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return false;
        const tab = snapshot.tab(self.session_create_tab_id orelse return false) orelse return false;
        for (terminals) |identity| {
            if (tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) != null) return true;
        }
        return false;
    }

    fn locationsLabel(self: *Controller, identities: []const control.SessionIdentity) ?[]u8 {
        const workspace = (self.native_executor orelse return null).nativeWorkspaceSnapshot() orelse return null;
        var titles: std.ArrayList(u8) = .empty;
        defer titles.deinit(self.allocator);
        for (workspace.tabs) |tab| for (identities) |identity| {
            if (tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) == null) continue;
            if (titles.items.len != 0) titles.appendSlice(self.allocator, " · ") catch return null;
            titles.appendSlice(self.allocator, tab.title) catch return null;
            break;
        };
        return if (titles.items.len != 0) titles.toOwnedSlice(self.allocator) catch null else null;
    }

    fn tabNumbers(self: *Controller) []const ?usize {
        const executor = self.native_executor orelse return &.{};
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return &.{};
        const expanded = snapshot.showsFoldedTabs();
        const stamp = rowFingerprint(.{ snapshot.workspace_id, snapshot.workspace_revision, snapshot.selected_tab_id, expanded });
        if (self.tab_numbers_stamp == stamp) {
            if (self.tab_numbers) |numbers| return numbers.value;
        }
        const numbers = @import("workspace_lifecycle.zig").tabNumbers(self.allocator, snapshot.tabs, expanded, snapshot.selectedSlot()) catch return &.{};
        if (self.tab_numbers) |old| old.deinit();
        self.tab_numbers = numbers;
        self.tab_numbers_stamp = stamp;
        return numbers.value;
    }

    fn ordinalAt(numbers: []const ?usize, index: usize) ?usize {
        return if (index < numbers.len) numbers[index] else null;
    }

    fn tabLocationTitle(allocator: std.mem.Allocator, title: []const u8, folded: bool, ordinal: ?usize) ![]u8 {
        if (ordinal) |number| return std.fmt.allocPrint(allocator, "{d} {s}", .{ number, title });
        const prefix: []const u8 = if (folded) "Folded › " else "";
        return std.fmt.allocPrint(allocator, "{s}{s}", .{ prefix, title });
    }

    pub fn appendTabLocations(self: *Controller, box: *gtk.Box, identities: []const control.SessionIdentity) void {
        if (identities.len == 0) return;
        const executor = self.native_executor orelse return;
        const snapshot = executor.nativeWorkspaceSnapshot() orelse return;
        const numbers = self.tabNumbers();
        for ([_]bool{ false, true }) |folded| {
            for (snapshot.tabs, 0..) |tab, index| {
                if (tab.folded != folded) continue;
                for (identities) |identity| {
                    if (tab.sessionPane(identity.execution_target_id, identity.tmux_session_id) == null) continue;
                    const text = if (ordinalAt(numbers, index)) |number|
                        std.fmt.allocPrint(self.allocator, "{d}", .{number}) catch return
                    else
                        tabLocationTitle(self.allocator, tab.title, folded, null) catch return;
                    defer self.allocator.free(text);
                    const badge = ownedLabel(self.allocator, text, "caption") catch return;
                    badge.setEllipsize(.end);
                    badge.as(gtk.Widget).addCssClass("polar-tab-number");
                    badge.as(gtk.Widget).addCssClass("accent");
                    badge.as(gtk.Widget).setValign(.center);
                    box.append(badge.as(gtk.Widget));
                    break;
                }
            }
        }
    }

    fn syncConversationRows(self: *Controller, projection: *const control.Projection) void {
        if (!self.editor_open or self.editor.restarting) return;
        var arena = std.heap.ArenaAllocator.init(self.allocator);
        defer arena.deinit();
        const alloc = arena.allocator();
        const rows = alloc.alloc(editor_interaction.ConversationRow, projection.agent_sessions.len) catch return;
        for (rows, projection.agent_sessions) |*row, agent| row.* = .{
            .execution_target_id = agent.execution_target_id,
            .owner_host_id = agent.owner_host_id,
            .endpoint_id = agent.endpoint_id,
            .thread_id = agent.thread_id,
            .display_name = agent.display_name,
            .terminals = agent.terminals,
        };
        const stamp = rowFingerprint(rows);
        if (self.editor.conversation_stamp == stamp) return;
        self.editor.conversation_stamp = stamp;
        self.editorInput(.{ .type = "conversation_rows", .rows = rows });
    }

    pub fn historySelectionChanged(selection_toggle: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (self.editor_applying) return;
        const row_widget = selection_toggle.as(gtk.Widget).getParent().?.getParent().?;
        self.editorInput(.{ .type = "select", .id = std.mem.span(row_widget.getName()), .checked = selection_toggle.getActive() != 0 });
    }
    pub fn historyManualChanged(_: *gtk.Editable, self: *Controller) callconv(.c) void {
        self.editor.manual_apply.?.as(gtk.Widget).setSensitive(@intFromBool(std.mem.trim(u8, std.mem.span(self.editor.manual_draft.?.as(gtk.Editable).getText()), " \t\r\n").len > 0));
    }
    pub fn historyManualApply(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.session_create_pending) return;
        const id = std.mem.trim(u8, std.mem.span(self.editor.manual_draft.?.as(gtk.Editable).getText()), " \t\r\n");
        if (id.len == 0) return;
        self.editorInput(.{ .type = "manual", .id = id });
        self.editor.manual_popover.?.popdown();
    }
    pub fn historyManualCancel(_: *gtk.Button, self: *Controller) callconv(.c) void { self.editor.manual_popover.?.popdown(); }
    pub fn historySearchActivated(_: *gtk.Entry, self: *Controller) callconv(.c) void { self.syncSharedEditor(); }
    pub fn editorOptionsChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Controller) callconv(.c) void {
        if (self.session_create_configuring) return;
        session_editor_window.resize(self, self.editor.history_mode orelse false, self.session_create_advanced.?.getExpanded() != 0);
    }
    fn closeSharedEditor(self: *Controller) void {
        if (!self.editor_open) return;
        self.editor_open = false;
        self.editor.conversation_stamp = null;
        self.editorInput(.{ .type = "close" });
    }
    fn editorRunOptions(self: *Controller) control_center_intent.CodexRunOptions {
        return .{
                .profile_name = editorOption(activeSessionChoice(self.editor.profile_picker.?)),
                .model_provider = editorOption(activeSessionChoice(self.editor.model_provider.?)),
                .model = editorOption(activeSessionChoice(self.editor.model_picker.?)),
                .reasoning_effort = editorOption(activeSessionChoice(self.editor.reasoning.?)),
                .approval_policy = editorOption(activeSessionChoice(self.editor.approvals.?)),
                .sandbox = editorOption(activeSessionChoice(self.editor.sandbox.?)),
                .context_window = if (editorOption(std.mem.span(self.editor.context_window.?.as(gtk.Editable).getText()))) |value|
                    std.fmt.parseInt(u64, value, 10) catch 0
                else
                    null,
                .tui_workspace = if (self.editor.workspace_explicit) self.editor.tui_workspace.?.getActive() != 0 else null,
                .fork = self.editor.forking,
            };
    }
    fn syncSharedEditor(self: *Controller) void {
        if (self.editor_applying or self.session_create_configuring) return;
        const window = self.session_create_window orelse return;
        if (window.as(gtk.Widget).getVisible() == 0) return;
        if (self.editor.restarting) {
            var options = self.editorRunOptions();
            options.model_provider = null;
            self.editorInput(.{ .type = "edit", .draft = editor_interaction.Draft{ .target = "", .codex_options = options } });
            return;
        }
        const kind = self.session_create_kind orelse return;
        const draft: editor_interaction.Draft = .{
            .bind_only = self.idea_binding_pane!=null,
            .target = self.session_create_target_id orelse return,
            .endpoint = self.selectedCreateEndpoint() orelse "",
            .session_type = switch (kind) { .local_shell, .remote => "shell", .local_command => "command", .codex => "codex_terminal", .codex_agent => "codex", .claude_agent => "claude" },
            .mode = if (self.session_create_mode.?.getSelected() == 1) "resume" else "new",
            .name = std.mem.span(self.session_create_name.?.as(gtk.Editable).getText()),
            .directory = std.mem.span(self.session_create_directory.?.as(gtk.Editable).getText()),
            .command = std.mem.span(self.session_create_command.?.as(gtk.Editable).getText()),
            .original_id = std.mem.span(self.session_create_resume_id.?.as(gtk.Editable).getText()),
            .auto_restart = self.session_create_auto_restart.?.getActive() != 0,
            .yolo = self.session_create_yolo.?.getActive() != 0,
            .codex_options = self.editorRunOptions(),
            .open_local_cli = self.session_create_local_cli.?.getActive() != 0,
            .search = std.mem.span(self.session_history_search.?.as(gtk.Editable).getText()),
            .archived = self.session_history_archived.?.getActive() != 0,
            .subagents = self.session_history_subagents.?.getActive() != 0,
        };
        const endpoints = self.session_create_endpoints orelse return;
        if (!self.editor_open) {
            self.editor_open = true;
            const source: ?control.SessionIdentity = if (self.native_executor) |executor| source: {
                const initiating = executor.quickCreateTarget(self.host_window) catch break :source null;
                break :source initiating.source;
            } else null;
            self.editorInput(.{ .type = "open", .draft = draft, .endpoints = endpoints.value, .source = source });
            self.editorInput(.{ .type = "show_codex_run_settings" });
            if (self.model.projection()) |projection| self.syncConversationRows(projection);
        } else {
            self.editorInput(.{ .type = "edit", .draft = draft });
        }
        if (std.mem.eql(u8, draft.mode, "resume")) {
            if (self.model.projection()) |projection| {
                var candidates: std.ArrayList(editor_interaction.Candidate) = .empty;
                defer candidates.deinit(self.allocator);
                for (projection.sessions.rows) |row| {
                    if (row.transport_status != .online) continue;
                    candidates.append(self.allocator, .{
                        .identity = row.identity,
                        .display_name = row.display_name,
                        .kind = row.session_kind,
                    }) catch return;
                }
                self.editorInput(.{ .type = "known_sessions", .sessions = candidates.items });
            }
        }
    }
    pub fn editorInput(self: *Controller, input: anytype) void {
        var output = self.editor_engine.dispatch(self.allocator, input) catch return;
        defer output.deinit();
        if (self.session_create_window != null) self.renderEditorView(output.value.view);
        for (output.value.effects) |effect| {
            if (std.mem.eql(u8,effect.type,"setup_result")) {
                @import("main.zig").toolSetupResult(self.controller_id,effect.status orelse continue);
            } else if(std.mem.eql(u8,effect.type,"launch_setup")) {
                if(self.session_create_window) |window| window.as(gtk.Widget).setVisible(0);
                @import("main.zig").launchToolSetup(.{.controller_id=self.controller_id,.token=effect.token,.kind=.editor},effect.setup orelse continue,effect.replace_setup_id);
            } else if(std.mem.eql(u8,effect.type,"focus_setup")) {
                if(self.session_create_window) |window| window.as(gtk.Widget).setVisible(0);
                @import("main.zig").focusToolSetup(self.controller_id,effect.setup_id orelse continue);
            } else if ((std.mem.eql(u8, effect.type, "read") or std.mem.eql(u8, effect.type, "save_preference") or std.mem.eql(u8, effect.type, "recover") or std.mem.eql(u8, effect.type, "upgrade_history"))) {
                self.dispatch(.{ .session_editor = .{ .generation = effect.token, .request = effect.request orelse continue, .shared = true } });
            } else if (std.mem.eql(u8, effect.type, "cancel")) {
                self.dispatch(.{ .cancel_session_editor = .{ .token = effect.token } });
            } else if (std.mem.eql(u8,effect.type,"picked")) {
                if(self.idea_binding_callback) |callback| callback(self.idea_binding_context,self.idea_binding_pane orelse continue,self.idea_binding_view orelse continue,effect.owner_host_id orelse continue,effect.endpoint_id orelse continue,effect.thread_id orelse continue,effect.title orelse "");
                self.editor_submission=effect.token;self.sessionCreateAccepted();
            } else if (std.mem.eql(u8, effect.type, "place_recovered")) {
                self.editor_submission = effect.token;
                self.dispatch(.{ .place_sessions = .{
                    .workspace_id = self.session_create_workspace_id orelse return self.sessionCreateRejected("The original Workspace is unavailable."),
                    .tab_id = self.session_create_tab_id orelse return self.sessionCreateRejected("The original Tab is unavailable."),
                    .sessions = effect.sessions, .editor_token = effect.token,
                } });
            } else if (std.mem.eql(u8, effect.type, "attach")) {
                self.editor_submission = effect.token;
                if (effect.identity) |identity| {
                    self.dispatch(.{ .place_sessions = .{
                        .workspace_id = self.session_create_workspace_id orelse return self.sessionCreateRejected("The original Workspace is unavailable."),
                        .tab_id = self.session_create_tab_id orelse return self.sessionCreateRejected("The original Tab is unavailable."),
                        .sessions = &.{identity}, .editor_token = effect.token,
                    } });
                } else self.sessionCreateRejected("No Session was selected.");
            } else if (std.mem.eql(u8, effect.type, "submit")) {
                self.editor_submission = effect.token;
                const operation = effect.operation orelse continue;
                const operation_type = (operation.object.get("intent") orelse continue).string;
                inline for (.{ .create_session, .create_codex_session, .create_agent_session, .restart_codex }) |tag| {
                    if (std.mem.eql(u8, operation_type, @tagName(tag))) {
                        const value = std.json.parseFromValue(@FieldType(Action, @tagName(tag)), self.allocator, operation, .{ .ignore_unknown_fields = true }) catch return;
                        defer value.deinit();
                        self.dispatch(@unionInit(Action, @tagName(tag), value.value));
                    }
                }
            }
        }
    }

    fn renderKnownSessions(self: *Controller, view: editor_interaction.View) void {
        const rows = self.editor.known_rows orelse return;
        const visible = std.mem.eql(u8, view.draft.mode, "resume") and (!std.mem.eql(u8, view.draft.session_type, "codex") or view.known_selection != null);
        rows.as(gtk.Widget).setVisible(@intFromBool(visible));
        if (!visible) return;
        while (rows.as(gtk.Widget).getFirstChild()) |child| rows.remove(child);
        if (view.known_sessions.len == 0) {
            const empty = gtk.Label.new("No existing Sessions on this Host");
            rows.append(empty.as(gtk.Widget));
        }
        for (view.known_sessions) |candidate| {
            const title = self.allocator.dupeSentinel(u8, candidate.display_name, 0) catch return;
            defer self.allocator.free(title);
            const button = gtk.Button.newWithLabel(title);
            const content = gtk.Box.new(.horizontal, 5);
            self.appendTabLocations(content, &.{candidate.identity});
            const row_label = session_editor_window.sessionRowLabel(self.allocator, candidate.display_name, null) catch return;
            content.append(row_label.as(gtk.Widget));
            button.setChild(content.as(gtk.Widget));
            setWidgetName(self.allocator, button.as(gtk.Widget), candidate.identity.tmux_session_id) catch return;
            if (view.known_selection) |identity| {
                if (std.mem.eql(u8, identity.tmux_session_id, candidate.identity.tmux_session_id)) button.as(gtk.Widget).addCssClass("suggested-action");
            }
            connect(button, Controller, knownSessionClicked, self);
            rows.append(button.as(gtk.Widget));
        }
    }

    fn knownSessionClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const target = self.session_create_target_id orelse return;
        self.editorInput(.{ .type = "choose_known_session", .identity = control.SessionIdentity{
            .execution_target_id = target,
            .tmux_session_id = std.mem.span(button.as(gtk.Widget).getName()),
        } });
    }
    pub fn presentEditorAfterSetup(self:*Controller) void {
        if(self.editor_open) if(self.session_create_window) |window| window.as(gtk.Window).present();
    }
    fn recoveryClicked(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const value = std.mem.span(button.as(gtk.Widget).getName());
        if (std.fmt.parseInt(usize, value, 10)) |index| {
            self.editorInput(.{ .type = "choose_recovery", .index = index });
        } else |_| {
            // An action can rebuild this popover and release its button.
            const action = self.allocator.dupe(u8, value) catch return;
            defer self.allocator.free(action);
            self.editorInput(.{ .type = action });
        }
    }
    fn recoveryAction(self: *Controller, box: *gtk.Box, title: [:0]const u8, action: []const u8, enabled: bool) void {
        const button = gtk.Button.newWithLabel(title);
        setWidgetName(self.allocator, button.as(gtk.Widget), action) catch return;
        button.as(gtk.Widget).setSensitive(@intFromBool(enabled));
        connect(button, Controller, recoveryClicked, self);
        box.append(button.as(gtk.Widget));
    }
    fn renderRecovery(self: *Controller, view: editor_interaction.View) void {
        const body = self.editor.recovery_body orelse return;
        const visible = !view.draft.bind_only and !self.editor.restarting;
        self.editor.recovery_menu.?.as(gtk.Widget).setVisible(@intFromBool(visible));
        if (!visible) return;
        while (body.as(gtk.Widget).getFirstChild()) |widget| body.remove(widget);
        const panel = view.recovery;
        const available = !panel.busy and !view.pending;
        self.recoveryAction(body, if (panel.busy) "Checking…" else "List agent terminals on this machine", "load_recovery", available);
        if (panel.message) |message| {
            const hint = self.allocator.dupeSentinel(u8, message, 0) catch return;
            defer self.allocator.free(hint);
            const status = gtk.Label.new(hint);
            status.setWrap(1);
            body.append(status.as(gtk.Widget));
        }
        const buttons = gtk.Box.new(.horizontal, 6);
        body.append(buttons.as(gtk.Widget));
        if (panel.next_cursor != null) self.recoveryAction(buttons, "Next page", "next_recovery", available and panel.selected.len == 0);
        if (panel.operation_id != null) {
            self.recoveryAction(buttons, "Check receipt", "check_recovery", available);
            if (panel.ready.len != 0) self.recoveryAction(buttons, "Add to tab", "place_recovered", available);
        } else if (panel.items.len != 0) self.recoveryAction(buttons, "Resume selected", "resume_selected", available and panel.selected.len != 0);
        for (panel.items, 0..) |item, i| {
            var selected = false;
            for (panel.selected) |index| if (i == index) {
                selected = true;
                break;
            };
            const date = if (item.verified_ms > 0 and item.verified_ms < 253402300800000)
                glib.DateTime.newFromUnixLocal(@intCast(item.verified_ms / 1000)) else null;
            defer if (date) |d| d.unref();
            const stamp = if (date) |d| d.format("%Y-%m-%d %H:%M") else null;
            defer if (stamp) |s| glib.free(s);
            const title = std.fmt.allocPrintSentinel(self.allocator, "{s} {s} · {s} · {s}\n{s}  {s}\n{s}", .{
                if (selected) "✓" else " ", item.harness, item.title, item.state,
                item.original, if (stamp) |s| std.mem.span(s) else "", item.directory orelse "",
            }, 0) catch return;
            defer self.allocator.free(title);
            var id: [16]u8 = undefined;
            self.recoveryAction(body, title, std.fmt.bufPrint(&id, "{d}", .{i}) catch return, available and item.selectable);
        }
    }
    fn renderEditorView(self: *Controller, view: editor_interaction.View) void {
        self.renderRecovery(view);
        self.editor_applying = true;
        defer self.editor_applying = false;
        const d = view.draft;
        self.session_create_error.?.as(gtk.Widget).addCssClass("error");
        self.session_create_cancel.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending));
        self.renderRunCatalog(view);
        if (self.editor.restarting) {
            self.renderCodexRestart(view);
            return;
        }
        if (self.editor.tmux_notice) |notice| {
            const text = self.allocator.dupeSentinel(u8, view.tmux_notice orelse "", 0) catch return;
            defer self.allocator.free(text);
            notice.setText(text);
            notice.as(gtk.Widget).setVisible(@intFromBool(view.tmux_notice != null));
        }
        if(self.editor.prepare_tools) |button| {
            button.as(gtk.Widget).setVisible(@intFromBool(view.prepare_label!=null));
            button.as(gtk.Widget).setSensitive(@intFromBool(view.can_prepare));
            const caption=self.allocator.dupeSentinel(u8,if(view.diagnostics_section != null) "Setup & Diagnostics" else view.prepare_label orelse "Prepare tools", 0) catch return;defer self.allocator.free(caption);button.setLabel(caption);
            const section = self.allocator.dupeSentinel(u8, view.diagnostics_section orelse "", 0) catch return;
            defer self.allocator.free(section);
            button.as(gtk.Widget).setName(section);
        }
        const next_endpoints=std.json.Stringify.valueAlloc(self.allocator,view.endpoints,.{}) catch return;defer self.allocator.free(next_endpoints);
        const old_endpoints=if(self.session_create_endpoints) |old| std.json.Stringify.valueAlloc(self.allocator,old.value,.{}) catch return else self.allocator.dupe(u8,"[]") catch return;defer self.allocator.free(old_endpoints);
        if(!std.mem.eql(u8,next_endpoints,old_endpoints)) {
            const parsed=std.json.parseFromSlice([]control.CodexEndpoint,self.allocator,next_endpoints,.{.allocate=.alloc_always,.ignore_unknown_fields=true}) catch return;
            if(self.session_create_endpoints) |old| old.deinit();self.session_create_endpoints=parsed;
            const choices=gtk.StringList.new(null);defer choices.unref();
            for(view.endpoints) |endpoint| if(std.mem.eql(u8,endpoint.execution_target_id,d.target)) {
                const name=self.allocator.dupeSentinel(u8,endpoint.id, 0) catch continue;defer self.allocator.free(name);choices.append(name);
            };
            self.session_create_endpoint.?.setModel(choices.as(@import("gio").ListModel));
        }

        if(self.editor.start_server) |button| {
            const start = view.can_start_local_server or view.server_starting;
            button.as(gtk.Widget).setVisible(@intFromBool(start or view.can_check_endpoint or view.endpoint_checking));
            button.as(gtk.Widget).setSensitive(@intFromBool(view.can_start_local_server or view.can_check_endpoint));
            button.setIconName(if (start) "system-shutdown-symbolic" else "network-transmit-receive-symbolic");
            const title = self.allocator.dupeSentinel(u8, if (start) view.server_start_label else "Check connection", 0) catch return;
            defer self.allocator.free(title);
            button.as(gtk.Widget).setTooltipText(title);
        }
        // Only projected field values are copied into native widgets.
        inline for (.{ .{ "session_create_name", "name" }, .{ "session_create_directory", "directory" }, .{ "session_create_resume_id", "original_id" } }) |pair| {
            const entry = @field(self, pair[0]).?;
            const text = @field(d, pair[1]);
            if (!std.mem.eql(u8, std.mem.span(entry.as(gtk.Editable).getText()), text)) setEntryText(self.allocator, entry, text) catch {};
        }
        if (self.session_create_endpoints) |endpoints| {
            var index: u32 = 0;
            for (endpoints.value) |endpoint| {
                if (!std.mem.eql(u8, endpoint.execution_target_id, d.target)) continue;
                if (std.mem.eql(u8, endpoint.id, d.endpoint)) { self.session_create_endpoint.?.setSelected(index); break; }
                index += 1;
            }
        }
        self.session_create_yolo.?.setActive(@intFromBool(d.yolo));
        self.session_create_local_cli.?.setActive(@intFromBool(d.open_local_cli));
        self.session_create_pending = view.pending;
        if (self.session_directory) |browser| browser.render(view.directory_browser, d.directory) catch {};
        self.renderKnownSessions(view);
        self.setSessionCreateEditing(!view.pending);
        self.session_create_local_cli.?.as(gtk.Widget).setSensitive(@intFromBool(view.local_cli_supported and !view.pending and !d.bind_only));
        self.session_create_type.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !d.bind_only and !d.codex_options.fork));
        self.session_create_machine.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !d.codex_options.fork));
        self.session_create_endpoint.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !d.codex_options.fork));
        self.editor.manual_button.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !d.codex_options.fork));
        self.session_create_mode_bar.?.as(gtk.Widget).setVisible(@intFromBool(!d.bind_only));
        self.session_create_mode_bar.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !d.codex_options.fork));
        self.session_create_window.?.as(gtk.Window).setTitle(if(d.bind_only) "Bind Codex session" else "Add Session");
        self.session_create_submit.?.as(gtk.Widget).setSensitive(@intFromBool(view.can_submit));
        const caption = self.allocator.dupeSentinel(u8, view.submit_label, 0) catch return;
        defer self.allocator.free(caption);
        self.session_create_submit.?.setLabel(caption);
        const selection_count = self.editor.selection_count.?;
        const show_count = view.selected.len > 0 and !d.codex_options.fork and std.mem.eql(u8, d.mode, "resume");
        selection_count.as(gtk.Widget).setVisible(@intFromBool(show_count));
        if (show_count) {
            var buffer: [48]u8 = undefined;
            const count = std.mem.printSentinel(&buffer, "{d} selected", .{view.selected.len}, 0) catch unreachable;
            selection_count.setLabel(count);
        }
        setLabel(self.allocator, self.session_create_error.?, view.message orelse view.history_error orelse "") catch {};
        const search_more = view.can_more and std.mem.trim(u8, d.search, " \t\r\n").len != 0;
        self.session_history_more.?.setLabel(if (view.history_error != null) "Retry loading" else "More conversations");
        self.session_history_more.?.as(gtk.Widget).setVisible(@intFromBool(view.history_error != null or search_more));
        self.session_history_more.?.as(gtk.Widget).setSensitive(@intFromBool(!view.history_loading));
        self.editor.history_placeholder.?.setLabel(if (view.history_loading)
            "Loading conversations…"
        else if (view.history_error != null)
            ""
        else
            "No conversations found");
        const rows_json = std.json.Stringify.valueAlloc(self.allocator, .{ view.history, view.history_terminals }, .{}) catch return;
        if (self.editor_history_json == null or !std.mem.eql(u8, self.editor_history_json.?, rows_json)) {
            if (self.editor_history_json) |old| self.allocator.free(old);
            self.editor_history_json = rows_json;
            // Preserve native rows and scroll position when the Rust projection
            // extends the existing list; replace only a changed physical prefix.
            var index: usize = 0;
            var replace = false;
            while (self.session_history_rows.?.getRowAtIndex(@intCast(index))) |row| : (index += 1) {
                if (index >= view.history.len or !std.mem.eql(u8, std.mem.span(row.as(gtk.Widget).getName()), view.history[index].thread_id)) { replace = true; break; }
            }
            if (replace) clearList(self.session_history_rows.?);
            for (view.history) |thread| {
                const terminals = view.history_terminals.map.get(thread.thread_id) orelse &.{};
                session_editor_window.appendThread(self, thread, view.legacy_label, terminals, self.sessionPlacementStamp(.all, thread.thread_id, terminals));
            }
        } else self.allocator.free(rows_json);
        var i: c_int = 0;
        while (self.session_history_rows.?.getRowAtIndex(i)) |row| : (i += 1) {
            const id = std.mem.span(row.as(gtk.Widget).getName());
            var selected = false;
            for (view.selected) |value| if (std.mem.eql(u8, value, id)) { selected = true; break; };
            if (row.getChild()) |content| if (content.getFirstChild()) |child| {
                if (gobject.ext.cast(gtk.CheckButton, child)) |checkbox| checkbox.setActive(@intFromBool(selected));
            };
            if (std.mem.eql(u8, d.original_id, id)) {
                self.session_history_rows.?.selectRow(row);
                if (self.session_create_window.?.as(gtk.Window).getFocus()) |focus| {
                    const list = self.session_history_rows.?.as(gtk.Widget);
                    if (focus == list or focus.isAncestor(list) != 0) _ = row.as(gtk.Widget).grabFocus();
                }
            }
        }
        // Selection is authoritative even while the latest exchange is loading.
        const identity = self.editor.detail_identity.?;
        if (!std.mem.eql(u8, std.mem.span(identity.getText()), d.original_id)) {
            setLabel(self.allocator, identity, d.original_id) catch identity.setLabel("");
        }
        self.session_history_copy.?.as(gtk.Widget).setSensitive(@intFromBool(identity.getText()[0] != 0));
        const detail_json = std.json.Stringify.valueAlloc(self.allocator, .{ .detail = view.detail, .upgrade = view.history_upgrade, .loading = view.detail_loading, .err = view.detail_error, .id = d.original_id }, .{}) catch return;
        if (self.editor_detail_json == null or !std.mem.eql(u8, self.editor_detail_json.?, detail_json)) {
            if (self.editor_detail_json) |old| self.allocator.free(old);
            self.editor_detail_json = detail_json;
            session_editor_window.resetDetails(self);
            if (view.detail) |detail| {
                const metadata = std.json.Stringify.valueAlloc(self.allocator, detail.thread, .{}) catch return;
                defer self.allocator.free(metadata);
                session_editor_window.showMetadata(self, metadata);
                if (view.history_upgrade) |notice| session_editor_window.upgradeCard(self, notice);
                if (detail.user_text) |text| session_editor_window.detailCard(self, "◉ You", text);
                if (detail.assistant_text) |text| session_editor_window.detailCard(self, "✦ Codex", text);
                if (view.history_upgrade == null and detail.user_text == null and detail.assistant_text == null) session_editor_window.detailCard(self, "Latest exchange", "No messages yet");
            } else if (view.detail_loading) {
                self.session_history_details.?.setLabel("Loading latest exchange…");
            } else self.session_history_details.?.setLabel("Select a conversation to see its details");
            if (view.detail_error) |err| session_editor_window.detailCard(self, "Unable to read latest exchange", err);
            self.editor.detail_retry.?.as(gtk.Widget).setVisible(@intFromBool(view.detail_error != null));
        } else self.allocator.free(detail_json);
    }

    fn renderCodexRestart(self: *Controller, view: editor_interaction.View) void {
        const ui = self.editor.restart.?;
        self.session_create_pending = view.pending;
        self.session_create_submit.?.setLabel("Restart & Resume");
        self.session_create_submit.?.as(gtk.Widget).setSensitive(@intFromBool(view.can_submit));
        self.session_create_cancel.?.as(gtk.Widget).setSensitive(@intFromBool(!view.pending));
        setLabel(self.allocator, self.session_create_error.?, view.message orelse "") catch {};
        for ([_]*gtk.Widget{ ui.details.as(gtk.Widget), ui.scope.as(gtk.Widget), ui.options.as(gtk.Widget), ui.confirmation.as(gtk.Widget) }) |widget| {
            widget.setVisible(@intFromBool(view.restart_preview != null));
        }
        ui.options.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !view.restart_waiting));
        self.editor.new_options.?.as(gtk.Widget).setVisible(1);
        ui.retry.as(gtk.Widget).setVisible(@intFromBool(view.restart_preview == null and !view.restart_loading and !view.pending));
        const status = self.session_create_error.?.as(gtk.Widget);
        if (view.restart_loading or view.pending or view.restart_waiting) status.removeCssClass("error") else status.addCssClass("error");
        setLabel(self.allocator, self.session_create_target.?, "Existing Pane") catch {};
        if (view.restart_preview) |preview| {
            setLabel(self.allocator, ui.title, preview.title) catch {};
            setLabel(self.allocator, ui.directory, preview.directory) catch {};
            setLabel(self.allocator, ui.thread, preview.thread_id) catch {};
            const scope = std.fmt.allocPrint(self.allocator, "Host  {s}     App server  {s} · {s}", .{
                preview.execution_target_id, preview.endpoint_id, preview.app_server_version orelse "Version unavailable",
            }) catch return;
            defer self.allocator.free(scope);
            setLabel(self.allocator, ui.scope, scope) catch {};
            const cli = std.fmt.allocPrint(self.allocator, "Installed Codex CLI  {s}", .{preview.installed_cli_version orelse "Version unavailable"}) catch return;
            defer self.allocator.free(cli);
            setLabel(self.allocator, ui.versions, cli) catch {};
            ui.wait.as(gtk.Widget).setVisible(@intFromBool(preview.active and !view.restart_app_server));
            ui.interrupt.as(gtk.Widget).setVisible(@intFromBool(preview.can_interrupt and !view.restart_app_server));
            ui.wait.as(gtk.Widget).setSensitive(@intFromBool(!view.pending));
            ui.interrupt.as(gtk.Widget).setSensitive(@intFromBool(!view.pending));
            (if (view.restart_interrupt) ui.interrupt else ui.wait).setActive(1);
            ui.server.as(gtk.Widget).setVisible(@intFromBool(preview.server != null));
            ui.server.as(gtk.Widget).setSensitive(@intFromBool(!view.pending and !view.restart_waiting));
            ui.server.setActive(@intFromBool(view.restart_app_server));
            ui.affected.as(gtk.Widget).setVisible(0);
            if (preview.server) |server| {
                const caption = std.fmt.allocPrintSentinel(self.allocator, "Restart shared App Server · {s}", .{server.managed_version}, 0) catch return;
                defer self.allocator.free(caption);
                ui.server.setLabel(caption);
                if (server.affected_threads.len != 0) {
                    const names = std.mem.join(self.allocator, " · ", server.affected_threads) catch return;
                    defer self.allocator.free(names);
                    setLabel(self.allocator, ui.affected, names) catch {};
                    ui.affected.as(gtk.Widget).setVisible(1);
                }
            }

        }
    }

    fn requestSessionHistory(self: *Controller, reset: bool) void {
        self.syncSharedEditor();
        if (!reset) self.editorInput(.{ .type = "more" });
    }
    fn resetSessionHistory(self: *Controller) void { self.closeSharedEditor(); }
    fn requestCreationDirectory(self: *Controller) void { self.syncSharedEditor(); }

    pub fn sessionDirectoryBrowseClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.session_directory == null or self.session_create_pending) return;
        self.syncSharedEditor();
        self.editorInput(.{ .type = "toggle_directory_browser" });
    }

    pub fn sessionDirectoryNavigate(data: *anyopaque, path: []const u8) void {
        const self: *Controller = @ptrCast(@alignCast(data));
        self.editorInput(.{ .type = "browse_directory", .path = path });
    }

    pub fn sessionDirectorySelected(data: *anyopaque, path: []const u8) void {
        const self: *Controller = @ptrCast(@alignCast(data));
        self.editorInput(.{ .type = "choose_directory", .path = path });
    }

    pub fn sessionDirectoryRetry(data: *anyopaque) void {
        const self: *Controller = @ptrCast(@alignCast(data));
        self.editorInput(.{ .type = "retry_directory_browse" });
    }

    pub fn sessionCreateEndpointChanged(_: *gobject.Object, _: *gobject.ParamSpec, self: *Controller) callconv(.c) void {
        if (self.editor_applying or self.session_create_configuring) return;
        self.requestSessionHistory(true);
        sessionCreateChanged(self.session_create_name.?.as(gtk.Editable), self);
        if (self.model.projection()) |projection| self.refreshEditorEndpoints(projection);
    }

    pub fn sessionCreateLocalCLIChanged(_: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        sessionCreateChanged(self.session_create_name.?.as(gtk.Editable), self);
    }

    fn editorOption(value: []const u8) ?[]const u8 {
        return if (value.len == 0) null else value;
    }

    pub fn sessionRunChoiceChanged(_: *gtk.ComboBox, self: *Controller) callconv(.c) void {
        self.syncSharedEditor();
    }

    pub fn sessionForkClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.editorInput(.{ .type = "begin_fork" });
    }

    pub fn sessionWorkspaceChanged(_: *gtk.CheckButton, self: *Controller) callconv(.c) void {
        if (self.editor_applying or self.session_create_configuring) return;
        self.editor.workspace_explicit = true;
        self.syncSharedEditor();
    }

    pub fn sessionCatalogRetry(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.editorInput(.{ .type = "retry_codex_run_catalog" });
    }

    pub fn sessionCatalogReset(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.editorInput(.{ .type = "use_codex_defaults" });
    }

    pub fn sessionTemplatePicked(_: *gtk.ComboBox, self: *Controller) callconv(.c) void {
        if (self.editor_applying or self.session_create_configuring) return;
        const name = activeSessionChoice(self.editor.template_picker.?);
        if (name.len != 0) self.editorInput(.{ .type = "apply_codex_template", .name = name });
    }

    pub fn sessionTemplateSave(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const input = self.editor.template_name.?.as(gtk.Editable);
        const name = std.mem.trim(u8, std.mem.span(input.getText()), " \r\n\t");
        if (name.len == 0) return;
        self.editor.template_menu.?.getPopover().?.popdown();
        self.editorInput(.{ .type = "save_codex_template", .name = name });
        input.setText("");
    }

    fn renderRunCatalog(self: *Controller, view: editor_interaction.View) void {
        const catalog = view.codex_catalog;
        const options = view.draft.codex_options;
        const templates = self.editor.template_picker.?;
        var template_hash = std.hash.Wyhash.init(0);
        for (view.codex_templates) |name| {
            template_hash.update(name);
            template_hash.update(&.{0});
        }
        const fingerprint = template_hash.final();
        if (self.editor.template_hash != fingerprint) {
            self.editor.template_hash = fingerprint;
            templates.removeAll();
            templates.append("", if (view.codex_templates.len == 0) "No compatible templates" else "Templates");
            for (view.codex_templates) |name| self.appendSessionChoice(templates, name, name);
        }
        setRunChoice(self.allocator, templates, "");
        self.editor.template_menu.?.as(gtk.Widget).setSensitive(@intFromBool(!options.fork));
        const template_status = self.editor.template_status.?;
        template_status.as(gtk.Widget).setVisible(@intFromBool(view.codex_template_feedback != null));
        setLabel(self.allocator, template_status, view.codex_template_feedback orelse "") catch {};
        const provider = self.editor.model_provider.?;
        const profile = self.editor.profile_picker.?;
        const reasoning = self.editor.reasoning.?;
        const models = self.editor.model_picker.?;
        const catalog_render_key = std.hash.Wyhash.hash(catalog.revision, catalog.model_placeholder);
        if (self.editor.catalog_revision != catalog_render_key) {
            self.editor.catalog_revision = catalog_render_key;
            profile.removeAll();
            profile.append("", "No profile");
            for (catalog.profiles) |name| self.appendSessionChoice(profile, name, name);
            reasoning.removeAll();
            self.appendSessionChoice(reasoning, "", catalog.original_reasoning_effort orelse "Default");
            if (catalog.efforts.len == 0) {
                for ([_][:0]const u8{ "minimal", "low", "medium", "high", "xhigh" }) |effort| reasoning.append(effort, effort);
            } else {
                for (catalog.efforts) |effort| self.appendSessionChoice(reasoning, effort, effort);
            }
            provider.removeAll();
            provider.append("", "Server default");
            for (catalog.providers) |choice| self.appendSessionChoice(provider, choice.id, choice.label);
            models.removeAll();
            self.appendSessionChoice(models, "", catalog.model_placeholder);
            models.as(gtk.ComboBox).setActive(0);
            for (catalog.models) |choice| self.appendSessionChoice(models, choice.id, choice.id);
        }
        setRunChoice(self.allocator, provider, options.model_provider orelse "");
        setRunChoice(self.allocator, profile, options.profile_name orelse "");
        profile.as(gtk.Widget).setSensitive(@intFromBool(options.model_provider != null and !catalog.profiles_loading));
        setRunChoice(self.allocator, self.editor.reasoning.?, options.reasoning_effort orelse "");
        setRunChoice(self.allocator, self.editor.approvals.?, options.approval_policy orelse "");
        setRunChoice(self.allocator, self.editor.sandbox.?, options.sandbox orelse "");
        self.editor.approvals.?.as(gtk.Widget).setSensitive(@intFromBool(!view.draft.yolo and !view.pending));
        self.editor.sandbox.?.as(gtk.Widget).setSensitive(@intFromBool(!view.draft.yolo and !view.pending));
        const context_entry = self.editor.context_window.?;
        const context = std.mem.span(context_entry.as(gtk.Editable).getText());
        if (options.context_window) |value| {
            if (value != 0 and (std.fmt.parseInt(u64, context, 10) catch 0) != value) {
                var buffer: [32]u8 = undefined;
                const formatted = std.mem.printSentinel(&buffer, "{d}", .{value}, 0) catch return;
                context_entry.as(gtk.Editable).setText(formatted);
            }
        } else if (context.len != 0) context_entry.as(gtk.Editable).setText("");
        setRunChoice(self.allocator, models, options.model orelse "");
        models.as(gtk.Widget).setSensitive(@intFromBool(catalog.models.len > 0 and !catalog.loading));
        const resuming = self.editor.restarting or std.mem.eql(u8, view.draft.mode, "resume");
        const saved = resuming and !options.fork;
        profile.as(gtk.Widget).setVisible(@intFromBool(!saved));
        self.editor.saved_profile.?.as(gtk.Widget).setVisible(@intFromBool(saved));
        setLabel(self.allocator, self.editor.saved_profile.?, catalog.saved_profile orelse "No profile") catch {};
        setLabel(self.allocator, self.editor.profile_caption.?, if (saved) "Saved Profile" else "Profile") catch {};
        provider.as(gtk.Widget).setVisible(@intFromBool(!resuming or options.fork));
        self.editor.original_provider.?.as(gtk.Widget).setVisible(@intFromBool(resuming and !options.fork));
        setLabel(self.allocator, self.editor.original_provider.?, catalog.original_provider_id orelse "From the conversation") catch {};
        self.editor.inspector_switcher.?.as(gtk.Widget).setVisible(@intFromBool(!options.fork and !view.draft.bind_only));
        self.editor.fork_action.?.as(gtk.Widget).setVisible(@intFromBool(!view.draft.bind_only and !options.fork));
        self.editor.fork_action.?.as(gtk.Widget).setSensitive(@intFromBool(view.can_fork));
        self.editor.fork_heading.?.as(gtk.Widget).setVisible(@intFromBool(options.fork));
        const one_conversation = view.selected.len <= 1;
        self.editor.options_panel.?.as(gtk.Widget).setVisible(@intFromBool(!options.fork));
        self.editor.options_panel.?.as(gtk.Widget).setSensitive(@intFromBool(one_conversation and !view.pending));
        self.editor.model_fields.?.as(gtk.Widget).setSensitive(@intFromBool(one_conversation and !view.pending));
        self.editor.history_list.?.as(gtk.Widget).setSensitive(@intFromBool(!options.fork and !view.pending));
        const inspector = self.editor.inspector.?;
        if (options.fork != self.editor.forking) {
            if (options.fork) {
                const page = std.mem.span(inspector.getVisibleChildName()) orelse "";
                self.editor.before_fork_options = std.mem.eql(u8, page, "options");
                inspector.setVisibleChildName("options");
            } else {
                inspector.setVisibleChildName(if (self.editor.before_fork_options) "options" else "conversation");
            }
            self.editor.forking = options.fork;
        }
        if (options.fork) {
            var source = view.draft.original_id;
            for (view.history) |thread| if (std.mem.eql(u8, thread.thread_id, source)) {
                source = thread.display_name;
                break;
            };
            setLabel(self.allocator, self.editor.fork_source.?, source) catch {};
        }
        self.editor.workspace_explicit = options.tui_workspace != null;
        const workspace = self.editor.tui_workspace.?;
        const shared_workspace = if (view.restart_preview) |preview|
            if (preview.server) |server| server.tui_workspace else null else null;
        workspace.setActive(@intFromBool(options.tui_workspace orelse shared_workspace orelse false));
        workspace.setLabel(if (shared_workspace != null) "Codex TUI Workspace" else "TUI Workspace follows App Server");
        workspace.as(gtk.Widget).setSensitive(@intFromBool(shared_workspace != null and view.restart_app_server and !view.restart_waiting));
        const refresh_profiles = options.model_provider != null and !catalog.profiles_loading and !catalog.loading;
        self.editor.catalog_retry.?.as(gtk.Widget).setVisible(@intFromBool(catalog.@"error" != null or refresh_profiles));
        setButtonLabel(self.allocator, self.editor.catalog_retry.?, if (catalog.@"error" != null) "Retry" else "Refresh") catch {};
        const reset = self.editor.catalog_reset.?;
        reset.as(gtk.Widget).setVisible(@intFromBool(catalog.reset_label != null));
        if (catalog.reset_label) |button_text| setButtonLabel(self.allocator, reset, button_text) catch {};
        setLabel(self.allocator, self.editor.catalog_status.?, catalog.@"error" orelse if (catalog.loading) "Loading models…" else catalog.profile_status orelse "") catch {};
    }

    fn setRunChoice(allocator: std.mem.Allocator, combo: *gtk.ComboBoxText, value: []const u8) void {
        if (std.mem.span(combo.as(gtk.ComboBox).getActiveId())) |active| {
            if (std.mem.eql(u8, active, value)) return;
        }
        const id = allocator.dupeSentinel(u8, value, 0) catch return;
        defer allocator.free(id);
        _ = combo.as(gtk.ComboBox).setActiveId(id);
    }

    pub fn sessionCreateChoiceChanged(source: *gobject.Object, _: *gobject.ParamSpec, self: *Controller) callconv(.c) void {
        if (self.editor_applying or self.session_create_configuring) return;
        self.updateSessionCreateChoices();
        if (source != self.session_create_mode.?.as(gobject.Object) or self.session_history_rows.?.getRowAtIndex(0) == null) self.requestSessionHistory(true);
        if ((source == self.session_create_type.?.as(gobject.Object) or source == self.session_create_mode.?.as(gobject.Object)) and
            self.session_create_mode.?.getSelected() == 0 and
            (self.session_create_kind == .codex_agent or self.session_create_kind == .codex))
            self.focusNewSessionField();
    }

    fn updateSessionCreateChoices(self: *Controller) void {
        if (self.editor_applying) return;
        const groups = self.session_create_groups orelse return;
        const index = self.session_create_machine.?.getSelected();
        if (index >= groups.value.len) return;
        const group = groups.value[index];
        const changed = if (self.session_create_target_id) |old| !std.mem.eql(u8, old, group.id) else true;
        const next = self.allocator.dupe(u8, group.id) catch return;
        if (self.session_create_target_id) |old| self.allocator.free(old);
        self.session_create_target_id = next;
        const is_command = self.session_create_type.?.getSelected() == 1;
        const selected_type = self.session_create_type.?.getSelected();
        const is_codex = selected_type == 2 or selected_type == 4;
        const is_claude = selected_type == 3;
        self.session_create_kind = switch (selected_type) {
            1 => .local_command,
            2 => .codex_agent,
            3 => .claude_agent,
            4 => .codex,
            else => .local_shell,
        };
        self.session_create_mode_bar.?.as(gtk.Widget).setVisible(@intFromBool(self.idea_binding_pane == null));
        self.session_appserver_field.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        self.session_create_appserver_label.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        self.session_create_appserver_row.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        self.editor.new_options.?.as(gtk.Widget).setVisible(@intFromBool(is_codex and self.idea_binding_pane == null));
        self.session_endpoint_status.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        const is_resume = self.session_create_mode.?.getSelected() == 1;
        const show_name = !is_resume or is_claude;
        self.session_editor_body.?.as(gtk.Widget).setMarginTop(if (is_resume and is_codex) 0 else 16);
        self.session_editor_body.?.as(gtk.Widget).setMarginBottom(if (is_resume and is_codex) 4 else 16);
        self.editor.name_row.?.as(gtk.Widget).setVisible(@intFromBool(show_name));
        self.editor.command_row.?.as(gtk.Widget).setVisible(@intFromBool(is_command and !is_resume));
        self.session_create_name.?.as(gtk.Widget).setVisible(@intFromBool(show_name));
        self.session_create_name_label.?.as(gtk.Widget).setVisible(@intFromBool(show_name));
        self.session_create_directory_row.?.as(gtk.Widget).setVisible(@intFromBool(!is_resume or is_claude));
        self.session_create_browse.?.as(gtk.Widget).setVisible(@intFromBool(!is_resume and self.session_directory != null));
        self.session_create_directory_label.?.as(gtk.Widget).setVisible(@intFromBool(!is_resume or is_claude));
        self.session_create_new_button.?.as(gtk.Widget).removeCssClass("accent");
        self.session_create_resume_button.?.as(gtk.Widget).removeCssClass("accent");
        (if (is_resume) self.session_create_resume_button.? else self.session_create_new_button.?).as(gtk.Widget).addCssClass("accent");
        self.session_create_submit.?.setLabel(if (is_resume) "Resume & Open" else "New & Open");
        self.session_history_box.?.as(gtk.Widget).setVisible(@intFromBool(is_resume and is_codex));
        self.session_editor_scroll.?.as(gtk.Widget).setVexpand(@intFromBool(!(is_resume and is_codex)));
        self.session_manual_id.?.as(gtk.Widget).setVisible(@intFromBool(is_resume and is_claude));
        self.editor.manual_button.?.as(gtk.Widget).setVisible(@intFromBool(is_resume and is_codex));
        session_editor_window.showHistoryOptions(self, is_resume and is_codex);
        session_editor_window.resize(self, is_resume and is_codex, self.session_create_advanced.?.getExpanded() != 0);
        self.session_create_resume_label.?.as(gtk.Widget).setVisible(@intFromBool(is_resume));
        self.session_create_resume_id.?.as(gtk.Widget).setVisible(@intFromBool(is_resume));
        const endpoints = gtk.StringList.new(null);
        defer endpoints.unref();
        if (self.session_create_endpoints) |configured| for (configured.value) |e| {
            if (!std.mem.eql(u8, e.execution_target_id, group.id)) continue;
            const name = self.allocator.dupeSentinel(u8, e.id, 0) catch continue;
            defer self.allocator.free(name);
            endpoints.append(name);
        };
        const old_endpoint_index = self.session_create_endpoint.?.getSelected();
        const was_configuring = self.session_create_configuring;
        self.session_create_configuring = true;
        self.session_create_endpoint.?.setModel(endpoints.as(@import("gio").ListModel));
        self.session_create_endpoint.?.setSelected(if (!changed and old_endpoint_index < endpoints.as(@import("gio").ListModel).getNItems()) old_endpoint_index else 0);
        self.session_create_configuring = was_configuring;
        self.session_create_endpoint.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        self.session_create_yolo.?.as(gtk.Widget).setVisible(@intFromBool(is_codex));
        self.session_create_local_cli.?.as(gtk.Widget).setVisible(@intFromBool(selected_type == 2));
        if (changed and !self.session_create_configuring) {
            self.requestCreationDirectory();
        }
        self.session_create_command.?.as(gtk.Widget).setVisible(@intFromBool(is_command and !is_resume));
        self.session_create_command_label.?.as(gtk.Widget).setVisible(@intFromBool(is_command and !is_resume));
        self.session_create_auto_restart.?.as(gtk.Widget).setVisible(@intFromBool(is_command and !is_resume));
        if (self.native_executor) |executor| if (executor.nativeWorkspaceSnapshot()) |snapshot| {
            for (snapshot.tabs) |tab| {
                if (!std.mem.eql(u8, tab.id, self.session_create_tab_id orelse "")) continue;
                const destination = std.fmt.allocPrint(self.allocator, "{s} {s} / {s}", .{ if (self.idea_binding_pane != null) "Bind to Idea Tree in" else "Opens in", snapshot.workspace_name, tab.title }) catch return;
                defer self.allocator.free(destination);
                setLabel(self.allocator, self.session_create_target.?, destination) catch {};
                break;
            }
        };
        sessionCreateChanged(self.session_create_name.?.as(gtk.Editable), self);
    }

    fn refreshEditorEndpoints(self: *Controller, projection: *const control.Projection) void {
        const window = self.session_create_window orelse return;
        if (window.as(gtk.Widget).getVisible() == 0 or self.session_create_pending or self.session_create_configuring) return;
        const configured = self.session_create_endpoints orelse return;
        const previous = std.json.Stringify.valueAlloc(self.allocator, configured.value, .{}) catch return;
        defer self.allocator.free(previous);
        const next = std.json.Stringify.valueAlloc(self.allocator, projection.codex_endpoints, .{}) catch return;
        defer self.allocator.free(next);
        if (!std.mem.eql(u8, previous, next)) {
            const replacement = std.json.parseFromSlice([]control.CodexEndpoint, self.allocator, next, .{ .allocate = .alloc_always, .ignore_unknown_fields = true }) catch return;
            configured.deinit();
            self.session_create_endpoints = replacement;
            if (self.editor_open) self.editorInput(.{ .type = "endpoints", .endpoints = replacement.value });
            self.updateSessionCreateChoices();
            self.requestSessionHistory(true);
        }
        const text = if (self.selectedCreateEndpoint()) |id| projection.codex_endpoint_states.map.get(id) orelse "Connection status unavailable" else "No app server configured on this machine. Open Manage to add one.";
        setLabel(self.allocator, self.session_endpoint_status.?, text) catch {};
    }

    fn selectedCreateEndpoint(self: *Controller) ?[]const u8 {
        const configured = self.session_create_endpoints orelse return null;
        const target = self.session_create_target_id orelse return null;
        const selected = self.session_create_endpoint.?.getSelected();
        var index: usize = 0;
        for (configured.value) |e| {
            if (!std.mem.eql(u8, e.execution_target_id, target)) continue;
            if (index == selected) return e.id;
            index += 1;
        }
        return null;
    }
    pub fn sessionCreateChanged(_: *gtk.Editable, self: *Controller) callconv(.c) void { self.syncSharedEditor(); }

    pub fn sessionCreateCloseRequested(_: *gtk.Window, self: *Controller) callconv(.c) c_int {
        if (!self.session_create_pending) sessionCreateCancelClicked(self.session_create_cancel.?, self);
        return 1;
    }

    pub fn sessionCreateKeyPressed(_: *gtk.EventControllerKey, keyval: c_uint, _: c_uint, modifiers: gdk.ModifierType, self: *Controller) callconv(.c) c_int {
        if (modifiers.shift_mask or modifiers.control_mask or modifiers.alt_mask or modifiers.super_mask) return 0;
        if (keyval == gdk.KEY_Escape) {
            _ = sessionCreateCloseRequested(self.session_create_window.?.as(gtk.Window), self);
            return 1;
        }
        const focus = self.session_create_window.?.as(gtk.Window).getFocus() orelse return 0;
        const list = self.session_history_rows.?.as(gtk.Widget);
        if (!(self.editor.history_mode orelse false) or (focus != list and focus.isAncestor(list) == 0)) return 0;
        switch (keyval) {
            gdk.KEY_Up, gdk.KEY_KP_Up => self.editorInput(.{ .type = "previous" }),
            gdk.KEY_Down, gdk.KEY_KP_Down => self.editorInput(.{ .type = "next" }),
            gdk.KEY_space => self.editorInput(.{ .type = "toggle_selected" }),
            gdk.KEY_Return, gdk.KEY_KP_Enter => self.editorInput(.{ .type = "submit" }),
            else => return 0,
        }
        return 1;
    }

    fn refreshClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        if (!projection.header.refresh.enabled or
            projection.header.refresh.confirmation == null) return;
        self.restore_popover.popup();
    }

    fn restoreCancelClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.restore_popover.popdown();
    }

    fn restoreConfirmClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        const confirmation = projection.header.refresh.confirmation orelse return;
        self.restore_popover.popdown();
        self.dispatch(.{ .invoke_action = .{
            .action_id = projection.header.refresh.id,
            .confirmation_id = confirmation.id,
        } });
    }

    fn sessionsRefreshClicked(
        _: *gtk.Button,
        self: *Controller,
    ) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        self.dispatch(.{ .invoke_action = .{
            .action_id = projection.sessions.refresh_action.id,
        } });
    }

    fn lifecycleClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const projection = self.model.projection() orelse return;
        const action = projection.header.lifecycle_action orelse return;
        self.dispatch(.{ .invoke_action = .{ .action_id = action.id } });
    }

    fn newWorkspaceWindowClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.workspace_menu.popdown();
        self.dispatch(.{ .invoke_action = .{ .action_id = "workspace.window.new" } });
    }

    fn deleteWorkspaceConfirmed(button: *gtk.Button, self: *Controller) callconv(.c) void {
        const target = std.mem.span(button.as(gtk.Widget).getName());
        self.workspace_menu.popdown();
        self.dispatch(.{ .invoke_action = .{ .action_id = "workspace.archive", .confirmation_id = target } });
    }

    fn detachCancelClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.workspace_menu.popdown();
    }

    fn detachConfirmClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.workspace_menu.popdown();
        self.dispatch(.{ .invoke_action = .{ .action_id = "window.close" } });
    }

    pub fn openExpandedLayout(self: *Controller, preview: ?[]const u8) void {
        if (!self.admitsPanels(false, .layout)) return;
        self.tab_restored = true;
        self.active_tab = .layout;
        self.changeExpandedLayout(true, preview);
    }

    pub fn changeExpandedLayout(self: *Controller, expanded: bool, preview: ?[]const u8) void {
        if (expanded) {
            const executor = self.native_executor orelse return;
            if (executor.nativeWorkspaceSnapshot() == null) return;
        }
        const opening = expanded and !self.sessions_visible;
        self.sessions_visible = expanded;
        if (opening) self.sessionsVisible();
        if (self.workspace_layout_changed) |changed| changed(self, preview);
        self.applySidebarLayout(expanded);
        if (self.isVisible()) self.render();
        self.host_window.refreshStationShortcutHud();
    }

    pub fn sessionsVisible(self: *Controller) void {
        if (!self.isVisible() or !self.sessions_visible or self.active_tab != .layout) return;
        const projection = self.model.projection() orelse return;
        if (!projection.check_session_structure) return;
        self.dispatch(.{ .session_editor = .{
            .request = .{ .type = "sessions_visible" },
            .generation = 0,
        } });
    }

    pub fn collapseSessionLayout(self: *Controller) void {
        if (self.sessions_visible) self.changeExpandedLayout(false, null);
    }

    pub fn isCompactLayout(self: *const Controller) bool {
        return self.active_tab == .layout and !self.sessions_visible;
    }

    pub fn openCompactLayout(self: *Controller) void {
        self.restorePanelVisibility();
        if (self.active_tab != .layout) {
            self.active_tab = .layout;
            self.savePanelVisibility();
        }
        self.collapseSessionLayout();
        self.applySidebarLayout(false);
        self.render();
        self.show();
    }

    pub fn showSessionsFromShortcut(self: *Controller) void {
        if (self.admitsPanels(true, .layout)) self.changeExpandedLayout(true, null);
    }

    fn sessionsToggled(button: *gtk.ToggleButton, self: *Controller) callconv(.c) void {
        if (!self.rendering) self.changeExpandedLayout(button.getActive() != 0, null);
    }

    fn closeSessionsClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.changeExpandedLayout(false, null);
    }

    fn restorePanelVisibility(self: *Controller) void {
        if (self.tab_restored) return;
        const workspace = if (self.native_executor) |executor| executor.nativeWorkspaceSnapshot() else null;
        const value = workspace orelse return;
        self.active_tab = if (value.inbox_visible orelse false) .inbox else .layout;
        self.tab_restored = true;
        self.applySidebarLayout(self.sessions_visible);
    }

    fn savePanelVisibility(self: *Controller) void {
        if (self.native_executor) |executor| executor.savePanelVisibility(self.active_tab != .inbox, self.active_tab == .inbox) catch |err| {
            std.log.err("Could not save panel visibility: {s}", .{@errorName(err)});
        };
    }

    fn selectTab(self: *Controller, tab: layout_policy.ControlCenterTab) void {
        if (tab != .layout and self.sessions_visible) self.changeExpandedLayout(false, null);
        if (!self.admitsPanels(false, tab)) {
            self.applySidebarLayout(self.sessions_visible);
            return;
        }
        self.tab_restored = true;
        if (tab != .inbox) self.columbus_focus_requested = false;
        const changed = self.active_tab != tab;
        self.active_tab = tab;
        self.applySidebarLayout(self.sessions_visible);
        if (changed) self.savePanelVisibility();
        self.render();
        self.host_window.refreshStationShortcutHud();
    }

    fn layoutToggled(_: *gtk.ToggleButton, self: *Controller) callconv(.c) void {
        if (self.rendering) return;
        if (self.active_tab == .layout) self.changeExpandedLayout(!self.sessions_visible, null)
        else self.selectTab(.layout);
    }

    fn inboxToggled(_: *gtk.ToggleButton, self: *Controller) callconv(.c) void {
        if (self.rendering) return;
        self.selectTab(.inbox);
    }

    fn inboxReplyClicked(_: *gtk.Button, context: *InboxContext) callconv(.c) void {
        const entry = context.entry orelse return;
        const value = std.mem.trim(u8, std.mem.span(entry.as(gtk.Editable).getText()), " \t\r\n");
        if (value.len == 0) return;
        context.controller.dispatch(.{ .inbox_reply = .{ .message_id = context.message_id, .revision = context.revision, .reply = value } });
    }

    fn inboxEditClicked(_: *gtk.Button, context: *InboxContext) callconv(.c) void {
        const entry = context.entry orelse return;
        const value = std.mem.trim(u8, std.mem.span(entry.as(gtk.Editable).getText()), " \t\r\n");
        if (value.len == 0) return;
        context.controller.dispatch(.{ .inbox_edit_draft = .{ .message_id = context.message_id, .revision = context.revision, .draft = value } });
    }

    fn inboxApproveClicked(_: *gtk.Button, context: *InboxContext) callconv(.c) void {
        context.controller.dispatch(.{ .inbox_approve = .{ .message_id = context.message_id, .revision = context.revision } });
    }

    fn inboxOpenClicked(_: *gtk.Button, context: *InboxContext) callconv(.c) void {
        const page = context.controller.inbox_model.page() orelse return;
        for (page.messages) |message| {
            if (std.mem.eql(u8, message.id, context.message_id)) {
                context.controller.dispatch(.{ .activate_pane = .{ .pane_id = message.origin.pane_id } });
                return;
            }
        }
    }

    fn settingsOpened(context:?*anyopaque,page:*@import("settings_navigation.zig").Page,route:std.json.Value) void {
        const self:*Controller=@ptrCast(@alignCast(context orelse return));
        if(self.settings_open) |open| open(self.action_context,self,page,route);
    }
    pub fn openSettings(self:*Controller,route:anytype) void {
        self.selectTab(.settings);
        self.settings_page.send(.{ .type="open", .route=route });
        self.show();
    }

    pub fn toggleLocalDiagnostics(self: *Controller) void {
        if (shortcuts.controlCenterPageShortcutCloses(
            self.isVisible(),
            self.active_tab == .settings and self.settings_page.is_local_diagnostics,
        )) {
            self.hide();
        } else {
            self.openSettings(.{ .page = "setup", .remote = false });
        }
    }
    fn resourcesClicked(_: *gtk.ToggleButton, self: *Controller) callconv(.c) void {
        if (self.rendering) return;
        const changed = self.active_tab != .settings;
        self.selectTab(.settings);
        if (changed and self.active_tab == .settings) self.settings_page.send(.{ .type="show" });
    }

    fn iphoneClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        if (self.model.projection() == null) return;
        self.dispatch(.{ .invoke_action = .{ .action_id = "iphone.open" } });
    }

    fn fontSizeClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.more_menu.popdown();
        if (self.native_executor) |executor| {
            if (executor.nativeWorkspaceSnapshot() != null) self.openSettings(.{ .page = "workspace" });
        }
    }

    fn newWorkspaceClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.more_menu.popdown();
        self.presentNewWorkspaceEditor();
    }

    fn newWorkspaceCancelClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        self.new_workspace_window.?.as(gtk.Widget).setVisible(0);
    }

    fn newWorkspaceApplyClicked(_: *gtk.Button, self: *Controller) callconv(.c) void {
        const entry = self.new_workspace_entry orelse return;
        const name = std.mem.trim(
            u8,
            std.mem.span(entry.as(gtk.Editable).getText()),
            " \t\r\n",
        );
        if (name.len == 0) return;
        self.dispatch(.{ .create_workspace = .{ .name = name } });
        self.new_workspace_window.?.as(gtk.Widget).setVisible(0);
    }

    fn keyPressed(
        _: *gtk.EventControllerKey,
        keyval: c_uint,
        _: c_uint,
        _: gdk.ModifierType,
        self: *Controller,
    ) callconv(.c) c_int {
        if (keyval != gdk.KEY_Escape) return 0;
        if (std.mem.eql(u8,std.mem.span(self.settings_stack.getVisibleChildName() orelse ""),"settings") and self.settings_page.can_back) {
            self.settings_page.requestBack();
            return 1;
        }
        self.hide();
        return 1;
    }

    fn sessionButtonContextWeakNotify(
        data: ?*anyopaque,
        _: *gobject.Object,
    ) callconv(.c) void {
        const context: *SessionButtonContext = @ptrCast(@alignCast(
            data orelse return,
        ));
        const allocator = context.allocator;
        allocator.free(context.execution_target_id);
        allocator.free(context.tmux_session_id);
        if (context.replacement_json) |json| allocator.free(json);
        context.* = undefined;
        allocator.destroy(context);
    }

    fn sessionCreateTargetContextWeakNotify(
        data: ?*anyopaque,
        _: *gobject.Object,
    ) callconv(.c) void {
        const context: *SessionCreateTargetContext = @ptrCast(@alignCast(
            data orelse return,
        ));
        const allocator = context.allocator;
        allocator.free(context.target_id);
        context.* = undefined;
        allocator.destroy(context);
    }

    fn tabButtonContextWeakNotify(
        data: ?*anyopaque,
        _: *gobject.Object,
    ) callconv(.c) void {
        const context: *TabButtonContext = @ptrCast(@alignCast(
            data orelse return,
        ));
        const allocator = context.allocator;
        allocator.free(context.tab_id);
        if (context.delete_confirmation_id) |value| allocator.free(value);
        context.* = undefined;
        allocator.destroy(context);
    }

    fn paneButtonContextWeakNotify(
        data: ?*anyopaque,
        _: *gobject.Object,
    ) callconv(.c) void {
        const context: *PaneButtonContext = @ptrCast(@alignCast(
            data orelse return,
        ));
        const allocator = context.allocator;
        allocator.free(context.tab_id);
        allocator.free(context.pane_id);
        context.* = undefined;
        allocator.destroy(context);
    }

    fn inboxContextWeakNotify(
        context: ?*anyopaque,
        _: *gobject.Object,
    ) callconv(.c) void {
        const value: *InboxContext = @ptrCast(@alignCast(context orelse return));
        const allocator = value.controller.allocator;
        allocator.free(value.message_id);
        allocator.destroy(value);
    }

    fn hostWindowWeakNotify(
        context: ?*anyopaque,
        object: *gobject.Object,
    ) callconv(.c) void {
        const self: *Controller = @ptrCast(@alignCast(context orelse return));
        if (@intFromPtr(self.host_window) != @intFromPtr(object)) return;
        self.host_alive = false;
        self.lifecycle.controlCenterHidden();
    }
};

fn sessionAssignmentAction(
    session: *const control.SessionRow,
    native: ?presentation_executor.NativeSessionAssignment,
) *const control.Action {
    const assignment = native orelse return &session.assignment_action;
    const actions = if (session.assignment_actions) |*value|
        value
    else
        return &session.assignment_action;
    return switch (assignment) {
        .available => &actions.add,
        .assigned_here => &actions.remove,
        .assigned_elsewhere => &actions.assigned_elsewhere,
        .tab_full => &actions.tab_full,
        .no_managed_tab => &actions.no_managed_tab,
    };
}

fn sessionAssignedHere(
    fallback: bool,
    native: ?presentation_executor.NativeSessionAssignment,
) bool {
    const assignment = native orelse return fallback;
    return switch (assignment) {
        .assigned_here => true,
        else => false,
    };
}

const AgentCatalogView = struct { root: usize, parent: ?usize, key: []const u8, matches: bool, rank: usize };

const RenameTarget = union(enum) {
    agent: struct { owner_host_id: []const u8, endpoint_id: []const u8, thread_id: []const u8 },
    workspace,
    tab: []const u8,
    session: control.SessionIdentity,

    fn clone(self: RenameTarget, allocator: std.mem.Allocator) !RenameTarget {
        return switch (self) {
            .agent => |agent| blk: {
                const owner = try allocator.dupe(u8, agent.owner_host_id);
                errdefer allocator.free(owner);
                const endpoint = try allocator.dupe(u8, agent.endpoint_id);
                errdefer allocator.free(endpoint);
                break :blk .{ .agent = .{ .owner_host_id = owner, .endpoint_id = endpoint, .thread_id = try allocator.dupe(u8, agent.thread_id) } };
            },
            .workspace => .workspace,
            .tab => |id| .{ .tab = try allocator.dupe(u8, id) },
            .session => |identity| blk: {
                const target = try allocator.dupe(u8, identity.execution_target_id);
                errdefer allocator.free(target);
                break :blk .{ .session = .{
                    .execution_target_id = target,
                    .tmux_session_id = try allocator.dupe(u8, identity.tmux_session_id),
                } };
            },
        };
    }

    fn deinit(self: RenameTarget, allocator: std.mem.Allocator) void {
        switch (self) {
            .agent => |agent| {
                allocator.free(agent.owner_host_id);
                allocator.free(agent.endpoint_id);
                allocator.free(agent.thread_id);
            },
            .workspace => {},
            .tab => |id| allocator.free(id),
            .session => |identity| {
                allocator.free(identity.execution_target_id);
                allocator.free(identity.tmux_session_id);
            },
        }
    }
};

const SessionButtonContext = struct {
    allocator: std.mem.Allocator,
    controller: *Controller,
    execution_target_id: []u8,
    tmux_session_id: []u8,
    replacement_popover: ?*gtk.Popover = null,
    replacement_json: ?[]u8 = null,
    context_menu: ?*gtk.Popover = null,
};

const SessionCreateTargetContext = struct {
    allocator: std.mem.Allocator,
    controller: *Controller,
    target_id: []u8,
};

const TabButtonContext = struct {
    folded: bool = false,
    allocator: std.mem.Allocator,
    controller: *Controller,
    tab_id: []u8,
    tab_index: usize,
    tab_count: usize,
    pane_count: usize,
    card: ?*gtk.Widget = null,
    move_popover: ?*gtk.Popover = null,
    delete_popover: ?*gtk.Popover = null,
    actions_popover: ?*gtk.Popover = null,
    move_submitted: bool = false,
    delete_submitted: bool = false,
    delete_confirmation_id: ?[]u8 = null,
};

const PendingPaneActionKind = enum { select, activate, remove };

const PendingPaneAction = union(enum) {
    select: []u8,
    activate: []u8,
    select_then_activate: []u8,
    remove: []u8,
};

const PendingPaneMove = pane_interaction.PaneDrop;

const PaneButtonContext = struct {
    hide: bool = false,
    allocator: std.mem.Allocator,
    controller: *Controller,
    tab_id: []u8,
    pane_id: []u8,
    button: ?*gtk.Button = null,
    context_menu: ?*gtk.Popover = null,
    restart_button: ?*gtk.Button = null,
    remove_button: ?*gtk.Button = null,
    selected: bool = false,
    focused: bool = false,
    hovered: bool = false,

    fn updateRemoveVisibility(self: *PaneButtonContext) void {
        const remove = self.remove_button orelse return;
        remove.as(gtk.Widget).setVisible(@intFromBool(
            layout_policy.paneRemoveVisible(
                self.selected,
                self.focused,
                self.hovered,
            ),
        ));
    }
};

const InboxContext = struct {
    controller: *Controller,
    message_id: []u8,
    revision: u64,
    entry: ?*gtk.Entry,
};

fn appendRow(box: *gtk.Box, first: *gtk.Widget, second: *gtk.Widget) void {
    const row = gtk.Box.new(.horizontal, 7);
    first.setHexpand(1);
    row.append(first);
    row.append(second);
    box.append(row.as(gtk.Widget));
}

fn setEntryText(allocator: std.mem.Allocator, entry: *gtk.Entry, value: []const u8) !void {
    const owned = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(owned);
    entry.as(gtk.Editable).setText(owned);
}

const IconLabelControl = struct {
    content: *gtk.Box,
    image: *gtk.Image,
    text: *gtk.Label,
};

fn iconLabelControl(
    icon_name: [*:0]const u8,
    text_value: [*:0]const u8,
) IconLabelControl {
    const content = gtk.Box.new(.vertical, 1);
    content.as(gtk.Widget).setHalign(.fill);
    content.as(gtk.Widget).setValign(.center);
    content.as(gtk.Widget).setSizeRequest(-1, 44);
    const image = gtk.Image.newFromIconName(icon_name);
    image.as(gtk.Widget).setHalign(.center);
    const text = label(text_value, "caption");
    // Icon controls keep their Rust-owned tooltip/accessibility label; visible
    // text must not impose a four-label minimum on a 200-point controller.
    text.as(gtk.Widget).setVisible(0);
    text.setXalign(0.5);
    content.append(image.as(gtk.Widget));
    content.append(text.as(gtk.Widget));
    return .{
        .content = content,
        .image = image,
        .text = text,
    };
}

fn menuBox() *gtk.Box {
    const box = gtk.Box.new(.vertical, 4);
    setMargins(box.as(gtk.Widget), 8);
    return box;
}

fn menuRowButton(
    icon_name: [*:0]const u8,
    text_value: [*:0]const u8,
) MenuRowButton {
    const button = gtk.Button.new();
    const row = gtk.Box.new(.horizontal, 8);
    const text = label(text_value, "body");
    row.append(
        gtk.Image.newFromIconName(icon_name).as(gtk.Widget),
    );
    row.append(text.as(gtk.Widget));
    button.setChild(row.as(gtk.Widget));
    return .{
        .button = button,
        .text = text,
    };
}

const MenuRowButton = struct {
    button: *gtk.Button,
    text: *gtk.Label,
};

fn listContent(
    allocator: std.mem.Allocator,
    title_text: []const u8,
    subtitle_text: []const u8,
) !*gtk.Box {
    const content = gtk.Box.new(.vertical, 3);
    setMargins(content.as(gtk.Widget), 10);
    const title = label("", "heading");
    const subtitle = label("", "caption");
    try setLabel(allocator, title, title_text);
    try setLabel(allocator, subtitle, subtitle_text);
    subtitle.as(gtk.Widget).addCssClass("dim-label");
    content.append(title.as(gtk.Widget));
    content.append(subtitle.as(gtk.Widget));
    return content;
}

fn ownedLabel(
    allocator: std.mem.Allocator,
    text_value: []const u8,
    css_class: [*:0]const u8,
) !*gtk.Label {
    const text = try allocator.dupeSentinel(u8, text_value, 0);
    defer allocator.free(text);
    return label(text, css_class);
}

fn label(text: [*:0]const u8, css_class: [*:0]const u8) *gtk.Label {
    const result = gtk.Label.new(text);
    result.setXalign(0);
    result.setWrap(1);
    result.as(gtk.Widget).addCssClass(css_class);
    return result;
}

fn setMargins(widget: *gtk.Widget, value: c_int) void {
    widget.setMarginTop(value);
    widget.setMarginBottom(value);
    widget.setMarginStart(value);
    widget.setMarginEnd(value);
}

fn clearBox(box: *gtk.Box) void {
    while (box.as(gtk.Widget).getFirstChild()) |child| box.remove(child);
}

fn detachPopover(popover: ?*gtk.Popover) void {
    const value = popover orelse return;
    value.popdown();
    value.setChild(null);
    value.as(gtk.Widget).unparent();
}

fn clearList(list: *gtk.ListBox) void {
    // GtkListBox also owns the placeholder referenced by the editor. Remove rows only.
    while (list.getRowAtIndex(0)) |row| list.remove(row.as(gtk.Widget));
}

fn setLabel(
    allocator: std.mem.Allocator,
    target: *gtk.Label,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setLabel(text);
}

fn setButtonLabel(
    allocator: std.mem.Allocator,
    target: *gtk.Button,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setLabel(text);
}

fn setWindowTitle(
    allocator: std.mem.Allocator,
    target: *adw.Window,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.as(gtk.Window).setTitle(text);
}

fn setEntryPlaceholder(
    allocator: std.mem.Allocator,
    target: *gtk.Entry,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setPlaceholderText(text);
}

fn setWidgetName(
    allocator: std.mem.Allocator,
    target: *gtk.Widget,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setName(text);
}

fn renderActionButton(
    allocator: std.mem.Allocator,
    button: *gtk.Button,
    action: *const control.Action,
) void {
    setButtonLabel(allocator, button, action.label) catch {};
    button.as(gtk.Widget).setSensitive(@intFromBool(action.enabled));
    const tooltip = action.disabled_reason orelse action.accessibility_label;
    const text = allocator.dupeSentinel(u8, tooltip, 0) catch return;
    defer allocator.free(text);
    button.as(gtk.Widget).setTooltipText(text);
}

fn renderActionState(
    allocator: std.mem.Allocator,
    button: *gtk.Button,
    action: *const control.Action,
) void {
    button.as(gtk.Widget).setSensitive(
        @intFromBool(action.enabled),
    );
    const tooltip = action.disabled_reason orelse
        action.accessibility_label;
    const text = allocator.dupeSentinel(u8, tooltip, 0) catch return;
    defer allocator.free(text);
    button.as(gtk.Widget).setTooltipText(text);
}

fn renderMenuButtonState(
    allocator: std.mem.Allocator,
    button: *gtk.MenuButton,
    action: *const control.Action,
) void {
    button.as(gtk.Widget).setSensitive(
        @intFromBool(action.enabled),
    );
    const tooltip = action.disabled_reason orelse
        action.accessibility_label;
    const text = allocator.dupeSentinel(u8, tooltip, 0) catch return;
    defer allocator.free(text);
    button.as(gtk.Widget).setTooltipText(text);
}

fn renderToggleState(
    allocator: std.mem.Allocator,
    button: *gtk.ToggleButton,
    text_label: *gtk.Label,
    action: *const control.Action,
) void {
    setLabel(allocator, text_label, action.label) catch {};
    button.setActive(@intFromBool(action.selected));
    button.as(gtk.Widget).setSensitive(
        @intFromBool(action.enabled),
    );
    const tooltip = action.disabled_reason orelse
        action.accessibility_label;
    const tooltip_text = allocator.dupeSentinel(
        u8,
        tooltip, 0) catch return;
    defer allocator.free(tooltip_text);
    button.as(gtk.Widget).setTooltipText(tooltip_text);
}

fn renderToggle(
    allocator: std.mem.Allocator,
    button: *gtk.ToggleButton,
    action: *const control.Action,
) void {
    const text = allocator.dupeSentinel(u8, action.label, 0) catch return;
    defer allocator.free(text);
    button.as(gtk.Button).setLabel(text);
    button.setActive(@intFromBool(action.selected));
    button.as(gtk.Widget).setSensitive(@intFromBool(action.enabled));
    const tooltip = action.disabled_reason orelse action.accessibility_label;
    const tooltip_text = allocator.dupeSentinel(u8, tooltip, 0) catch return;
    defer allocator.free(tooltip_text);
    button.as(gtk.Widget).setTooltipText(tooltip_text);
}

fn connect(
    button: *gtk.Button,
    comptime Context: type,
    callback: *const fn (*gtk.Button, *Context) callconv(.c) void,
    context: *Context,
) void {
    _ = gtk.Button.signals.clicked.connect(button, *Context, callback, context, .{});
}
