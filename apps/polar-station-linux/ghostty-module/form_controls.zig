//! Native label measurement only; the original models/factories still own choices.
const gtk = @import("gtk");
const gobject = @import("gobject");

pub fn wrapCaption(child: ?*gtk.Widget) void {
    if (child) |widget| if (gobject.ext.cast(gtk.Label, widget.as(gobject.Object))) |caption| {
        caption.setWrap(1);
        caption.setWrapMode(.word_char);
    };
}

/// GTK 4.22's default StringList factory binds an unwrapped Label inside a Box.
/// Run after that bind; retain its string/expression mapping and selected checkmark.
pub fn wrapDropDown(control: *gtk.DropDown) void {
    bindCaption(control.getFactory(), captionBound);
}

pub fn wrapPathDropDown(control: *gtk.DropDown) void {
    const current = control.getFactory();
    const menu = control.getListFactory();
    bindCaption(current, pathBound);
    if (menu != current) bindCaption(menu, pathBound);
}

fn bindCaption(base: ?*gtk.ListItemFactory, callback: anytype) void {
    const list_factory = base orelse return;
    const factory = gobject.ext.cast(gtk.SignalListItemFactory, list_factory.as(gobject.Object)) orelse return;
    _ = gtk.SignalListItemFactory.signals.bind.connect(factory, ?*anyopaque, callback, null, .{});
}

fn captionWidget(object: *gobject.Object) ?*gtk.Widget {
    const item = gobject.ext.cast(gtk.ListItem, object) orelse return null;
    const box = item.getChild() orelse return null;
    return box.getFirstChild();
}

fn captionBound(_: *gtk.SignalListItemFactory, object: *gobject.Object, _: ?*anyopaque) callconv(.c) void {
    wrapCaption(captionWidget(object));
}

fn pathBound(_: *gtk.SignalListItemFactory, object: *gobject.Object, _: ?*anyopaque) callconv(.c) void {
    const widget = captionWidget(object) orelse return;
    const label = gobject.ext.cast(gtk.Label, widget.as(gobject.Object)) orelse return;
    wrapCaption(widget);
    label.setMaxWidthChars(54);
    label.setLines(3);
    label.setEllipsize(.end);
    widget.setTooltipText(label.getText());
}

/// CheckButton.getChild() intentionally returns null for its built-in label.
/// Preserve that original label and its mnemonic/accessibility relationship.
pub fn wrapCheck(control:*gtk.CheckButton) void {
    var child=control.as(gtk.Widget).getFirstChild();
    while(child) |widget| : (child=widget.getNextSibling()) wrapCaption(widget);
}

pub fn describeIconButton(widget: *gtk.Widget, title: [:0]const u8) void {
    var properties = [_]gtk.AccessibleProperty{.label};
    var values = [_]@import("gobject").Value{@import("std").mem.zeroes(@import("gobject").Value)};
    gtk.AccessibleProperty.initValue(.label, &values[0]);
    defer values[0].unset();
    values[0].setString(title);
    widget.as(gtk.Accessible).updatePropertyValue(1, &properties, &values);
    widget.setTooltipText(title);
}
