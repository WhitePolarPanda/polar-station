//! Thin value bridge; business organization belongs to IDEA-CAVE presentation.
use godot::classes::{IRefCounted, RefCounted};
use godot::prelude::*;
use polar_ideacave_presentation::browsing_configuration::BrowsingConfiguration;
use polar_ideacave_presentation::perspectives::PerspectiveSession;
use serde_json::{json, Value};
#[derive(GodotClass)]
#[class(base=RefCounted)]
struct PolarBrowsingConfiguration {
    state: Option<BrowsingConfiguration>,
    base: Base<RefCounted>,
}
#[godot_api]
impl IRefCounted for PolarBrowsingConfiguration {
    fn init(base: Base<RefCounted>) -> Self {
        Self { base, state: None }
    }
}
#[godot_api]
impl PolarBrowsingConfiguration {
    #[func]
    fn initialize(&mut self, builtin: GString) -> GString {
        if self.state.is_none() {
            match BrowsingConfiguration::new(&builtin.to_string()) {
                Ok(value) => self.state = Some(value),
                Err(error) => return encode(Err(error)),
            }
        }
        encode(Ok(json!({"ok":true})))
    }
    #[func]
    fn current(&self) -> GString {
        encode(
            self.state
                .as_ref()
                .map(|s| {
                    serde_json::to_value(s.info()).expect("configuration metadata is serializable")
                })
                .ok_or("Configuration is not initialized".into()),
        )
    }
    #[func]
    fn content(&self) -> GString {
        self.state
            .as_ref()
            .map(|s| s.content())
            .unwrap_or("")
            .into()
    }
    #[func]
    fn select_file(&mut self, path: GString, text: GString) -> bool {
        self.state
            .as_mut()
            .is_some_and(|s| s.select(&path.to_string(), &text.to_string()))
    }
    #[func]
    fn select_memory(&mut self, text: GString) -> bool {
        self.state
            .as_mut()
            .is_some_and(|s| s.select_memory(&text.to_string()))
    }
    #[func]
    fn restore_file(&mut self, path: GString, text: GString) -> bool {
        self.state
            .as_mut()
            .is_some_and(|s| s.restore(&path.to_string(), &text.to_string()))
    }
    #[func]
    fn reload(&mut self, text: GString) -> bool {
        self.state
            .as_mut()
            .is_some_and(|s| s.reload(&text.to_string()))
    }
    #[func]
    fn use_default(&mut self) {
        if let Some(s) = self.state.as_mut() {
            s.use_default();
        }
    }
    #[func]
    fn watch_failed(&mut self, error: GString) {
        if let Some(s) = self.state.as_mut() {
            s.watch_failed(&error.to_string());
        }
    }
}

#[derive(GodotClass)]
#[class(base=RefCounted)]
struct PolarIdeaPerspective {
    base: Base<RefCounted>,
    session: Option<PerspectiveSession>,
}
#[godot_api]
impl IRefCounted for PolarIdeaPerspective {
    fn init(base: Base<RefCounted>) -> Self {
        Self {
            base,
            session: None,
        }
    }
}
fn encode(result: Result<Value, String>) -> GString {
    let value = result.unwrap_or_else(|error| json!({"ok":false,"error":error}));
    value.to_string().as_str().into()
}
#[godot_api]
impl PolarIdeaPerspective {
    #[func]
    fn configure(&mut self, config: GString, graph: GString) -> GString {
        self.install(PerspectiveSession::new(
            &config.to_string(),
            &graph.to_string(),
        ))
    }
    #[func]
    fn configure_reader(
        &mut self,
        config: GString,
        records: VarDictionary,
        edges: Array<VarDictionary>,
        roots: Array<GString>,
        property_text: Callable,
    ) -> GString {
        let reader = crate::perspective_reader::GodotReader {
            records,
            edges,
            roots,
            property_text,
        };
        self.install(PerspectiveSession::from_reader(
            &config.to_string(),
            Box::new(reader),
        ))
    }
    #[func]
    fn configure_result_page(
        &mut self,
        config: GString,
        page: Gd<crate::result_page::PolarResultPage>,
    ) -> GString {
        let reader = page
            .bind()
            .reader()
            .ok_or_else(|| "Result page unavailable".to_string());
        self.install(reader.and_then(|r| PerspectiveSession::from_reader(&config.to_string(), r)))
    }
    fn install(&mut self, result: Result<PerspectiveSession, String>) -> GString {
        match result {
            Ok(session) => {
                self.session = Some(session);
                encode(Ok(json!({"ok":true})))
            }
            Err(error) => encode(Err(error)),
        }
    }
    #[func]
    fn perspectives(&self) -> GString {
        encode(
            self.session
                .as_ref()
                .map(PerspectiveSession::perspectives)
                .ok_or("No input graph".into()),
        )
    }
    #[func]
    fn projection(&mut self, perspective: GString, level: i64) -> GString {
        encode(
            self.session
                .as_mut()
                .ok_or_else(|| "No input graph".to_owned())
                .and_then(|s| s.projection(&perspective.to_string(), level.max(0) as usize)),
        )
    }
    #[func]
    fn matches(&self, filter: GString) -> GString {
        encode(
            self.session
                .as_ref()
                .ok_or_else(|| "No input graph".to_owned())
                .and_then(|s| s.matches(&filter.to_string())),
        )
    }
    #[func]
    fn search(&self, query: GString) -> GString {
        encode(
            self.session
                .as_ref()
                .ok_or_else(|| "No input graph".to_owned())
                .and_then(|s| s.search(&query.to_string())),
        )
    }
    #[func]
    fn stats(&self) -> GString {
        encode(
            self.session
                .as_ref()
                .map(PerspectiveSession::stats)
                .ok_or("No input graph".into()),
        )
    }
}
