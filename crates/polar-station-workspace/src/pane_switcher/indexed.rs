//! View state follows accepted layout bindings. No file, timer or transport.
use super::{project_one, Agent, Pane, Row};
use crate::reference_index::{BindingKey as Key, ViewReferences};
use polar_station_protocol::{ControlCenterProjectionV1, SessionKindV1};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Binding {
    pub id: String,
    pub hidden: bool,
    pub target: Option<String>,
    pub session: Option<String>,
    pub thread: Option<String>,
    pub kind: Option<String>,
    pub host: Option<String>,
    pub cwd: Option<String>,
}

impl Binding {
    fn key(&self) -> Option<Key> {
        Some(Key::Session(self.target.clone()?, self.session.clone()?))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SessionDisplay {
    pub display: crate::SessionDisplayFacts,
    pub can_restart: bool,
    kind: SessionKindV1,
    thread: Option<String>,
}

#[derive(PartialEq, Eq)]
struct Candidate {
    locations: HashSet<String>,
    agent: Agent,
}

#[derive(Default)]
struct Facts {
    sessions: HashMap<Key, Arc<SessionDisplay>>,
    agents: HashMap<Key, Vec<Arc<Candidate>>>,
}

impl Facts {
    fn from_control(p: &ControlCenterProjectionV1) -> Self {
        let mut facts = Self::default();
        for row in &p.sessions.rows {
            facts
                .sessions
                .entry(Key::Session(
                    row.identity.execution_target_id.clone(),
                    row.identity.tmux_session_id.clone(),
                ))
                .or_insert_with(|| {
                    Arc::new(SessionDisplay {
                        display: row.into(),
                        can_restart: row.can_restart_codex,
                        kind: row.session_kind,
                        thread: row.original_agent_id.clone(),
                    })
                });
        }
        for a in &p.agent_sessions {
            let target = &a.execution_target_id;
            let locations = a
                .terminals
                .iter()
                .filter(|x| &x.execution_target_id == target)
                .map(|x| x.tmux_session_id.clone())
                .collect();
            let agent = Agent {
                target: target.clone(),
                thread: a.thread_id.clone(),
                title: a.display_name.clone(),
                located: false,
                cwd: a.metadata.cwd.clone(),
                preview: a.metadata.preview.clone(),
                updated_at: a.metadata.updated_at,
            };
            facts.add_agent(Candidate { locations, agent });
        }
        facts
    }

    fn add_agent(&mut self, item: Candidate) {
        let item = Arc::new(item);
        let target = &item.agent.target;
        for name in &item.locations {
            self.agents
                .entry(Key::Session(target.clone(), name.clone()))
                .or_default()
                .push(item.clone());
        }
        self.agents
            .entry(Key::Thread(target.clone(), item.agent.thread.clone()))
            .or_default()
            .push(item);
    }

    fn resolve(&self, b: &Binding) -> (Pane, Option<Arc<SessionDisplay>>, Option<Key>) {
        let key = b.key();
        let session = key.as_ref().and_then(|k| self.sessions.get(k)).cloned();
        let kind = session
            .as_ref()
            .map(|s| match s.kind {
                SessionKindV1::Terminal => "terminal",
                SessionKindV1::Command => "command",
                SessionKindV1::CodexPlane => "codex_plane",
                SessionKindV1::ClaudePlane => "claude_plane",
            })
            .or(b.kind.as_deref())
            .unwrap_or("unknown_terminal");
        let thread = b
            .thread
            .clone()
            .or_else(|| session.as_ref()?.thread.clone());
        let mut pane = Pane {
            id: b.id.clone(),
            hidden: b.hidden,
            target: b.target.clone(),
            session: b.session.clone(),
            thread,
            kind: kind.to_owned(),
            host: session
                .as_ref()
                .map(|s| s.display.target_label.clone())
                .or_else(|| b.host.clone())
                .or_else(|| b.target.clone()),
            name: session.as_ref().map(|s| s.display.session_name.clone()),
            cwd: b.cwd.clone(),
            ..Default::default()
        };
        let mut by_thread = None;
        if matches!(kind, "unknown_terminal" | "codex_plane") {
            by_thread = b
                .target
                .as_ref()
                .zip(pane.thread.as_ref())
                .map(|(t, id)| Key::Thread(t.clone(), id.clone()));
            if let Some(matches) = by_thread
                .as_ref()
                .or(key.as_ref())
                .and_then(|k| self.agents.get(k))
            {
                for item in matches {
                    let mut a = item.agent.clone();
                    a.located = b
                        .session
                        .as_ref()
                        .is_some_and(|s| item.locations.contains(s));
                    pane.agents.push(a);
                }
            }
        }
        (pane, session, by_thread)
    }
}

#[derive(Default)]
struct View {
    tabs: HashMap<String, Tab>,
    dirty: BTreeSet<(String, usize)>,
    sequence: u64,
}
struct Tab {
    bindings: Vec<Binding>,
    visible: Vec<(usize, String)>,
    threads: Vec<Option<Key>>,
}

pub struct Change {
    pub tab: String,
    pub row: Row,
    pub session: Option<Arc<SessionDisplay>>,
}

pub struct ChangeSet {
    pub generation: u64,
    pub start: u64,
    pub end: u64,
    pub reset: bool,
    pub rows: Vec<Change>,
}

#[derive(Default)]
pub struct WorkspaceIndex {
    facts: Facts,
    views: HashMap<u64, View>,
    refs: ViewReferences,
    next: u64,
}

impl WorkspaceIndex {
    pub fn clear_control(&mut self) {
        self.replace(Facts::default());
    }

    pub fn control(&mut self, p: &ControlCenterProjectionV1) {
        self.replace(Facts::from_control(p));
    }
    fn replace(&mut self, next: Facts) {
        let old = std::mem::replace(&mut self.facts, next);
        let mut changes = HashSet::new();
        for key in old.sessions.keys().chain(self.facts.sessions.keys()) {
            if old.sessions.get(key) != self.facts.sessions.get(key) {
                changes.insert(key);
            }
        }
        for key in old.agents.keys().chain(self.facts.agents.keys()) {
            if old.agents.get(key) != self.facts.agents.get(key) {
                changes.insert(key);
            }
        }
        for key in changes {
            Self::mark(&self.refs, &mut self.views, key);
        }
    }

    fn mark(refs: &ViewReferences, views: &mut HashMap<u64, View>, key: &Key) {
        for (id, tab, i) in refs.affected(key) {
            if let Some(view) = views.get_mut(id) {
                view.dirty.insert((tab.clone(), *i));
            }
        }
    }
    pub fn session_changed(&mut self, target: &str, name: &str) {
        Self::mark(
            &self.refs,
            &mut self.views,
            &Key::Session(target.into(), name.into()),
        );
    }
    pub fn invalidate(&mut self) {
        for view in self.views.values_mut() {
            view.invalidate();
        }
    }
    pub fn open(&mut self) -> u64 {
        self.next = self.next.checked_add(1).expect("view ID overflow");
        self.views.insert(self.next, View::default());
        self.next
    }
    pub fn close(&mut self, id: u64) {
        if let Some(view) = self.views.remove(&id) {
            for (name, tab) in view.tabs {
                tab.detach(&mut self.refs, id, &name);
            }
        }
    }

    /// A structural refresh is published only after validating the entire input.
    /// An absent tab is also the unsubscribe operation for a folded group.
    pub fn bind(&mut self, id: u64, tabs: HashMap<String, Vec<Binding>>) -> Option<()> {
        for (name, bindings) in &tabs {
            let mut seen = HashSet::new();
            if name.is_empty()
                || bindings.len() > 9
                || bindings
                    .iter()
                    .any(|b| b.id.is_empty() || !seen.insert(&b.id))
            {
                return None;
            }
        }
        let view = self.views.get_mut(&id)?;
        view.tabs.retain(|name, tab| {
            if tabs.get(name) == Some(&tab.bindings) {
                return true;
            }
            tab.detach(&mut self.refs, id, name);
            false
        });
        view.dirty.retain(|(name, _)| view.tabs.contains_key(name));
        for (name, bindings) in tabs {
            if view.tabs.contains_key(&name) {
                continue;
            }
            let mut visible = Vec::new();
            for (i, b) in bindings.iter().enumerate() {
                if !b.hidden {
                    visible.push((i, b.id.clone()));
                }
                if let Some(key) = b.key() {
                    self.refs.track(key, id, &name, i);
                }
                view.dirty.insert((name.clone(), i));
            }
            view.tabs.insert(
                name,
                Tab {
                    visible,
                    threads: vec![None; bindings.len()],
                    bindings,
                },
            );
        }
        Some(())
    }

    pub fn read(&mut self, id: u64, sequence: u64) -> Option<ChangeSet> {
        let view = self.views.get_mut(&id)?;
        let reset = view.sequence != sequence || view.sequence == 0;
        if reset {
            view.invalidate();
        }
        let mut rows = Vec::with_capacity(view.dirty.len());
        for (name, i) in std::mem::take(&mut view.dirty) {
            let tab = view.tabs.get_mut(&name)?;
            let (pane, session, thread) = self.facts.resolve(&tab.bindings[i]);
            if tab.threads[i] != thread {
                if let Some(old) = tab.threads[i].take() {
                    self.refs.remove(&old, id, &name, i);
                }
                if let Some(key) = &thread {
                    self.refs.track(key.clone(), id, &name, i);
                }
                tab.threads[i] = thread;
            }
            let row = project_one(pane, i, tab.bindings.len(), &tab.visible);
            rows.push(Change {
                tab: name,
                row,
                session,
            });
        }
        let start = view.sequence;
        if reset || !rows.is_empty() {
            view.sequence = view.sequence.checked_add(1)?;
        }
        Some(ChangeSet {
            generation: id,
            start,
            end: view.sequence,
            reset,
            rows,
        })
    }
}

impl View {
    fn invalidate(&mut self) {
        for (name, tab) in &self.tabs {
            self.dirty
                .extend((0..tab.bindings.len()).map(|i| (name.clone(), i)));
        }
    }
}

impl Tab {
    fn detach(&self, refs: &mut ViewReferences, id: u64, name: &str) {
        for (i, b) in self.bindings.iter().enumerate() {
            if let Some(key) = b.key() {
                refs.remove(&key, id, name, i);
            }
            if let Some(key) = &self.threads[i] {
                refs.remove(key, id, name, i);
            }
        }
    }
}


