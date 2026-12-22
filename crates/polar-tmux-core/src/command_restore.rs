//! One command queue per bounded group of managed Command launches.
use crate::{
    target::quote_tmux_argument as quote, TmuxClient, TmuxError, TmuxResult, TmuxSessionBinding,
    MANAGED_SESSION_MARKER,
};

pub struct TmuxCommandRestore<'a> {
    pub name: &'a str,
    pub directory: Option<&'a str>,
    pub command: &'a str,
    pub marker: &'a str,
}

// Reserve space for the tmux command header and the connection arguments.
// Each item returns only a numeric index, generation, Session ID and creation time.
const MAX_REQUEST: usize = 12 * 1024;
const MAX_ITEMS: usize = 32;

fn encoded_size(args: &[String]) -> usize {
    args.iter().map(|arg| quote(arg).len() + 1).sum::<usize>() + 5
}

impl TmuxCommandRestore<'_> {
    /// Reject an unsupported item before admitting it alongside other work.
    pub fn fits_restore_queue(&self) -> bool {
        if self.command.len() > MAX_REQUEST
            || self.name.len() > MAX_REQUEST
            || self.directory.is_some_and(|p| p.len() > MAX_REQUEST)
        {
            return false;
        }
        // Reserve space for the widest possible generation condition, even
        // if the first chunk has to start a new server.
        self.commands(
            usize::MAX,
            true,
            Some("18446744073709551615\t18446744073709551615\t/"),
        )
        .is_ok_and(|args| encoded_size(&args) + 32 <= MAX_REQUEST)
    }

    fn commands(
        &self,
        index: usize,
        retain: bool,
        generation: Option<&str>,
    ) -> TmuxResult<Vec<String>> {
        let Self {
            name,
            directory,
            command,
            marker,
        } = *self;
        crate::validate_session_name(name)?;
        if name.contains('#')
            || marker.is_empty()
            || marker.len() > 128
            || !marker
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || command.trim().is_empty()
            || command.contains('\0')
            || directory.is_some_and(|p| p.contains('\0'))
        {
            return Err(TmuxError::invalid_input(
                "invalid Command restore arguments",
            ));
        }
        let guard = if let Some(generation) = generation {
            let mut fields = generation.splitn(3, '\t');
            let mut number = || {
                fields
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
                    .ok_or_else(|| TmuxError::invalid_input("invalid restore server generation"))
            };
            let pid = number()?;
            let start = number()?;
            // A renamed live Session must not receive a second launch.
            let absent =
                format!("#{{==:#{{S:#{{?#{{==:#{{{MANAGED_SESSION_MARKER}}},{marker}}},1,}}}},}}");
            format!(
                "#{{&&:#{{&&:#{{==:#{{pid}},{pid}}},#{{==:#{{start_time}},{start}}}}},{absent}}}"
            )
        } else {
            // For a missing server, only our preceding creations may exist.
            format!("#{{==:#{{server_sessions}},{index}}}")
        };
        let dest = quote(&format!("={name}:"));
        let cwd = directory
            .map(|path| format!(" -c {}", quote(path)))
            .unwrap_or_default();
        // A failed new-session aborts this command group. Use an empty pane
        // until remain-on-exit is installed. Publish ownership only after
        // respawn succeeds, so an interrupted setup cannot look adopted.
        let retain = if retain { "on" } else { "off" };
        let branch = format!(
            "new-session -d -s {}{cwd} '' ; set-option -w -t {dest} remain-on-exit {retain} ; \
             respawn-pane -k -t {dest}{cwd} -- {} ; set-option -t {dest} {MANAGED_SESSION_MARKER} {marker} ; \
             display-message -p -t {dest} '{index}\t#{{pid}}\t#{{start_time}}\t#{{socket_path}}\t#{{session_id}}\t#{{session_created}}\t#{{{MANAGED_SESSION_MARKER}}}'",
            quote(name), quote(command));
        Ok(vec!["if-shell".into(), "-F".into(), guard, branch])
    }
}

impl TmuxClient {
    /// One submission per chunk. On any error the caller must observe all
    /// markers before deciding which work is live. Never replay a chunk.
    pub async fn restore_commands(
        &self,
        items: &[TmuxCommandRestore<'_>],
        expected: Option<&str>,
    ) -> TmuxResult<Vec<TmuxSessionBinding>> {
        self.restore_queue(items, expected, true).await
    }

    /// Dedicated Agents own their pane only until the CLI exits.
    pub async fn restore_agents(
        &self,
        items: &[TmuxCommandRestore<'_>],
        expected: Option<&str>,
    ) -> TmuxResult<Vec<TmuxSessionBinding>> {
        self.restore_queue(items, expected, false).await
    }

    async fn restore_queue(
        &self,
        items: &[TmuxCommandRestore<'_>],
        expected: Option<&str>,
        retain: bool,
    ) -> TmuxResult<Vec<TmuxSessionBinding>> {
        self.ensure_mutation_target()?;
        let gate = self.mutation_gate();
        let _guard = gate.lock().await;
        let mut generation = expected.map(str::to_owned);
        let mut bindings = Vec::with_capacity(items.len());
        while bindings.len() < items.len() {
            let first = bindings.len();
            let mut queue = vec![vec!["start-server".to_owned()]];
            let mut bytes = 32;
            for (i, item) in items.iter().enumerate().skip(first).take(MAX_ITEMS) {
                let args = item.commands(i, retain, generation.as_deref())?;
                bytes += encoded_size(&args);
                if bytes > MAX_REQUEST {
                    if i == first {
                        return Err(TmuxError::invalid_input(
                            "Command restore exceeds queue limit",
                        ));
                    }
                    break;
                }
                queue.push(args);
            }
            let end = first + queue.len() - 1;
            let output = self.run_checked_batch(queue).await?;
            let mut rows = output.lines();
            let invalid = || TmuxError::parse_failed("incomplete Command restore acknowledgement");
            for (i, item) in items.iter().enumerate().take(end).skip(first) {
                let fields: Vec<_> = rows.next().ok_or_else(invalid)?.split('\t').collect();
                let [index, pid, start, socket, id, created, marker] = fields.as_slice() else {
                    return Err(invalid());
                };
                let server = format!("{pid}\t{start}\t{socket}");
                if index.parse::<usize>().ok() != Some(i)
                    || *marker != item.marker
                    || generation.get_or_insert_with(|| server.clone()) != &server
                {
                    return Err(invalid());
                }
                crate::validate_stable_session_id(id)?;
                bindings.push(TmuxSessionBinding {
                    session_id: (*id).to_owned(),
                    managed_marker: Some((*marker).to_owned()),
                    server_generation: server,
                    created_unix_seconds: created.parse().map_err(|_| invalid())?,
                });
            }
            if rows.next().is_some() {
                return Err(invalid());
            }
        }
        Ok(bindings)
    }
}
