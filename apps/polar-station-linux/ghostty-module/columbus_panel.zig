//! Native components shared by draft, results, refinement and saved search pages.
const gtk = @import("gtk");

pub fn actionFlow() *gtk.FlowBox {
    const flow = gtk.FlowBox.new();
    flow.setSelectionMode(.none);
    flow.setMinChildrenPerLine(1);
    flow.setMaxChildrenPerLine(3);
    flow.setColumnSpacing(6);
    return flow;
}

pub const Navigation = struct {
    root: *gtk.FlowBox,
    search: *gtk.Button,
    saved: *gtk.Button,
    explorer: *gtk.ToggleButton,

    pub fn init() Navigation {
        const root = actionFlow();
        const tabs = gtk.Box.new(.horizontal, 8);
        const search = gtk.Button.newWithLabel("Search");
        const saved = gtk.Button.newWithLabel("Saved results");
        for ([_]*gtk.Button{ search, saved }) |tab| {
            tab.as(gtk.Widget).addCssClass("flat");
            tabs.append(tab.as(gtk.Widget));
        }
        search.as(gtk.Widget).addCssClass("search-destination");
        tabs.as(gtk.Widget).setHexpand(1);
        root.insert(tabs.as(gtk.Widget), -1);
        const explorer = gtk.ToggleButton.new();
        explorer.as(gtk.Button).setLabel("Idea Explorer");
        explorer.as(gtk.Widget).addCssClass("flat");
        root.insert(explorer.as(gtk.Widget), -1);
        return .{ .root = root, .search = search, .saved = saved, .explorer = explorer };
    }
};
