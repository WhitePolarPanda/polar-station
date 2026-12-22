use super::*;
use polar_station_protocol::{CodexCatalogChoiceV1, CodexModelSelectionV1, CodexRunCatalogV1};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunCatalogView {
    pub profiles: Vec<String>,
    pub profile_status: Option<String>,
    pub profiles_loading: bool,
    pub saved_profile: Option<String>,
    pub efforts: Vec<String>,
    pub revision: u64,
    pub providers: Vec<CodexCatalogChoiceV1>,
    pub default_provider_id: Option<String>,
    pub original_provider_id: Option<String>,
    pub original_model: Option<String>,
    pub original_reasoning_effort: Option<String>,
    pub models: Vec<CodexCatalogChoiceV1>,
    pub model_placeholder: String,
    pub loading: bool,
    pub error: Option<String>,
    pub reset_label: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct RunCatalog {
    pub(super) revision: u64,
    pub(super) visible: bool,
    pub(super) error: Option<String>,
    pub(super) scope: Option<(String, String)>,
    provider_choices: Vec<CodexCatalogChoiceV1>,
    default_provider: Option<String>,
    models: Vec<CodexCatalogChoiceV1>,
    models_for: Option<String>,
    selection: Option<CodexModelSelectionV1>,
    pub(super) read: Option<u64>,
}

impl RunCatalog {
    pub(super) fn retry(&mut self) {
        self.error = None;
        self.selection = None;
    }
}

impl SessionEditorEngine {
    pub(super) fn compatible_templates(&self) -> impl Iterator<Item = &CodexSessionTemplateV1> {
        let provider = self.original_for_run_settings().and_then(|thread| thread.model_provider.as_deref());
        self.templates.iter().flatten().filter(move |template| {
            template.execution_target_id == self.draft.target && template.endpoint_id == self.draft.endpoint
                && (!self.browsing() || ((self.selected.len() <= 1)
                    && template.options.model_provider.as_deref().is_none_or(|saved| Some(saved) == provider)))
        })
    }

    pub(super) fn original_for_run_settings(&self) -> Option<&CodexHistoryThreadV1> {
        if !self.browsing() || self.selected.len() > 1 { return None; }
        let id = self.selected.first().unwrap_or(&self.draft.original_id);
        self.detail.as_ref().map(|d| &d.thread).filter(|thread| &thread.thread_id == id)
            .or_else(|| self.history.iter().find(|thread| &thread.thread_id == id))
    }

    pub(super) fn run_catalog_view(&self) -> RunCatalogView {
        let original = self.original_for_run_settings();
        let original_model = original.and_then(|thread| thread.model.clone())
            .or_else(|| self.restart_preview.as_ref().and_then(|preview| preview.model.clone()));
        let model_placeholder = if !self.opens_new_codex_thread() {
            original_model.clone().unwrap_or_else(|| "Conversation model".into())
        } else if (!self.draft.codex_options.fork && self.draft.codex_options.model_provider.is_none())
            || self.run_catalog.selection == Some(CodexModelSelectionV1::ProviderDefault) {
            "Provider default".into()
        } else {
            "Choose a model".into()
        };
        let error = self.profile_error().or_else(||self.run_catalog.error.clone()).or_else(|| {
            let model = self.draft.codex_options.model.as_ref()?;
            (self.run_catalog.selection.is_some() && !self.run_catalog.models.iter().any(|choice| &choice.id == model))
                .then(|| "The selected model is unavailable. Choose another model.".into())
        });
        let reset_label = error.as_ref().and(self.run_catalog_reset_label()).map(str::to_owned);
        RunCatalogView {
            profiles: self.profile_choices(),
            profiles_loading: self.profiles.read.is_some(),
            profile_status: self.profile_summary(),
            saved_profile: self.selected_profile().map(|p|p.name.clone()),
            efforts: self.selected_profile().map(|p|p.efforts.clone()).unwrap_or_default(),
            revision: self.run_catalog.revision,
            providers: self.run_catalog.provider_choices.clone(),
            default_provider_id: self.run_catalog.default_provider.clone(),
            original_provider_id: original.and_then(|thread| thread.model_provider.clone())
                .or_else(|| self.restart_preview.as_ref().and_then(|preview| preview.model_provider.clone())),
            original_model,
            model_placeholder,
            original_reasoning_effort: original.and_then(|thread| thread.reasoning_effort.clone()),
            models: self.run_catalog.models.clone(),
            loading: self.run_catalog.read.is_some(),
            error,
            reset_label,
        }
    }

    pub(super) fn run_catalog_reset_label(&self) -> Option<&'static str> {
        let options = &self.draft.codex_options;
        if !self.open || self.pending.is_some() || self.restart_waiting || options.fork {
            return None;
        }
        if self.opens_new_codex_thread() && (options.model_provider.is_some() || options.model.is_some()) {
            return Some("Use server defaults");
        }
        options.model.as_ref().map(|_| "Keep conversation model")
    }

    pub(super) fn opens_new_codex_thread(&self) -> bool {
        self.draft.codex_options.fork
            || (self.review_request.is_none() && self.draft.mode == "new"
                && matches!(self.draft.session_type.as_str(), "codex" | "codex_terminal"))
    }

    pub(super) fn model_provider_changed(&self, previous: Option<&str>) -> bool {
        let default = self.run_catalog.default_provider.as_deref();
        previous.or(default) != self.draft.codex_options.model_provider.as_deref().or(default)
    }

    pub(super) fn catalog_allows_submit(&self) -> bool {
        let options = &self.draft.codex_options;
        if self.opens_new_codex_thread() && (self.profiles.read.is_some() || self.profile_error().is_some()) {return false;}
        if options.fork && (options.model_provider.is_none() || options.model.is_none()) {
            return false;
        }
        if let Some(model) = &options.model {
            return self.run_catalog.selection.is_some()
                && self.run_catalog.models.iter().any(|choice| &choice.id == model);
        }
        if self.opens_new_codex_thread() && options.model_provider.is_some() {
            return self.run_catalog.selection == Some(CodexModelSelectionV1::ProviderDefault)
                && !self.run_catalog.models.is_empty();
        }
        true
    }

    pub(super) fn submitted_run_options(&self) -> CodexRunOptionsV1 {
        let mut options = self.profile_overrides();
        if self.opens_new_codex_thread() && options.model.is_some() {
            options.model_provider.clone_from(&self.run_catalog.models_for);
        }
        options
    }

    pub(super) fn refresh_run_catalog(&mut self) -> Vec<SessionEditorEffect> {
        let scope = self.endpoint()
            .filter(|_| self.open && self.run_catalog.visible && !self.draft.bind_only
                && self.review_request.is_none() && self.draft.rename.is_none()
                && matches!(self.draft.session_type.as_str(), "codex" | "codex_terminal"))
            .map(|endpoint| (endpoint.execution_target_id.clone(), endpoint.id.clone()))
            .or_else(|| {
                self.restart_preview.as_ref().filter(|_| self.open && self.run_catalog.visible)
                    .map(|preview| (preview.execution_target_id.clone(), preview.endpoint_id.clone()))
            });
        let mut effects = vec![];
        if scope.is_some() && !self.restarting() && self.templates.is_none() && self.template_read.is_none() {
            let token = self.token();
            let request = SessionEditorRequestV1::ListCodexTemplates;
            self.template_read = Some(Read { token, epoch: self.epoch, request: request.clone() });
            effects.push(SessionEditorEffect::Read { token, request });
        }
        if scope != self.run_catalog.scope {
            if let Some(token) = self.run_catalog.read {
                effects.push(SessionEditorEffect::Cancel { token });
            }
            self.run_catalog = RunCatalog { visible: self.run_catalog.visible, scope: scope.clone(), revision: self.token(), ..RunCatalog::default() };
        }
        let Some((execution_target_id, endpoint_id)) = scope else { return effects };
        if self.local_codex_waiting() { return effects; }

        let model_provider = self.run_catalog.default_provider.as_ref().and_then(|default| {
            if let Some(preview) = &self.restart_preview {
                preview.model_provider.clone()
            } else if self.browsing() && !self.draft.codex_options.fork {
                self.original_for_run_settings().and_then(|thread| thread.model_provider.clone())
            } else {
                self.draft.codex_options.model_provider.clone()
                    .or_else(|| (!self.draft.codex_options.fork).then(|| default.clone()))
            }
        });
        if model_provider != self.run_catalog.models_for {
            if let Some(token) = self.run_catalog.read.take() {
                effects.push(SessionEditorEffect::Cancel { token });
            }
            self.run_catalog.models_for.clone_from(&model_provider);
            self.run_catalog.models.clear();
            self.run_catalog.selection = None;
            self.run_catalog.error = None;
            self.run_catalog.revision = self.token();
        }
        let options = &self.draft.codex_options;
        if self.opens_new_codex_thread()
            && options.model_provider.is_some()
            && options.model.is_none()
            && self.run_catalog.selection.is_some()
            && self.run_catalog.models.len() == 1
        {
            self.draft.codex_options.model = Some(self.run_catalog.models[0].id.clone());
        }
        if self.run_catalog.error.is_some() || self.run_catalog.read.is_some()
            || (self.run_catalog.default_provider.is_some()
                && (model_provider.is_none() || self.run_catalog.selection.is_some()))
        {
            return effects;
        }
        let token = self.token();
        self.run_catalog.read = Some(token);
        effects.push(SessionEditorEffect::Read {
            token,
            request: SessionEditorRequestV1::ReadRunCatalog { execution_target_id, endpoint_id, model_provider },
        });
        effects
    }

    pub(super) fn complete_run_catalog(
        &mut self,
        token: u64,
        result: &Option<SessionEditorResultV1>,
        error: Option<&str>,
    ) -> bool {
        if self.run_catalog.read != Some(token) { return false; }
        self.run_catalog.read = None;
        self.run_catalog.revision = token;
        match result {
            Some(SessionEditorResultV1::RunCatalog { catalog: CodexRunCatalogV1::Providers { default_id, choices } })
                if self.run_catalog.models_for.is_none() =>
            {
                self.run_catalog.default_provider = Some(default_id.clone());
                self.run_catalog.provider_choices.clone_from(choices);
            }
            Some(SessionEditorResultV1::RunCatalog {
                catalog: CodexRunCatalogV1::Models { choices, selection },
            }) if self.run_catalog.models_for.is_some() => {
                self.run_catalog.selection = *selection;
                self.run_catalog.models.clear();
                if selection.is_none() {
                    self.run_catalog.error = Some("Update the Station Host to load models for this provider.".into());
                } else if choices.is_empty() {
                    self.run_catalog.error = Some("This provider did not list any models.".into());
                } else {
                    self.run_catalog.models.clone_from(choices);
                }
            }
            _ => {
                self.run_catalog.error = Some(error.map(str::to_owned).unwrap_or_else(|| {
                    if self.run_catalog.default_provider.is_none() {
                        "Could not load model providers.".into()
                    } else {
                        "Could not load models from this provider.".into()
                    }
                }));
            }
        }
        true
    }
}
