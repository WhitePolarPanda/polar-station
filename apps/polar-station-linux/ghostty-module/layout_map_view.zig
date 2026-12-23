//! Layout card composition shared by Control Center and Workspace Settings.
const std = @import("std");
const glib = @import("glib");
const InputBar = @import("input_bar.zig").InputBar;
const gtk = @import("gtk");
const gobject = @import("gobject");
const control = @import("control_center/model.zig");
const layout_policy = @import("control_center/layout_policy.zig");

pub fn updateFoldedHeader(allocator: std.mem.Allocator, button: *gtk.Button, count: usize, expanded: bool) void {
    button.as(gtk.Widget).setVisible(@intFromBool(count != 0));
    if (count == 0) return;
    const caption = std.fmt.allocPrintSentinel(allocator, "{s}  Folded  {d}", .{
        if (expanded) "⌄" else "›", count,
    }, 0) catch return;
    defer allocator.free(caption);
    button.setLabel(caption);
    button.as(gtk.Widget).setTooltipText(if (expanded) "Collapse folded Tabs" else "Expand folded Tabs");
}

pub fn newExpandedCards() *gtk.FlowBox {
    const cards = gtk.FlowBox.new();
    cards.setSelectionMode(.none);
    cards.setHomogeneous(1);
    cards.setColumnSpacing(layout_policy.expanded_layout_gap);
    cards.setRowSpacing(layout_policy.expanded_layout_gap);
    cards.setMinChildrenPerLine(1);
    cards.setMaxChildrenPerLine(1);
    cards.as(gtk.Widget).addCssClass("polar-station-expanded-cards");
    return cards;
}

pub fn applyExpandedCardColumns(cards: *gtk.FlowBox, width: c_int) void {
    var count: usize = 0;
    var child = cards.as(gtk.Widget).getFirstChild();
    while (child) |item| : (child = item.getNextSibling()) count += 1;
    setExpandedCardColumns(cards, width, count);
}

pub fn setExpandedCardColumns(cards: *gtk.FlowBox, width: c_int, count: usize) void {
    const columns = layout_policy.expandedLayoutColumnCount(width, count);
    // FlowBox normally wraps at the largest card's natural width.
    if (cards.getMinChildrenPerLine() != columns) cards.setMinChildrenPerLine(columns);
    if (cards.getMaxChildrenPerLine() != columns) cards.setMaxChildrenPerLine(columns);
}

pub const Body = struct {
    widget: *gtk.Widget,
    grid: ?*gtk.Grid,
    display_mode: control.DisplayMode,
    row_span: usize,

    pub fn updateGeometry(self: Body, width: c_int) void {
        self.widget.setSizeRequest(-1, layout_policy.scaledTabBodyHeight(self.display_mode, self.row_span, width));
        if (self.grid) |grid| {
            const gap: c_uint = @intCast(layout_policy.scaledPaneGridGap(width));
            grid.setColumnSpacing(gap);
            grid.setRowSpacing(gap);
        }
    }
};

pub const Card = struct {
    root: *gtk.Box,
    select: *gtk.Button,
    tab_number: *gtk.Label,
    actions: *gtk.Box,
    move_earlier: *gtk.Button,
    move_later: *gtk.Button,
    body: Body,
    visibility: [9]struct { button: *gtk.Button, id: []const u8, hidden: bool } = undefined,
    visibility_count: usize = 0,
    tiles: [9]PaneButtonRef = undefined,
    count: usize = 0,

    pub fn updateGeometry(self: *const Card, width: c_int) void {
        self.body.updateGeometry(width);
        for (self.tiles[0..self.count]) |pane| pane.updateDensity(width);
    }
};

pub fn setTabNumber(badge: *gtk.Label, display_number: ?usize) void {
    badge.as(gtk.Widget).setVisible(@intFromBool(display_number != null));
    const number = display_number orelse return;
    var buffer: [24]u8 = undefined;
    const caption = std.mem.printSentinel(&buffer, "{d}", .{number}, 0) catch unreachable;
    if (!std.mem.eql(u8, std.mem.span(badge.getLabel()), caption)) badge.setLabel(caption);
}

pub fn makeTabCard(
    allocator: std.mem.Allocator,
    tab: *const control.Tab,
    tab_index: usize,
    tab_count: usize,
    display_number: ?usize,
    map_width: c_int,
    saved_bindings: ?[]const []const u8,
) !Card {
    const display_mode = tab.display_mode;
    var visual_storage: [9][]const u8 = undefined;
    if (tab.panes.len > visual_storage.len) return error.InvalidPaneCount;
    const ordered = if (tab.visual_pane_ids.len == tab.panes.len)
        tab.visual_pane_ids
    else blk: {
        for (tab.panes, 0..) |pane, index| visual_storage[index] = pane.id;
        break :blk visual_storage[0..tab.panes.len];
    };
    var visible_ids: [9][]const u8 = undefined;
    var visible_count: usize = 0;
    for (ordered) |id| {
        for (tab.panes) |pane| {
            if (!std.mem.eql(u8, pane.id, id)) continue;
            if (saved_bindings == null) if (pane.choice) |choice| {
                if (choice.hidden) break;
            };
            visible_ids[visible_count] = id;
            visible_count += 1;
            break;
        }
    }
    const visual = visible_ids[0..visible_count];
    var rows: usize = 1;
    var columns: usize = 1;
    var placements: [9]layout_policy.GridPlacement = undefined;
    for (visual, 0..) |id, index| {
        const placement = try layout_policy.gridPlacementForMapWidth(visual, display_mode, id, map_width);
        placements[index] = placement;
        rows = @max(rows, @as(usize, @intCast(placement.row + placement.row_span)));
        columns = @max(columns, @as(usize, @intCast(placement.column + placement.column_span)));
    }
    const card_layout = layout_policy.tabCardLayoutForMapWidth(display_mode, rows, columns, map_width);
    const card = gtk.Box.new(.vertical, layout_policy.tab_header_body_spacing);
    // The list owns outer spacing; card margins must not duplicate it.
    card.as(gtk.Widget).addCssClass("card");
    card.as(gtk.Widget).setHalign(.fill);
    card.as(gtk.Widget).setHexpand(
        @intFromBool(card_layout.card_hexpand),
    );
    card.as(gtk.Widget).setValign(.start);
    card.as(gtk.Widget).setVexpand(
        @intFromBool(card_layout.card_vexpand),
    );
    if (tab.selected) card.as(gtk.Widget).addCssClass("polar-tab-selected");
    const header = gtk.Box.new(.horizontal, 4);
    header.as(gtk.Widget).addCssClass("polar-tab-header");
    const header_actions = gtk.Box.new(.horizontal, 4);
    if (tab.selected) header.as(gtk.Widget).addCssClass("polar-tab-selected-header");
    header.as(gtk.Widget).setSizeRequest(
        -1,
        card_layout.header_height,
    );
    const tab_selection = gtk.ToggleButton.new();
    tab_selection.setActive(@intFromBool(tab.selected));
    const select = tab_selection.as(gtk.Button);
    select.setCanShrink(1);
    select.as(gtk.Widget).setHexpand(1);
    const title_box = gtk.Box.new(.horizontal, 5);
    const badge = label("", "caption");
    badge.as(gtk.Widget).addCssClass("polar-tab-number");
    badge.as(gtk.Widget).addCssClass("accent");
    title_box.append(badge.as(gtk.Widget));
    setTabNumber(badge, display_number);
    const title_z = try allocator.dupeSentinel(u8, tab.title, 0);
    defer allocator.free(title_z);
    const title_label = label(title_z, "heading");
    title_label.setEllipsize(.end);
    title_label.setMaxWidthChars(1);
    title_box.append(title_label.as(gtk.Widget));
    select.setChild(title_box.as(gtk.Widget));
    try setWidgetName(allocator, select.as(gtk.Widget), tab.id);
    select.as(gtk.Widget).addCssClass("flat");
    select.as(gtk.Widget).setTooltipText(if (tab.selected) "Current Tab" else "Select Tab");
    const pane_count_text = if (visible_count == tab.panes.len)
        try std.fmt.allocPrint(allocator, "{d}", .{tab.panes.len})
    else
        try std.fmt.allocPrint(allocator, "{d} / {d}", .{ visible_count, tab.panes.len });
    defer allocator.free(pane_count_text);
    const pane_count = label("", "caption");
    pane_count.setWrap(0);
    pane_count.setEllipsize(.end);
    pane_count.as(gtk.Widget).addCssClass("dim-label");
    try setLabel(allocator, pane_count, pane_count_text);
    header.append(gtk.Image.newFromIconName(if (display_mode == .monitor) "view-grid-symbolic" else "view-dual-symbolic").as(gtk.Widget));
    header.append(select.as(gtk.Widget));
    header.append(header_actions.as(gtk.Widget));
    header_actions.append(pane_count.as(gtk.Widget));
    const move_earlier = gtk.Button.newFromIconName("go-up-symbolic");
    const move_later = gtk.Button.newFromIconName("go-down-symbolic");
    move_earlier.as(gtk.Widget).setSensitive(@intFromBool(tab_index > 0));
    move_later.as(gtk.Widget).setSensitive(@intFromBool(tab_index + 1 < tab_count));
    move_earlier.as(gtk.Widget).setTooltipText("Move Up");
    move_later.as(gtk.Widget).setTooltipText("Move Down");
    move_earlier.as(gtk.Widget).addCssClass("flat");
    move_later.as(gtk.Widget).addCssClass("flat");
    header_actions.prepend(move_later.as(gtk.Widget));
    header_actions.prepend(move_earlier.as(gtk.Widget));
    card.append(header.as(gtk.Widget));

    var result: Card = .{
        .root = card,
        .select = select,
        .tab_number = badge,
        .actions = header_actions,
        .move_earlier = move_earlier,
        .move_later = move_later,
        .body = undefined,
    };
    if (tab.panes.len == 0) {
        const empty = gtk.Box.new(.vertical, 5);
        setMargins(empty.as(gtk.Widget), 18);
        empty.as(gtk.Widget).addCssClass("view");
        empty.as(gtk.Widget).setSizeRequest(-1, card_layout.body_height);
        empty.append(label(if (saved_bindings == null) "Add a Session to this Tab" else "Drop a Pane here", "heading").as(gtk.Widget));
        if (saved_bindings == null) {
            empty.append(label("This empty Tab is a quiet Session assignment target.", "dim-label").as(gtk.Widget));
        }
        card.append(empty.as(gtk.Widget));
        result.body = .{ .widget = empty.as(gtk.Widget), .grid = null, .display_mode = display_mode, .row_span = rows };
        return result;
    }

    const grid = gtk.Grid.new();
    const scaled_gap: c_uint = @intCast(
        layout_policy.scaledPaneGridGap(map_width),
    );
    grid.setColumnSpacing(scaled_gap);
    grid.setRowSpacing(scaled_gap);
    grid.setColumnHomogeneous(1);
    grid.setRowHomogeneous(1);
    grid.as(gtk.Widget).setHalign(.fill);
    grid.as(gtk.Widget).setHexpand(
        @intFromBool(card_layout.grid_hexpand),
    );
    grid.as(gtk.Widget).setValign(.start);
    grid.as(gtk.Widget).setVexpand(
        @intFromBool(card_layout.grid_vexpand),
    );
    grid.as(gtk.Widget).setSizeRequest(-1, card_layout.body_height);

    card.append(grid.as(gtk.Widget));
    result.body = .{ .widget = grid.as(gtk.Widget), .grid = grid, .display_mode = display_mode, .row_span = rows };
    for (visual, placements[0..visual.len]) |id, placement| {
        const index = for (tab.panes, 0..) |pane, index| {
            if (std.mem.eql(u8, pane.id, id)) break index;
        } else return error.UnknownPane;
        const pane_ref = try makePaneTile(allocator, tab, &tab.panes[index], card_layout, placement.column_span, @intCast(columns), if (saved_bindings) |bindings| bindings[index] else null);
        pane_ref.updateDensity(map_width);
        const cell = if (saved_bindings == null) blk: {
            const overlay = gtk.Overlay.new();
            overlay.setChild(pane_ref.tile);
            overlay.as(gtk.Widget).addCssClass("station-visible-pane");
            const toggle = addVisibility(&result, tab.panes[index].choice orelse return error.InvalidPane);
            toggle.setHalign(.end);
            toggle.setValign(.start);
            overlay.addOverlay(toggle);
            break :blk overlay.as(gtk.Widget);
        } else pane_ref.tile;
        grid.attach(cell, placement.column, placement.row, placement.column_span, placement.row_span);
        result.tiles[result.count] = pane_ref;
        result.count += 1;
    }
    if (saved_bindings == null) for (tab.panes) |pane| {
        const choice = pane.choice orelse continue;
        if (!choice.hidden) continue;
        const line = gtk.Box.new(.horizontal, 5);
        line.append(label("Hidden", "caption").as(gtk.Widget));
        const icon = InputBar.paneIcon();
        InputBar.setPaneIcon(icon, choice.icon_path);
        line.append(icon.as(gtk.Widget));
        const title = try ownedLabel(allocator, choice.label, "body");
        title.setEllipsize(.middle);
        title.setXalign(0);
        title.as(gtk.Widget).setHexpand(1);
        line.append(title.as(gtk.Widget));
        line.append(addVisibility(&result, choice));
        card.append(line.as(gtk.Widget));
    };
    return result;
}

fn addVisibility(card: *Card, choice: control.PaneChoice) *gtk.Widget {
    const button = gtk.Button.newFromIconName(if (choice.hidden) "view-conceal-symbolic" else "view-reveal-symbolic");
    const widget = button.as(gtk.Widget);
    widget.addCssClass("flat");
    widget.addCssClass("station-pane-visibility");
    widget.setSensitive(@intFromBool(choice.can_toggle));
    @import("form_controls.zig").describeIconButton(widget, choice.visibility_label);
    card.visibility[card.visibility_count] = .{ .button = button, .id = choice.id, .hidden = !choice.hidden };
    card.visibility_count += 1;
    return widget;
}

fn makePaneTile(
    allocator: std.mem.Allocator,
    tab: *const control.Tab,
    pane: *const control.Pane,
    card_layout: layout_policy.TabCardLayout,
    column_span: c_int,
    total_columns: c_int,
    saved_binding: ?[]const u8,
) !PaneButtonRef {
    const tile = gtk.Box.new(.vertical, 4);
    tile.as(gtk.Widget).setHexpand(
        @intFromBool(card_layout.pane_tile_hexpand),
    );
    tile.as(gtk.Widget).setVexpand(
        @intFromBool(card_layout.pane_tile_vexpand),
    );
    tile.as(gtk.Widget).addCssClass("card");
    if (pane.selected) tile.as(gtk.Widget).addCssClass("pane-selected");
    const button = gtk.Button.new();
    button.setCanShrink(1);
    button.as(gtk.Widget).addCssClass("polar-station-pane-action");
    try setWidgetName(allocator, button.as(gtk.Widget), pane.id);
    button.as(gtk.Widget).setHexpand(1);
    button.as(gtk.Widget).setVexpand(1);
    button.as(gtk.Widget).addCssClass("flat");
    const content = gtk.Box.new(.vertical, 2);
    content.as(gtk.Widget).setMarginTop(
        layout_policy.pane_tile_vertical_padding,
    );
    content.as(gtk.Widget).setMarginBottom(
        layout_policy.pane_tile_vertical_padding,
    );
    content.as(gtk.Widget).setMarginStart(
        layout_policy.pane_tile_horizontal_padding,
    );
    content.as(gtk.Widget).setMarginEnd(
        layout_policy.pane_tile_horizontal_padding,
    );
    const choice = pane.choice orelse return error.InvalidPane;
    const primary = gtk.Box.new(.horizontal, 4);
    const identity = gtk.Box.new(.horizontal, 3);
    const number_text = try std.fmt.allocPrint(allocator, "{d}", .{choice.number});
    defer allocator.free(number_text);
    const number = try ownedLabel(allocator, number_text, "heading");
    number.setWrap(0);
    number.setXalign(0.5);
    const icon = InputBar.paneIcon();
    InputBar.setPaneIcon(icon, choice.icon_path);
    identity.append(number.as(gtk.Widget));
    identity.append(icon.as(gtk.Widget));
    primary.append(identity.as(gtk.Widget));
    const status = label("●", "caption");
    status.as(gtk.Widget).addCssClass(
        if (pane.transport_status == .online and pane.session_presence != .ended) "success" else "error",
    );
    const session = label("", "heading");
    session.setWrap(0);
    session.setWidthChars(1);
    session.setEllipsize(.end);
    session.as(gtk.Widget).setHexpand(1);
    try setLabel(allocator, session, choice.title);
    const source = label("", "caption");
    source.setWrap(0);
    source.setWidthChars(1);
    source.as(gtk.Widget).setHexpand(0);
    source.setEllipsize(.end);
    source.as(gtk.Widget).addCssClass("dim-label");
    if (choice.host) |host| try setLabel(allocator, source, host);
    const project = label("", "caption");
    if (choice.project) |folder| {
        const suffix = try std.fmt.allocPrint(allocator, "·  {s}", .{folder});
        defer allocator.free(suffix);
        try setLabel(allocator, project, suffix);
    }
    project.setWrap(0);
    project.setEllipsize(.end);
    project.as(gtk.Widget).addCssClass("dim-label");
    const secondary = gtk.Box.new(.horizontal, 5);
    secondary.append(source.as(gtk.Widget));
    secondary.append(project.as(gtk.Widget));
    primary.append(session.as(gtk.Widget));
    if (pane.session_presence == .ended) {
        const ended = label("Ended", "caption");
        ended.setWrap(0);
        ended.setEllipsize(.end);
        ended.as(gtk.Widget).addCssClass("error");
        secondary.prepend(ended.as(gtk.Widget));
    }
    primary.append(status.as(gtk.Widget));
    content.append(primary.as(gtk.Widget));
    const short_title = try ownedLabel(allocator, choice.title, "caption-heading");
    short_title.setWrap(0);
    short_title.setEllipsize(.end);
    content.append(short_title.as(gtk.Widget));
    content.append(secondary.as(gtk.Widget));
    const attention = paneAttentionStateLabel(
        allocator,
        pane.attention,
    ) catch null;
    if (attention) |value| content.append(value.as(gtk.Widget));
    button.setChild(content.as(gtk.Widget));
    if (pane.attention.state.isRed()) {
        tile.as(gtk.Widget).addCssClass("pane-alert");
    } else if (pane.attention.state.isOrange()) {
        tile.as(gtk.Widget).addCssClass("pane-review");
    } else if (pane.attention.state == .working) {
        tile.as(gtk.Widget).addCssClass("pane-working");
    }
    const pane_ref: PaneButtonRef = .{
        .identity = identity,
        .title = session,
        .short_title = short_title,
        .secondary = secondary,
        .project = project,
        .has_source = choice.host != null or pane.session_presence == .ended,
        .terminal = pane.content == null,
        .pane_id = pane.id,
        .tile = tile.as(gtk.Widget),
        .button = button,
        .content = content,
        .status = status,
        .attention = attention,
        .attention_visible = pane.attention.state != .idle and pane.attention.state != .unknown,
        .column_span = column_span,
        .total_columns = total_columns,
    };
    var scratch = std.heap.ArenaAllocator.init(allocator);
    defer scratch.deinit();
    const a = scratch.allocator();
    const kind = try a.dupe(u8, choice.kind);
    if (kind.len != 0) kind[0] = std.ascii.toUpper(kind[0]);
    const shortcut = if (tab.selected and saved_binding == null)
        try std.fmt.allocPrint(a, "    Ctrl + Shift + {d}", .{choice.number})
    else "";
    var lines: std.ArrayList([]const u8) = .empty;
    try lines.append(a, try std.fmt.allocPrint(a, "{d}  {s}{s}", .{choice.number, kind, shortcut}));
    try lines.append(a, choice.title);
    if (choice.host) |host| try lines.append(a, try std.fmt.allocPrint(a, "Host    {s}", .{host}));
    if (choice.cwd) |cwd| try lines.append(a, try std.fmt.allocPrint(a, "Directory    {s}", .{cwd}));
    if (choice.updated_at) |time| {
        if (glib.DateTime.newFromUnixLocal(time)) |date| {
            defer date.unref();
            if (date.format("%Y-%m-%d %H:%M")) |stamp| {
                defer glib.free(stamp);
                try lines.append(a, try std.fmt.allocPrint(a, "Updated    {s}", .{std.mem.span(stamp)}));
            }
        }
    }
    if (pane.content == null) try lines.append(a, if (pane.session_presence == .ended) "Session ended" else switch (pane.transport_status) {
        .online => "Connected",
        .offline => "Disconnected",
        .recovering => "Reconnecting",
    });
    if (pane_ref.attention_visible) if (attention) |value| try lines.append(a, std.mem.span(value.getLabel()));
    if (saved_binding) |binding| try lines.append(a, binding);
    const bubble = gtk.Box.new(.vertical, 4);
    for (lines.items, 0..) |line, index| {
        const text = try ownedLabel(a, line, if (index == 1) "heading" else "body");
        text.setMaxWidthChars(48);
        text.setWrapMode(.word_char);
        if (index == 0) {
            const heading = gtk.Box.new(.horizontal, 4);
            const glyph = InputBar.paneIcon();
            InputBar.setPaneIcon(glyph, choice.icon_path);
            heading.append(glyph.as(gtk.Widget));
            heading.append(text.as(gtk.Widget));
            bubble.append(heading.as(gtk.Widget));
        } else bubble.append(text.as(gtk.Widget));
    }
    if (choice.preview) |preview| {
        bubble.append(label("Thread preview", "caption-heading").as(gtk.Widget));
        const snippet = try ownedLabel(a, preview, "body");
        snippet.setMaxWidthChars(42);
        snippet.setWrapMode(.word_char);
        snippet.setLines(2);
        snippet.setEllipsize(.end);
        bubble.append(snippet.as(gtk.Widget));
        try lines.append(a, "Thread preview");
        try lines.append(a, preview);
    }
    const accessible = try std.mem.joinZ(a, "\n", lines.items);
    button.as(gtk.Accessible).updateProperty(.label, accessible.ptr, @as(c_int, -1));
    _ = bubble.as(gobject.Object).refSink();
    button.as(gtk.Widget).setHasTooltip(1);
    _ = gtk.Widget.signals.query_tooltip.connect(button.as(gtk.Widget), *gtk.Box, showPaneDetails, bubble, .{ .destroyData = releasePaneDetails });
    tile.append(button.as(gtk.Widget));
    return pane_ref;
}

fn showPaneDetails(_: *gtk.Widget, _: c_int, _: c_int, _: c_int, tooltip: *gtk.Tooltip, bubble: *gtk.Box) callconv(.c) c_int {
    tooltip.setCustom(bubble.as(gtk.Widget));
    return 1;
}

fn releasePaneDetails(bubble: *gtk.Box) callconv(.c) void {
    bubble.as(gobject.Object).unref();
}

pub const PaneButtonRef = struct {
    identity: *gtk.Box,
    title: *gtk.Label,
    short_title: *gtk.Label,
    secondary: *gtk.Box,
    project: *gtk.Label,
    has_source: bool,
    terminal: bool,
    pane_id: []const u8,
    tile: *gtk.Widget,
    button: *gtk.Button,
    content: *gtk.Box,
    status: *gtk.Label,
    attention: ?*gtk.Label,
    attention_visible: bool,
    column_span: c_int,
    total_columns: c_int,

    pub fn updateDensity(self: PaneButtonRef, map_width: c_int) void {
        const gap = layout_policy.scaledPaneGridGap(map_width);
        const available = layout_policy.layoutMapPaneBodyWidth(map_width) - gap * (self.total_columns - 1);
        const slot_width = @divTrunc(available * self.column_span, self.total_columns);
        self.fit(slot_width);
    }

    pub fn fitExpanded(self: PaneButtonRef, card_width: c_int) void {
        const gap = layout_policy.pane_grid_gap;
        const available = card_width - (self.total_columns - 1) * gap;
        self.fit(@divTrunc(available * self.column_span, self.total_columns));
    }

    fn fit(self: PaneButtonRef, slot_width: c_int) void {
        const compact = slot_width < 79;
        const stacked = slot_width < 50;
        self.identity.as(gtk.Orientable).setOrientation(if (stacked) .vertical else .horizontal);
        self.identity.as(gtk.Widget).setHalign(if (compact) .center else .start);
        self.content.as(gtk.Widget).setHalign(if (compact) .center else .fill);
        self.content.as(gtk.Widget).setValign(if (compact) .center else .start);
        self.title.as(gtk.Widget).setVisible(@intFromBool(slot_width >= 140));
        self.short_title.as(gtk.Widget).setVisible(@intFromBool(!compact and slot_width < 140));
        self.secondary.as(gtk.Widget).setVisible(@intFromBool(!compact and self.has_source));
        self.project.as(gtk.Widget).setVisible(@intFromBool(slot_width >= 204));
        const padding: c_int = if (compact) 2 else layout_policy.pane_tile_horizontal_padding;
        self.content.as(gtk.Widget).setMarginStart(padding);
        self.content.as(gtk.Widget).setMarginEnd(padding);
        self.content.as(gtk.Widget).setMarginTop(if (compact) 2 else layout_policy.pane_tile_vertical_padding);
        self.content.as(gtk.Widget).setMarginBottom(if (compact) 2 else layout_policy.pane_tile_vertical_padding);
        self.status.as(gtk.Widget).setVisible(@intFromBool(!compact and self.terminal));
        if (self.attention) |attention| attention.as(gtk.Widget).setVisible(@intFromBool(slot_width >= 140 and self.attention_visible));
    }
};

fn paneAttentionStateLabel(
    allocator: std.mem.Allocator,
    attention: control.SessionAttention,
) !*gtk.Label {
    const text: []const u8 = switch (attention.state) {
        .idle, .unknown => "",
        .working => "Working",
        .review_ready => "Review ready",
        .needs_attention => "Needs attention",
        .approval_required => "Approval required",
        .decision_required => "Decision required",
        .permission_required => "Permission required",
        .failed => "Failed",
    };
    const result = try ownedLabel(allocator, text, "caption");
    result.as(gtk.Widget).addCssClass(switch (attention.state) {
        .approval_required,
        .decision_required,
        .permission_required,
        .failed,
        => "error",
        .review_ready, .needs_attention => "warning",
        .working => "accent",
        .idle, .unknown => "dim-label",
    });
    result.setEllipsize(.end);
    result.as(gtk.Widget).setVisible(
        @intFromBool(attention.state != .idle and attention.state != .unknown),
    );
    return result;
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

fn setWidgetName(
    allocator: std.mem.Allocator,
    target: *gtk.Widget,
    value: []const u8,
) !void {
    const text = try allocator.dupeSentinel(u8, value, 0);
    defer allocator.free(text);
    target.setName(text);
}
