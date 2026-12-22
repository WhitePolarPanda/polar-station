//! OSC 7501 is a display hint on an already guarded tmux PTY. Never respond to
//! queries, retain terminal messages or interpret a status as a thread identity.
use polar_station_protocol::SessionAttentionStateV1 as State;

const PREFIX: &[u8] = b"\x1b]7501;";
const LIMIT: usize = 4096 - PREFIX.len() - 2;

#[derive(Default)]
pub(super) struct Decoder {
    matched: usize,
    length: usize,
    st: bool,
    // Only the first bytes of a field are needed to recognize id and state.
    field: [u8; 17],
    used: usize,
    state: Option<State>,
}

impl Decoder {
    /// Fold a redraw to the last complete root report. Never modify output.
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Option<State> {
        let mut last = None;
        for &b in bytes {
            if self.matched < PREFIX.len() {
                if b == PREFIX[self.matched] {
                    self.matched += 1;
                } else {
                    self.matched = usize::from(b == 0x1b);
                }
                continue;
            }
            if self.st || b == 7 {
                if ((self.st && b == b'\\') || (!self.st && b == 7))
                    && self.end_field()
                    && self.state.is_some()
                {
                    last = self.state;
                }
                // An incomplete report immediately followed by another OSC.
                let restart = if self.st && b == b']' {
                    2
                } else {
                    usize::from(b == 0x1b)
                };
                *self = Self {
                    matched: restart,
                    ..Self::default()
                };
            } else if b == 0x1b {
                self.st = true;
            } else if self.length == LIMIT
                || b.is_ascii_control()
                || (b == b':' && !self.end_field())
            {
                *self = Self::default();
            } else {
                self.length += 1;
                if b != b':'
                    && self.used < self.field.len()
                    && (!self.field[..self.used].contains(&b'=')
                        || self.field[..self.used].starts_with(b"state="))
                {
                    self.field[self.used] = b;
                    self.used += 1;
                }
            }
        }
        last
    }

    fn end_field(&mut self) -> bool {
        let field = &self.field[..self.used];
        self.used = 0;
        if field.starts_with(b"id=") || !field.contains(&b'=') || field.starts_with(b"=") {
            return false;
        }
        if let Some(value) = field.strip_prefix(b"state=") {
            if self.state.is_some() {
                return false;
            }
            self.state = Some(match value {
                b"idle" => State::Idle,
                b"working" => State::Working,
                b"done" => State::ReviewReady,
                b"blocked" => State::NeedsAttention,
                b"error" => State::Failed,
                b"clear" => State::Unknown,
                _ => return false,
            });
        }
        true
    }
}

use super::super::session_registry::{program_status::ProgramChange, SessionRegistry};
use polar_station_protocol::{SessionKeyV1, SshTransportGenerationV1};

pub(super) struct View {
    key: SessionKeyV1,
    nonce: u64,
    transport: Option<SshTransportGenerationV1>,
    decoder: Decoder,
    last: Option<State>,
}

impl View {
    pub(super) fn new(
        key: SessionKeyV1,
        nonce: u64,
        transport: Option<SshTransportGenerationV1>,
    ) -> Self {
        Self {
            key,
            nonce,
            transport,
            decoder: Decoder::default(),
            last: None,
        }
    }

    pub(super) async fn observe(&mut self, sessions: &SessionRegistry, bytes: &[u8]) {
        let report = self.decoder.feed(bytes);
        let (state, change) = match (self.last, report) {
            (None, initial) => {
                let state = initial.unwrap_or(State::Unknown);
                (state, ProgramChange::Attach(state))
            }
            (Some(last), Some(state)) if last != state => (state, ProgramChange::Report(state)),
            _ => return,
        };
        self.last = Some(state);
        self.publish(sessions, change).await;
    }

    pub(super) async fn detach(self, sessions: &SessionRegistry) {
        self.publish(sessions, ProgramChange::Detach).await;
    }

    async fn publish(&self, sessions: &SessionRegistry, change: ProgramChange) {
        if let Err(error) = sessions
            .program_change(&self.key, self.transport.as_ref(), self.nonce, change)
            .await
        {
            tracing::warn!(%error, "terminal program state rejected");
        }
    }
}


