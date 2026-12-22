//! tmux has one status-format per Session but expands it for each client.
//! Only the option name is expanded twice. User content is never a format.
use crate::{
    target::quote_tmux_argument as quote, TmuxClient, TmuxError, TmuxResult, TmuxSessionBinding,
    TmuxTerminalClient, SESSION_PURPOSE,
};

const FORMAT: &str = "#{?#{!=:#{E:##{@polar_line_#{client_pid}_#{client_created}#}},},#{E:##{@polar_line_#{client_pid}_#{client_created}#}},#{T:@polar_original_status}}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxStatusClient {
    session: TmuxSessionBinding,
    client: TmuxTerminalClient,
    created: u64,
}

impl TmuxStatusClient {
    pub fn session(&self) -> &TmuxSessionBinding {
        &self.session
    }
    fn option(&self) -> String {
        format!("@polar_line_{}_{}", self.client.pid, self.created)
    }
}

impl TmuxClient {
    /// Resolve the private PTY receipt once. Reuse the creation time on Save
    /// and cleanup so a later attachment cannot inherit an old client's data.
    pub async fn status_client(
        &self,
        binding: &TmuxSessionBinding,
        client: &TmuxTerminalClient,
    ) -> TmuxResult<TmuxStatusClient> {
        client.validate()?;
        binding.condition()?;
        let row = self
            .run_checked([
                "display-message",
                "-p",
                "-c",
                &client.name,
                "-t",
                &binding.session_id,
                "#{client_pid} #{client_created} #{client_tty}",
            ])
            .await?;
        let mut parts = row.split_whitespace();
        let pid = parts.next().and_then(|n| n.parse::<u32>().ok());
        let created = parts.next().and_then(|n| n.parse::<u64>().ok());
        if pid != Some(client.pid) || parts.next() != Some(&client.name) {
            return Err(TmuxError::target_not_found("Status client disconnected"));
        }
        Ok(TmuxStatusClient {
            session: binding.clone(),
            client: client.clone(),
            created: created
                .ok_or_else(|| TmuxError::parse_failed("Invalid client creation time"))?,
        })
    }

    pub async fn set_client_status(
        &self,
        view: &TmuxStatusClient,
        text: &str,
        purpose: Option<&str>,
    ) -> TmuxResult<()> {
        let id = &view.session.session_id;
        let client = &view.client;
        let matches = format!("#{{&&:#{{==:#{{client_pid}},{}}},#{{&&:#{{==:#{{client_created}},{}}},#{{&&:#{{==:#{{client_tty}},{}}},#{{==:#{{client_session}},#{{session_name}}}}}}}}}}",client.pid,view.created,client.name);
        let guard = format!(
            "#{{&&:{},#{{==:#{{L:#{{?{matches},1,}}}},1}}}}",
            view.session.condition()?
        );
        // The final draw pass still interprets styles. Escape style introducers
        // without altering literal paths containing ordinary hashes.
        let literal = text
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .replace("#[", "##[");
        let line = if literal.is_empty() { " " } else { &literal };
        let mut commands = vec![
            format!("set-option -oqF -t '{id}' @polar_original_status '#{{status-format[0]}}'"),
            format!("set-option -t '{id}' {} {}", view.option(), quote(line)),
            format!("set-option -t '{id}' 'status-format[0]' {}", quote(FORMAT)),
            format!("set-option -t '{id}' status on"),
        ];
        if let Some(purpose) = purpose {
            commands.push(purpose_command(id, purpose)?);
        }
        self.guarded_status(id, guard, commands.join(" ; ")).await
    }

    pub async fn clear_client_status(&self, view: &TmuxStatusClient) -> TmuxResult<()> {
        let id = &view.session.session_id;
        self.guarded_status(
            id,
            view.session.condition()?,
            format!("set-option -qu -t '{id}' {}", view.option()),
        )
        .await
    }

    pub async fn set_bound_session_purpose(
        &self,
        binding: &TmuxSessionBinding,
        purpose: &str,
    ) -> TmuxResult<()> {
        let id = &binding.session_id;
        self.guarded_status(id, binding.condition()?, purpose_command(id, purpose)?)
            .await
    }

    pub(super) async fn guarded_status(
        &self,
        id: &str,
        guard: String,
        commands: String,
    ) -> TmuxResult<()> {
        self.ensure_mutation_target()?;
        let output = self
            .run_checked_owned(vec![
                "if-shell".into(),
                "-F".into(),
                "-t".into(),
                id.into(),
                guard,
                commands,
                "display-message -p POLAR_SESSION_IDENTITY_CHANGED".into(),
            ])
            .await?;
        if output.trim() == "POLAR_SESSION_IDENTITY_CHANGED" {
            return Err(TmuxError::target_not_found(
                "The original Session or client changed; its status bar was not refreshed",
            ));
        }
        Ok(())
    }
}
pub(super) fn purpose_command(id: &str, purpose: &str) -> TmuxResult<String> {
    if purpose.chars().count() > 128 || purpose.chars().any(char::is_control) {
        return Err(TmuxError::invalid_input("Invalid Session purpose"));
    }
    Ok(format!(
        "set-option -t '{id}' {SESSION_PURPOSE} {}",
        quote(&format!("v1:{purpose}:end"))
    ))
}
