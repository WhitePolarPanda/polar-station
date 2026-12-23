//! Station action catalog. Native shells supply focus and physical key events;
//! this table owns action identity, suffix, copy and repetition policy.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[repr(u32)]
pub enum StationShortcutAction {
    TogglePanel = 1,
    ToggleMode = 2,
    PreviousPane = 3,
    NextPane = 4,
    NumberedPane = 5,
    NewShell = 6,
    NewCodex = 7,
    NewWorkspace = 8,
    RenameWorkspace = 9,
    RefreshSessions = 10,
    ClosePane = 11,
    OpenIdeaTree = 12,
    ResumeCodex = 13,
    OpenInquiry = 14,
    InsertIdeaNode = 15,
    EditIdeaInstruction = 16,
    QuoteSelection = 17,
    PreviousTab = 18,
    NextTab = 19,
    OpenFileReference = 20,
    OpenColumbus = 21,
    OpenLocalDiagnostics = 22,
    OpenFileBrowser = 23,
    NewChat = 24,
}

impl StationShortcutAction {
    /// Identity labels outlive the shortcut list during navigation, including
    /// direct selection by digit, which is deliberately non-repeatable.
    pub const fn shows_pane_identity(self) -> bool {
        matches!(
            self,
            Self::PreviousPane | Self::NextPane | Self::NumberedPane | Self::PreviousTab | Self::NextTab
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct StationShortcut {
    pub action: StationShortcutAction,
    pub number: u8,
    pub key: &'static str,
    pub label: &'static str,
    pub mac_keycode: u16,
    pub linux_keyval: u32,
    pub repeatable: bool,
}

pub const STATION_SHORTCUTS: &[StationShortcut] = &[
    key(
        StationShortcutAction::TogglePanel,
        "S",
        "Control Center",
        1,
        b'S' as u32,
    ),
    key(
        StationShortcutAction::ToggleMode,
        "M",
        "Monitor / Focus",
        46,
        b'M' as u32,
    ),
    StationShortcut {
        repeatable: true,
        ..key(
            StationShortcutAction::PreviousPane,
            "↑",
            "Previous Pane",
            126,
            0xff52,
        )
    },
    StationShortcut {
        repeatable: true,
        ..key(
            StationShortcutAction::NextPane,
            "↓",
            "Next Pane",
            125,
            0xff54,
        )
    },
    StationShortcut {
        repeatable: true,
        ..key(
            StationShortcutAction::PreviousTab,
            "←",
            "Previous Tab",
            123,
            0xff51,
        )
    },
    StationShortcut {
        repeatable: true,
        ..key(StationShortcutAction::NextTab, "→", "Next Tab", 124, 0xff53)
    },
    digit(1, 18),
    digit(2, 19),
    digit(3, 20),
    digit(4, 21),
    digit(5, 23),
    digit(6, 22),
    digit(7, 26),
    digit(8, 28),
    digit(9, 25),
    key(
        StationShortcutAction::NewShell,
        "J",
        "New Shell in this Tab",
        38,
        b'J' as u32,
    ),
    key(
        StationShortcutAction::NewCodex,
        "K",
        "New Codex in this Tab",
        40,
        b'K' as u32,
    ),
    key(
        StationShortcutAction::NewWorkspace,
        "A",
        "New Workspace",
        0,
        b'A' as u32,
    ),
    key(
        StationShortcutAction::RenameWorkspace,
        "R",
        "Rename Workspace",
        15,
        b'R' as u32,
    ),
    key(
        StationShortcutAction::RefreshSessions,
        "U",
        "Refresh Sessions",
        32,
        b'U' as u32,
    ),
    key(
        StationShortcutAction::ClosePane,
        "X",
        "Close current Pane",
        7,
        b'X' as u32,
    ),
    key(
        StationShortcutAction::OpenIdeaTree,
        "B",
        "Open Idea Tree in this Tab",
        11,
        b'B' as u32,
    ),
    key(
        StationShortcutAction::ResumeCodex,
        "L",
        "Resume Codex Session",
        37,
        b'L' as u32,
    ),
    key(
        StationShortcutAction::OpenInquiry,
        "Y",
        "Handle Inquiry",
        16,
        b'Y' as u32,
    ),
    key(
        StationShortcutAction::InsertIdeaNode,
        "I",
        "Insert node",
        34,
        b'I' as u32,
    ),
    key(
        StationShortcutAction::EditIdeaInstruction,
        "E",
        "Edit instruction",
        14,
        b'E' as u32,
    ),
    key(
        StationShortcutAction::QuoteSelection,
        "G",
        "Quote selection",
        5,
        b'G' as u32,
    ),
    key(StationShortcutAction::OpenColumbus, "/", "Search Columbus", 44, b'?' as u32),
    key(
        StationShortcutAction::OpenLocalDiagnostics,
        "0",
        "Local Diagnostics",
        29,
        b'0' as u32,
    ),
    key(StationShortcutAction::NewChat, "P", "New Chat", 35, b'P' as u32),
    key(
        StationShortcutAction::OpenFileBrowser,
        "F",
        "File Browser",
        3,
        b'F' as u32,
    ),
    key(
        StationShortcutAction::OpenFileReference,
        ".",
        "Open selected file",
        47,
        b'>' as u32,
    ),
];

const fn key(
    action: StationShortcutAction,
    key: &'static str,
    label: &'static str,
    mac_keycode: u16,
    linux_keyval: u32,
) -> StationShortcut {
    StationShortcut {
        action,
        number: 0,
        key,
        label,
        mac_keycode,
        linux_keyval,
        repeatable: false,
    }
}
const fn digit(number: u8, mac_keycode: u16) -> StationShortcut {
    StationShortcut {
        number,
        ..key(
            StationShortcutAction::NumberedPane,
            match number {
                1 => "1",
                2 => "2",
                3 => "3",
                4 => "4",
                5 => "5",
                6 => "6",
                7 => "7",
                8 => "8",
                _ => "9",
            },
            "Choose numbered Pane",
            mac_keycode,
            b'0' as u32 + number as u32,
        )
    }
}

pub fn station_shortcut(platform: u32, native_key: u32) -> Option<&'static StationShortcut> {
    // macOS virtual keycodes and GDK keyvals for the keypad number keys.
    const MAC_KEYPAD_DIGITS: [u32; 9] = [83, 84, 85, 86, 87, 88, 89, 91, 92];
    let keypad_number = match platform {
        1 => MAC_KEYPAD_DIGITS
            .iter()
            .position(|&key| key == native_key)
            .map(|index| index as u32 + 1),
        2 if (0xffb1..=0xffb9).contains(&native_key) => Some(native_key - 0xffb0),
        _ => None,
    };
    if let Some(number) = keypad_number {
        return STATION_SHORTCUTS.iter().find(|entry| u32::from(entry.number) == number);
    }
    STATION_SHORTCUTS.iter().find(|entry| match platform {
        1 => u32::from(entry.mac_keycode) == native_key,
        2 => entry.linux_keyval == native_key,
        _ => false,
    })
}



/// Closing depends on the page actually visible in the invoking window.
pub fn control_center_page_shortcut_closes(sidebar_visible: bool, page_selected: bool) -> bool {
    sidebar_visible && page_selected
}





#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FileBrowserToggle {
    Open,
    Focus,
    Close,
}

pub fn file_browser_toggle(present: bool, focused: bool) -> FileBrowserToggle {
    match (present, focused) {
        (false, _) => FileBrowserToggle::Open,
        (true, _) => FileBrowserToggle::Close,
    }
}

/// Pure automatic gesture policy. OS capture, monotonic clock and execution
/// remain external. A quick release latches; a long release stops.
pub const DICTATE_HOLD_THRESHOLD_MS: u64 = 350;
#[derive(Default)]
pub struct DictateGesture {
    down: bool,
    started_at_ms: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GestureIntent {
    None = 0,
    Start = 1,
    Stop = 2,
    UseAvailable = 3,
}
#[derive(Clone, Copy, Debug)]
pub enum ShortcutEvent {
    Press,
    Release,
    Activate,
    Cancel,
}
impl DictateGesture {
    pub fn interpret(
        &mut self,
        event: ShortcutEvent,
        now_ms: u64,
        recording: bool,
        can_start: bool,
        can_use_available: bool,
    ) -> GestureIntent {
        match event {
            ShortcutEvent::Cancel => {
                self.down = false;
                self.started_at_ms = None;
                GestureIntent::None
            }
            ShortcutEvent::Release => {
                if !std::mem::take(&mut self.down) {
                    return GestureIntent::None;
                }
                match self.started_at_ms.take() {
                    Some(start) if now_ms.saturating_sub(start) >= DICTATE_HOLD_THRESHOLD_MS => {
                        GestureIntent::Stop
                    }
                    _ => GestureIntent::None,
                }
            }
            ShortcutEvent::Press | ShortcutEvent::Activate => {
                if matches!(event, ShortcutEvent::Press) && self.down {
                    return GestureIntent::None;
                }
                self.down = matches!(event, ShortcutEvent::Press);
                self.started_at_ms = None;
                if can_use_available {
                    return GestureIntent::UseAvailable;
                }
                if recording {
                    return GestureIntent::Stop;
                }
                if can_start {
                    if self.down {
                        self.started_at_ms = Some(now_ms);
                    }
                    GestureIntent::Start
                } else {
                    GestureIntent::None
                }
            }
        }
    }
}



#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlCenterShortcutState {
    #[default]
    Hidden,
    Layout,
    OtherVisible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ControlCenterShortcutCommand {
    OpenLayout = 0,
    ShowSessions = 1,
    Close = 2,
}

impl ControlCenterShortcutState {
    pub fn from_visibility(visible: bool, compact_layout: bool) -> Self {
        match (visible, compact_layout) {
            (false, _) => Self::Hidden,
            (true, true) => Self::Layout,
            (true, false) => Self::OtherVisible,
        }
    }

    pub fn command(self) -> ControlCenterShortcutCommand {
        match self {
            Self::Hidden => ControlCenterShortcutCommand::OpenLayout,
            Self::Layout => ControlCenterShortcutCommand::ShowSessions,
            Self::OtherVisible => ControlCenterShortcutCommand::Close,
        }
    }
}

impl ControlCenterShortcutCommand {
    fn label(self) -> &'static str {
        match self {
            Self::OpenLayout => "Open Layout",
            Self::ShowSessions => "Show Sessions",
            Self::Close => "Close Control Center",
        }
    }
}

/// Hint rows are a projection of the same catalog, never another shortcut map.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShortcutHintContext {
    pub panes: u32,
    pub tabs: u32,
    pub idea: bool,
    pub panel: ControlCenterShortcutState,
}
pub fn shortcut_hints(context: ShortcutHintContext) -> impl Iterator<Item = StationShortcut> {
    use StationShortcutAction::*;
    [
        NewCodex,
        ResumeCodex,
        OpenLocalDiagnostics,
        OpenFileBrowser,
        NewChat,
        OpenColumbus,
        NewShell,
        PreviousPane,
        PreviousTab,
        NumberedPane,
        ClosePane,
        InsertIdeaNode,
        EditIdeaInstruction,
        QuoteSelection,
        OpenIdeaTree,
        ToggleMode,
        TogglePanel,
    ]
    .into_iter()
    .filter_map(move |action| {
        let visible = match action {
            PreviousPane | NumberedPane => context.panes > 1,
            PreviousTab => context.tabs > 1,
            ClosePane | ToggleMode => context.panes > 0,
            InsertIdeaNode | EditIdeaInstruction => context.idea,
            QuoteSelection => context.panes > 0 && !context.idea,
            _ => true,
        };
        if !visible {
            return None;
        }
        let mut entry = *STATION_SHORTCUTS.iter().find(|s| s.action == action)?;
        entry.label = match action {
            NewCodex => "New Codex",
            ResumeCodex => "Resume Codex",
            NewShell => "New Shell",
            PreviousPane => "Switch Pane",
            PreviousTab => "Switch Tab",
            NumberedPane => "Choose Pane",
            ClosePane => "Close Pane",
            InsertIdeaNode => "Insert node",
            EditIdeaInstruction => "Edit instruction",
            QuoteSelection => "Quote selection",
            OpenIdeaTree => "Idea Tree",
            ToggleMode => "Layout mode",
            TogglePanel => context.panel.command().label(),
            _ => entry.label,
        };
        entry.key = match action {
            PreviousPane => "↑ / ↓",
            PreviousTab => "← / →",
            NumberedPane => "1–9",
            _ => entry.key,
        };
        Some(entry)
    })
}

