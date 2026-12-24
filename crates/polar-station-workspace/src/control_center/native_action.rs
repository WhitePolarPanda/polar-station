//! Stateless policy for resolved Ghostty actions. No native catalog or geometry.
use super::action::{WorkspaceLifecycleDecision, WorkspaceLifecycleInput};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum TabGroupAction {
    Fold { index: usize },
    Restore { index: usize, placement: Option<TabGroupPlacement> },
    Toggle,
    Previous,
    Next,
}

#[derive(Deserialize)]
pub struct TabGroupPlacement {
    neighbor: usize,
    after: bool,
}

#[derive(Serialize)]
pub struct TabGroupDecision {
    pub selected: usize,
    pub expanded: bool,
    pub folded: Option<bool>,
    pub insert_index: Option<usize>,
}

/// Ordinals are indexed by the saved slot, independent of the visible order.
/// A preview belongs to the selection, never to the saved disclosure state.
pub fn visible_numbers(
    folded: &[bool],
    expanded: bool,
    selected: Option<usize>,
) -> Vec<Option<usize>> {
    let mut numbers = vec![None; folded.len()];
    let mut next = 1;
    for group in [false, true] {
        for (index, (&member, number)) in folded.iter().zip(&mut numbers).enumerate() {
            if member == group && (!member || expanded || selected == Some(index)) {
                *number = Some(next);
                next += 1;
            }
        }
    }
    numbers
}

#[derive(Deserialize)]
pub struct ListTab {
    id: String,
    title: String,
    folded: bool,
}

#[derive(Serialize)]
pub struct TabListRow<'a> {
    id: &'a str,
    title: &'a str,
    folded: bool,
    number: Option<usize>,
    selected: bool,
    can_toggle: bool,
    up: Option<usize>,
    down: Option<usize>,
}

/// Compute neighbours before filtering so search never changes reorder semantics.
pub fn tab_list<'a>(
    tabs: &'a [ListTab],
    selected: &str,
    expanded: bool,
    query: &str,
) -> Vec<TabListRow<'a>> {
    let flags: Vec<_> = tabs.iter().map(|t| t.folded).collect();
    let current = tabs.iter().position(|t| t.id == selected);
    let numbers = visible_numbers(&flags, expanded, current);
    let query = query.trim().to_lowercase();
    let mut rows = Vec::with_capacity(tabs.len());
    for folded in [false, true] {
        let group: Vec<_> = tabs.iter().enumerate().filter(|(_, t)| t.folded == folded).collect();
        for (position, &(index, tab)) in group.iter().enumerate() {
            if !query.is_empty() && !tab.title.to_lowercase().contains(&query) {
                continue;
            }
            rows.push(TabListRow {
                id: &tab.id,
                title: &tab.title,
                folded,
                number: numbers[index],
                selected: current == Some(index),
                can_toggle: folded || group.len() > 1,
                up: position.checked_sub(1).map(|i| group[i].0),
                down: group.get(position + 1).map(|(i, _)| *i),
            });
        }
    }
    rows
}

pub fn tab_group(
    folded: &[bool],
    selected: usize,
    expanded: bool,
    action: TabGroupAction,
) -> Result<TabGroupDecision, String> {
    let len = folded.len();
    let Some(&selected_is_folded) = folded.get(selected) else {
        return Err("The selected Tab is no longer available.".into());
    };
    let ordinary = folded.iter().filter(|&&is_folded| !is_folded).count();
    let cycle = |previous: bool| {
        (1..=len)
            .map(|step| (selected + if previous { len - step } else { step }) % len)
            .find(|&candidate| !folded[candidate])
            .unwrap_or(selected)
    };
    let mut decision = TabGroupDecision {
        selected,
        expanded,
        folded: None,
        insert_index: None,
    };
    match action {
        TabGroupAction::Previous => decision.selected = cycle(true),
        TabGroupAction::Next => decision.selected = cycle(false),
        TabGroupAction::Fold { index } if folded.get(index) == Some(&false) && ordinary > 1 => {
            decision.folded = Some(true);
            if selected == index {
                decision.selected = cycle(false);
            }
        }
        TabGroupAction::Restore { index, placement } if folded.get(index) == Some(&true) => {
            if let Some(placement) = placement {
                if folded.get(placement.neighbor) != Some(&false) {
                    return Err("Drop next to an available ordinary Tab.".into());
                }
                let neighbor_after_removal = placement.neighbor - usize::from(index < placement.neighbor);
                decision.insert_index = Some(neighbor_after_removal + usize::from(placement.after));
            }
            decision.folded = Some(false);
            decision.expanded &= len - ordinary > 1;
        }
        TabGroupAction::Toggle if ordinary < len => {
            decision.expanded = !expanded;
            if expanded && selected_is_folded {
                decision.selected = cycle(false);
            }
        }
        _ => {}
    }
    Ok(decision)
}

pub(super) fn decide(input: &WorkspaceLifecycleInput) -> WorkspaceLifecycleDecision {
    let mut result = WorkspaceLifecycleDecision {
        effect: "unhandled".into(),
        selected: input.selected.clone(),
        error: None,
        can_archive: false,
    };
    let action = input.action.strip_prefix("native.").unwrap_or_default();
    let structural = matches!(
        action,
        "new_tab"
            | "close_tab"
            | "close_other_tabs"
            | "close_right_tabs"
            | "close_all_tabs"
            | "rename_tab"
            | "move_tab"
            | "close_pane"
    );
    let disabled = matches!(
        action,
        "split"
            | "resize_split"
            | "equalize_splits"
            | "zoom_split"
            | "undo"
            | "redo"
            | "merge_windows"
            | "reopen_tab"
    );
    if !structural && !disabled {
        return result;
    }
    let unavailable = input
        .bound
        .as_ref()
        .is_none_or(|id| !input.ids.contains(id) || input.archived.contains(id))
        || input.tab_count == 0
        || (action != "new_tab" && input.tab_index.is_none_or(|index| index >= input.tab_count))
        || (action == "close_other_tabs" && input.tab_count <= 1)
        || (action == "close_right_tabs"
            && input
                .tab_index
                .is_none_or(|index| index + 1 >= input.tab_count));
    if disabled || unavailable {
        result.effect = "disabled".into();
        result.error = Some(if disabled { "This native layout action is unavailable in Station. Use the Workspace layout controls." } else { "The originating Workspace or Tab is unavailable." }.into());
    } else {
        result.effect =
            if action == "close_all_tabs" || (action == "close_tab" && input.tab_count == 1) {
                "close"
            } else {
                action
            }
            .into();
    }
    result
}


