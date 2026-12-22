//! A single instruction draft shared by its sidebar and native editor Pane.
//! Selection, IME, undo and physical Pane ownership remain native.
use polar_dictate::VoiceSettings;
use serde::{Deserialize, Serialize};

use polar_station_settings::ColumbusPromptSettings;
pub use polar_station_settings::SettingsPromptField as PromptField;

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingsTextInput {
    Inspect,
    Snapshot {
        settings: VoiceSettings,
    },
    ColumbusSnapshot { settings: ColumbusPromptSettings, default_instruction: String, output_schema: serde_json::Value },
    ColumbusComplete { settings: Option<ColumbusPromptSettings>, error: Option<String> },
    ColumbusLoadFailed { error: String },
    LoadFailed {
        error: String,
    },
    Edit { field: PromptField },
    EditInPane { field: PromptField },
    Change {
        text: String,
    },
    RestoreDefault,
    Refresh,
    Rebase,
    Expand,
    Collapse,
    Save,
    Close,
    Discard,
    KeepEditing,
    Complete {
        settings: Option<VoiceSettings>,
        error: Option<String>,
    },
}
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingsTextEffect {
    ReadSettings,
    ReadColumbusPrompt,
    SaveColumbusPrompt { settings: ColumbusPromptSettings },
    Save { settings: VoiceSettings },
    Expand { field: PromptField },
    Collapse,
    Close,
}
#[derive(Debug, Serialize)]
pub struct SettingsTextFieldView {
    pub field: PromptField,
    pub title: &'static str,
}
fn title(field: PromptField) -> &'static str {
    match field {
        PromptField::ColumbusReview => "Columbus search instruction",
        PromptField::Cleanup => "Refine instruction",
        PromptField::English => "English rewrite instruction",
        PromptField::Realtime => "Realtime transcription instruction",
    }
}
#[derive(Debug, Serialize)]
pub struct SettingsTextActions {
    pub loading: &'static str,
    pub save: &'static str,
    pub restore: &'static str,
    pub expand: &'static str,
    pub collapse: &'static str,
    pub focus: &'static str,
    pub cancel: &'static str,
    pub discard: &'static str,
    pub keep: &'static str,
    pub unsaved: &'static str,
    pub refresh: &'static str,
    pub rebase: &'static str,
}
#[derive(Debug, Serialize)]
pub struct SettingsTextView {
    pub fields: [SettingsTextFieldView; 3],
    pub actions: SettingsTextActions,
    pub field: Option<PromptField>,
    pub title: &'static str,
    pub text: String,
    pub output_schema: Option<String>,
    pub instruction_source: Option<&'static str>,
    pub dirty: bool,
    pub can_edit: bool,
    pub can_save: bool,
    pub can_rebase: bool,
    pub pending: bool,
    pub loading: bool,
    pub expanded: bool,
    pub confirm_close: bool,
    pub confirmation: &'static str,
    pub error: Option<String>,
}
#[derive(Debug, Default)]
pub struct SettingsTextEngine {
    saved: Option<VoiceSettings>,
    columbus: Option<ColumbusPromptSettings>,
    columbus_default: String,
    columbus_schema: Option<String>,
    baseline_revision: Option<u64>,
    baseline_text: Option<String>,
    baseline_voice: Option<VoiceSettings>,
    field: Option<PromptField>,
    text: String,
    use_default: bool,
    expanded: bool,
    pending: bool,
    loading: bool,
    close_after_save: bool,
    next_field: Option<(PromptField, bool)>,
    confirm_close: bool,
    error: Option<String>,
}
impl SettingsTextEngine {
    fn revision(&self) -> Option<u64> {
        if self.field == Some(PromptField::ColumbusReview) {
            self.columbus.as_ref().map(|s| s.revision)
        } else {
            self.saved.as_ref().map(|s| s.revision)
        }
    }
    fn read_effect(&self) -> SettingsTextEffect {
        if self.field == Some(PromptField::ColumbusReview) { SettingsTextEffect::ReadColumbusPrompt }
        else { SettingsTextEffect::ReadSettings }
    }
    fn rebase(&mut self, field: PromptField) {
        self.baseline_revision = self.revision();
        self.baseline_voice = field.voice().and_then(|_| self.saved.clone());
        self.baseline_text = match field.voice() {
            Some(v) => self.saved.as_ref().and_then(|s| v.get(s)).cloned(),
            None => self.columbus.as_ref().and_then(|s| s.instruction.clone()),
        };
    }
    fn default_prompt(&self, field: PromptField) -> &str {
        if field == PromptField::ColumbusReview { &self.columbus_default } else { field.default_prompt() }
    }
    fn value(&self) -> Option<String> {
        if self.use_default {
            None
        } else {
            Some(self.text.clone())
        }
    }
    fn dirty(&self) -> bool {
        self.field.is_some() && self.value() != self.baseline_text
    }
    fn load(&mut self, field: PromptField) {
        self.field = Some(field);
        self.rebase(field);
        let original = self.baseline_text.clone();
        self.use_default = original.is_none();
        self.text = if self.revision().is_none() {
            String::new()
        } else {
            original.unwrap_or_else(|| self.default_prompt(field).to_owned())
        };
        self.error = None;
    }
    fn finish_leave(&mut self, effects: &mut Vec<SettingsTextEffect>) {
        self.confirm_close = false;
        self.close_after_save = false;
        if let Some((field, in_pane)) = self.next_field.take() {
            self.load(field);
            self.expanded = in_pane;
            if self.revision().is_none() { self.loading = true; effects.push(self.read_effect()); }
            if self.expanded {
                effects.push(SettingsTextEffect::Expand { field })
            }
        } else {
            self.field = None;
            self.saved = None;
            self.loading = false;
            self.baseline_text = None;
            self.baseline_voice = None;
            self.baseline_revision = None;
            self.columbus = None;
            self.expanded = false;
            effects.push(SettingsTextEffect::Close);
        }
    }
    fn complete(&mut self, confirmed: bool, error: Option<String>, effects: &mut Vec<SettingsTextEffect>) {
        self.pending = false;
        if error.is_some() || !confirmed {
            self.error = error.or_else(|| Some("Save was not confirmed; the draft is retained.".into()));
            self.close_after_save = false;
        } else if let Some(field) = self.field {
            self.load(field);
            self.confirm_close = false;
            if self.close_after_save { self.finish_leave(effects); }
        }
    }
    pub fn view(&self) -> SettingsTextView {
        SettingsTextView {
            actions: SettingsTextActions {
                loading: "Loading instruction…",
                save: if self.pending { "Saving…" } else { "Save" },
                restore: "Restore default",
                expand: "Expand editor",
                collapse: "Return to sidebar",
                focus: "Focus editor",
                cancel: "Cancel",
                discard: "Discard",
                keep: "Keep editing",
                unsaved: "Unsaved",
                refresh: "Refresh saved settings",
                rebase: "Keep my instruction using the refreshed settings",
            },
            fields: [
                SettingsTextFieldView {
                    field: PromptField::Cleanup,
                    title: title(PromptField::Cleanup),
                },
                SettingsTextFieldView {
                    field: PromptField::English,
                    title: title(PromptField::English),
                },
                SettingsTextFieldView {
                    field: PromptField::Realtime,
                    title: title(PromptField::Realtime),
                },
            ],
            field: self.field,
            title: self.field.map(title).unwrap_or("Text editor"),
            text: self.text.clone(),
            instruction_source: (self.field == Some(PromptField::ColumbusReview) && self.baseline_revision.is_some()).then_some(if self.use_default {"Built-in instruction"} else {"Custom instruction"}),
            output_schema: (self.field == Some(PromptField::ColumbusReview)).then(|| self.columbus_schema.clone()).flatten(),
            dirty: self.dirty(),
            can_rebase: !self.pending
                && !self.loading
                && self.revision().zip(self.baseline_revision).is_some_and(|(saved,base)| saved > base),
            can_edit: self.baseline_revision.is_some() && !self.pending && !self.loading,
            can_save: self.baseline_revision.is_some() && self.dirty() && !self.pending && !self.loading,
            pending: self.pending,
            loading: self.loading,
            expanded: self.expanded,
            confirm_close: self.confirm_close,
            confirmation: if self.next_field.is_some() {
                "Save changes before switching instructions?"
            } else {
                "Save changes before closing?"
            },
            error: self.error.clone(),
        }
    }
    pub fn dispatch(
        &mut self,
        input: SettingsTextInput,
    ) -> (SettingsTextView, Vec<SettingsTextEffect>) {
        let mut effects = vec![];
        match input {
            SettingsTextInput::Inspect => {}
            SettingsTextInput::ColumbusSnapshot { settings, default_instruction, output_schema }
                if self.field == Some(PromptField::ColumbusReview)
                    && self.columbus.as_ref().is_none_or(|old| old.revision <= settings.revision) => {
                    self.columbus_default = default_instruction;
                    self.columbus_schema = serde_json::to_string_pretty(&output_schema).ok();
                    self.columbus = Some(settings);
                    self.loading = false;
                    if !self.dirty() && !self.pending { self.load(PromptField::ColumbusReview); }
            }
            SettingsTextInput::Snapshot { settings } => {
                if self
                    .saved
                    .as_ref()
                    .is_some_and(|saved| settings.revision < saved.revision)
                {
                    return (self.view(), effects);
                }
                self.saved = Some(settings);
                if self.field == Some(PromptField::ColumbusReview) { return (self.view(), effects); }
                self.loading = false;
                if !self.dirty() && !self.pending {
                    if let Some(field) = self.field {
                        self.load(field)
                    }
                }
            }
            SettingsTextInput::Edit { field } | SettingsTextInput::EditInPane { field }
                if !self.pending && !self.loading =>
            {
                let in_pane = self.expanded || matches!(input, SettingsTextInput::EditInPane { .. });
                if self.field != Some(field) && self.dirty() {
                    self.next_field = Some((field, in_pane));
                    self.confirm_close = true;
                } else {
                    if self.field != Some(field) {
                        self.load(field);
                    }
                    if self.revision().is_none() {
                        self.loading = true;
                        effects.push(self.read_effect());
                    }
                    self.expanded = in_pane;
                    if in_pane {
                        effects.push(SettingsTextEffect::Expand { field });
                    }
                }
            }
            SettingsTextInput::ColumbusLoadFailed { error } if self.field == Some(PromptField::ColumbusReview) => {
                self.loading = false;
                self.error = Some(error);
            }
            SettingsTextInput::LoadFailed { error } if self.field != Some(PromptField::ColumbusReview) => {
                self.loading = false;
                self.error = Some(error)
            }
            SettingsTextInput::Change { text } if self.view().can_edit => {
                self.text = text;
                self.use_default = false;
                self.error = None;
            }
            SettingsTextInput::Refresh
                if !self.pending && !self.loading && self.field.is_some() =>
            {
                self.loading = true;
                effects.push(self.read_effect());
            }
            SettingsTextInput::Rebase if self.view().can_rebase => {
                if let Some(field) = self.field { self.rebase(field); }
                self.error = None;
            }
            SettingsTextInput::RestoreDefault if self.view().can_edit => {
                self.use_default = true;
                if let Some(field) = self.field {
                    self.text = self.default_prompt(field).to_owned()
                }
            }
            SettingsTextInput::Expand => {
                if let Some(field) = self.field {
                    self.expanded = true;
                    effects.push(SettingsTextEffect::Expand { field })
                }
            }
            SettingsTextInput::Collapse => {
                self.expanded = false;
                effects.push(SettingsTextEffect::Collapse)
            }
            SettingsTextInput::Save if self.view().can_save => {
                if self.field == Some(PromptField::ColumbusReview) {
                    let settings = ColumbusPromptSettings { revision: self.baseline_revision.expect("loaded"), instruction: self.value() };
                    match settings.validate() {
                        Ok(()) => {
                            self.pending = true;
                            self.error = None;
                            self.close_after_save = self.confirm_close;
                            effects.push(SettingsTextEffect::SaveColumbusPrompt { settings });
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                } else if let (Some(field), Some(mut candidate)) = (self.field.and_then(PromptField::voice), self.baseline_voice.clone()) {
                    field.set(&mut candidate, self.value());
                    match candidate.validate() {
                        Ok(()) => {
                            self.pending = true;
                            self.error = None;
                            self.close_after_save = self.confirm_close;
                            effects.push(SettingsTextEffect::Save {
                                settings: candidate,
                            })
                        }
                        Err(error) => self.error = Some(error.to_string()),
                    }
                } else {
                    self.error = Some("Voice settings have not been loaded.".into())
                }
            }
            SettingsTextInput::Complete { settings, error } if self.pending && self.field != Some(PromptField::ColumbusReview) => {
                let confirmed = settings.is_some();
                if let Some(settings) = settings { self.saved = Some(settings); }
                self.complete(confirmed, error, &mut effects);
            }
            SettingsTextInput::ColumbusComplete { settings, error } if self.pending && self.field == Some(PromptField::ColumbusReview) => {
                let confirmed = settings.is_some();
                if let Some(settings) = settings { self.columbus = Some(settings); }
                self.complete(confirmed, error, &mut effects);
            }
            SettingsTextInput::Close if self.pending => {
                self.next_field = None;
                self.confirm_close = true;
                self.close_after_save = true;
            }
            SettingsTextInput::Close => {
                self.next_field = None;
                if self.dirty() {
                    self.confirm_close = true
                } else {
                    self.finish_leave(&mut effects)
                }
            }
            SettingsTextInput::Discard if !self.pending => self.finish_leave(&mut effects),
            SettingsTextInput::KeepEditing => {
                self.confirm_close = false;
                self.close_after_save = false;
                self.next_field = None;
            }
            _ => {}
        }
        (self.view(), effects)
    }
}

