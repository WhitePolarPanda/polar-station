use super::*;
use polar_station_protocol::{CodexProfileChoiceV1, CodexProfilesV1};

#[derive(Debug, Default)]
pub(super) struct Profiles {
    scope: Option<(String, String, String, String, Option<String>)>,
    pub(super) read: Option<u64>,
    data: CodexProfilesV1,
    pub(super) origin: Option<&'static str>,
}

impl SessionEditorEngine {
    pub(super) fn refresh_profiles(&mut self) -> Vec<SessionEditorEffect> {
        let mut effects = vec![];
        let scope = self
            .run_catalog
            .scope
            .as_ref()
            .and_then(|(target, endpoint)| {
                let (provider, cwd, thread) = if self.opens_new_codex_thread() {
                    let cwd = if self.draft.codex_options.fork {
                        self.original_for_run_settings()?.cwd.clone()
                    } else {
                        self.draft.directory.clone()
                    };
                    (self.draft.codex_options.model_provider.clone()?, cwd, None)
                } else if let Some(p) = &self.restart_preview {
                    (
                        p.model_provider.clone()?,
                        String::new(),
                        Some(p.thread_id.clone()),
                    )
                } else {
                    let thread = self.original_for_run_settings()?;
                    (
                        thread.model_provider.clone()?,
                        String::new(),
                        Some(thread.thread_id.clone()),
                    )
                };
                Some((target.clone(), endpoint.clone(), provider, cwd, thread))
            });
        if self.profiles.scope == scope {
            return effects;
        }
        if let Some(token) = self.profiles.read.take() {
            effects.push(SessionEditorEffect::Cancel { token });
        }
        self.profiles.scope = scope.clone();
        self.profiles.data = Default::default();
        self.draft.codex_options.expected_profile_revision = None;
        let Some((execution_target_id, endpoint_id, model_provider, cwd, thread_id)) = scope else {
            self.profiles.origin = None;
            return effects;
        };
        if thread_id.is_none() && !cwd.starts_with('/') {
            return effects;
        }
        let token = self.token();
        self.profiles.read = Some(token);
        effects.push(SessionEditorEffect::Read {
            token,
            request: SessionEditorRequestV1::ReadRunProfiles {
                execution_target_id,
                endpoint_id,
                model_provider,
                cwd,
                thread_id,
            },
        });
        effects
    }

    pub(super) fn retry_profiles(&mut self) {
        self.profiles.scope = None;
    }
    pub(super) fn reset_profile(&mut self) {
        self.profiles.origin = None;
        self.draft.codex_options.profile_name = None;
        self.draft.codex_options.expected_profile_revision = None;
    }
    pub(super) fn choose_profile(&mut self, origin: &'static str) {
        self.profiles.origin = Some(origin);
        let options = &mut self.draft.codex_options;
        let p = self
            .profiles
            .data
            .choices
            .iter()
            .find(|p| Some(&p.name) == options.profile_name.as_ref());
        options.expected_profile_revision = None;
        options.model = p.and_then(|p| p.model.clone());
        options.context_window = p.and_then(|p| p.context_window);
        options.reasoning_effort = p.and_then(|p| p.effort.clone());
        self.run_catalog.revision = self.token();
    }
    pub(super) fn complete_profiles(
        &mut self,
        result: Option<SessionEditorResultV1>,
        error: Option<String>,
    ) {
        self.profiles.read = None;
        self.run_catalog.revision = self.token();
        if let Some(SessionEditorResultV1::RunProfiles { profiles }) = result {
            self.profiles.data = profiles;
        } else {
            self.profiles.data.errors.insert(
                String::new(),
                error.unwrap_or_else(|| "Profiles unavailable on this Host.".into()),
            );
        }
        if !self.opens_new_codex_thread() {
            return;
        }
        let options = &mut self.draft.codex_options;
        if self.profiles.origin.is_none() && options.profile_name.is_none() && !options.fork {
            options.profile_name = self.profiles.data.remembered.clone();
            if options.profile_name.is_none() {
                if let Some(first) = self.profiles.data.choices.first() {
                    options.profile_name = Some(first.name.clone());
                    self.profiles.origin = Some("First available");
                }
            }
        }
        if options.profile_name.is_some() {
            let template = self.profiles.origin == Some("Template");
            let previous = options.clone();
            self.choose_profile(self.profiles.origin.unwrap_or("Last used"));
            if template {
                let options = &mut self.draft.codex_options;
                if previous.model.is_some() {
                    options.model = previous.model;
                }
                if previous.reasoning_effort.is_some() {
                    options.reasoning_effort = previous.reasoning_effort;
                }
                if previous.context_window.is_some() {
                    options.context_window = previous.context_window;
                }
            }
        }
    }
    pub(super) fn selected_profile(&self) -> Option<&CodexProfileChoiceV1> {
        let name = if self.opens_new_codex_thread() {
            self.draft.codex_options.profile_name.as_ref()
        } else {
            self.profiles.data.remembered.as_ref()
        }?;
        self.profiles.data.choices.iter().find(|p| &p.name == name)
    }
    // The preview populates the controls. Sending its defaults as overrides
    // would overwrite edits the user made on the Host after preview.
    pub(super) fn profile_overrides(&self) -> CodexRunOptionsV1 {
        let mut options = self.draft.codex_options.clone();
        options.expected_profile_revision = None;
        if let Some(p) = self.selected_profile().filter(|_| options.profile_name.is_some()) {
            if options.model == p.model {
                options.model = None;
            }
            if options.reasoning_effort == p.effort {
                options.reasoning_effort = None;
            }
            if options.context_window == p.context_window {
                options.context_window = None;
            }
        }
        options
    }

    pub(super) fn profile_error(&self) -> Option<String> {
        let options = &self.draft.codex_options;
        if self.profiles.read.is_some() || !self.opens_new_codex_thread() {
            return None;
        }
        let name = options.profile_name.as_ref()?;
        let Some(p) = self.selected_profile() else {
            let reason = self
                .profiles
                .data
                .errors
                .get(name)
                .or_else(|| self.profiles.data.errors.get(""))
                .map(String::as_str)
                .unwrap_or("not found for this provider");
            return Some(format!(
                "{name}.config.toml on {} — {reason}. Choose another Profile or No profile.",
                self.draft.target
            ));
        };
        if p.catalog_bound && p.model.is_some() && options.model != p.model {
            return Some("Choose the model in this Profile's catalog or select No profile.".into());
        }
        if !p.efforts.is_empty()
            && options
                .reasoning_effort
                .as_ref()
                .is_some_and(|e| !p.efforts.contains(e))
        {
            return Some("Choose a supported reasoning level.".into());
        }
        None
    }
    pub(super) fn profile_choices(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .profiles
            .data
            .choices
            .iter()
            .map(|p| p.name.clone())
            .collect();
        if let Some(name) = &self.draft.codex_options.profile_name {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }
    pub(super) fn profile_summary(&self) -> Option<String> {
        if self.profiles.read.is_some() {
            return Some("Loading Profiles…".into());
        }
        let Some(p) = self.selected_profile() else {
            return self
                .profiles
                .data
                .errors
                .iter()
                .next()
                .map(|(name, reason)| {
                    if name.is_empty() {
                        reason.clone()
                    } else {
                        format!("{name}.config.toml — {reason}")
                    }
                });
        };
        let mut fields = vec![format!(
            "{} · {}.config.toml",
            if self.opens_new_codex_thread() {
                match self.profiles.origin {
                    Some("Last used") => format!("Last used on {}", self.draft.target),
                    other => other.unwrap_or("Selected").to_owned(),
                }
            } else {
                "Saved with thread".to_owned()
            },
            p.name
        )];
        if let Some(n) = self.draft.codex_options.context_window.or(p.context_window) {
            fields.push(format!("Context {n}"));
        }
        if let Some(mode) = &p.web_search {
            fields.push(format!("Web search {mode}"));
        }
        if let Some(apps) = p.apps {
            fields.push(format!("Apps {}", if apps { "on" } else { "off" }));
        }
        Some(fields.join(" · "))
    }
}
