use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{bail, Result};
use clap::{Parser, Subcommand, ValueEnum};
use polar_tmux_core::{TmuxAvailability, TmuxClient, TmuxTarget};
use serde::Serialize;
use zeroize::{Zeroize, Zeroizing};

#[cfg(unix)]
mod channel_cli;

use polar_station_host::{host_identity, host_runtime, ssh_connection_manager};
#[cfg(unix)]
use polar_station_host::{local_ipc, pane_host};

#[derive(Debug, Parser)]
#[command(
    name = "polar-station-host",
    version,
    about = "Polar Station Host and control CLI"
)]
struct Cli {
    #[arg(long, global = true)]
    socket_name: Option<String>,

    #[arg(long, global = true)]
    ssh: Option<String>,

    #[arg(long, global = true)]
    wsl_distribution: Option<String>,

    #[arg(long, global = true, default_value = "tmux")]
    tmux_executable: String,

    #[arg(long, global = true, default_value_t = 10_000)]
    timeout_ms: u64,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[cfg(unix)]
    MobilePair {
        #[arg(long)]
        host_socket: Option<PathBuf>,
    },
    #[cfg(unix)]
    MobileRevoke {
        grant_id: uuid::Uuid,
        #[arg(long)]
        host_socket: Option<PathBuf>,
    },
    #[cfg(unix)]
    Connector {
        #[command(subcommand)]
        command: channel_cli::ConnectorCommand,
    },
    #[cfg(unix)]
    Imessage {
        #[command(subcommand)]
        command: channel_cli::ImessageCommand,
    },
    #[cfg(unix)]
    Telegram {
        #[command(subcommand)]
        command: channel_cli::TelegramCommand,
    },
    #[cfg(unix)]
    Codex {
        #[command(subcommand)]
        command: channel_cli::CodexCommand,
    },
    Host {
        #[arg(value_parser = ["start","stop","restart","status"])]
        action: Option<String>,
        #[arg(long, default_value = "127.0.0.1:47820")]
        listen: SocketAddr,
        #[arg(long)]
        target_config: Option<PathBuf>,
        #[arg(long)]
        ipc_socket: Option<PathBuf>,
        #[arg(long)]
        runtime_data_root: Option<PathBuf>,
        #[arg(long)]
        advertise: bool,
        #[arg(long)]
        parent_lease_stdin: bool,
    },
    PaneHost {
        #[arg(long)]
        channel_id: String,
        #[arg(long)]
        channel_generation: u64,
        #[arg(long)]
        control_socket: PathBuf,
        #[arg(long)]
        host_socket: Option<PathBuf>,
        #[arg(long, requires = "initial_session")]
        initial_execution_target: Option<String>,
        #[arg(long, requires = "initial_execution_target")]
        initial_session: Option<String>,
        #[arg(long, requires = "initial_session")]
        initial_source: Option<String>,
    },
    #[cfg(unix)]
    #[command(hide = true)]
    ToolSetupTerminal {
        #[arg(long)]
        host_socket: PathBuf,
        #[arg(long)]
        setup_id: String,
    },
    PairingPayload,
    Availability,
    Version,
    Sessions,
    Windows {
        session: String,
    },
    Panes {
        target: String,
    },
    Clients,
    Snapshot,
    NewSession {
        name: String,
        #[arg(long)]
        working_directory: Option<String>,
        #[arg(long)]
        command: Option<String>,
    },
    KillSession {
        target: String,
    },
    CreateWindow {
        session: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        working_directory: Option<String>,
        #[arg(long)]
        command: Option<String>,
    },
    KillWindow {
        target: String,
    },
    RenameWindow {
        target: String,
        name: String,
    },
    SplitPane {
        target: String,
        #[arg(long)]
        horizontal: bool,
        #[arg(long)]
        working_directory: Option<String>,
        #[arg(long)]
        command: Option<String>,
    },
    KillPane {
        target: String,
    },
    SelectPane {
        target: String,
    },
    ResizePane {
        target: String,
        direction: ResizeDirectionArg,
        amount: u16,
    },
    SendKeys {
        target: String,
        #[arg(required = true)]
        keys: Vec<String>,
    },
    SendText {
        target: String,
        text: String,
        #[arg(long)]
        enter: bool,
    },
    SwitchClient {
        client: String,
        session: String,
    },
    CapturePane {
        target: String,
        #[arg(long)]
        history: bool,
    },
    #[cfg(feature = "codex-control")]
    #[command(hide = true)]
    ColumbusInputsV1,
    #[command(hide = true)]
    CodexNotify {
        payload: String,
    },
    #[command(hide = true, trailing_var_arg = true)]
    SftpChannel {
        #[arg(long)]
        target_id: String,
        #[arg(long)]
        generation: u64,
        #[arg(long)]
        managed_bridge: Option<String>,
        #[arg(allow_hyphen_values = true)]
        ssh_args: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ResizeDirectionArg {
    Left,
    Right,
    Up,
    Down,
}

impl From<ResizeDirectionArg> for polar_station_protocol::ResizeDirection {
    fn from(value: ResizeDirectionArg) -> Self {
        match value {
            ResizeDirectionArg::Left => Self::Left,
            ResizeDirectionArg::Right => Self::Right,
            ResizeDirectionArg::Up => Self::Up,
            ResizeDirectionArg::Down => Self::Down,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<()> {
    polar_station_host::run_standalone_runtime(run_cli())
}

#[cfg(target_os = "macos")]
fn main() -> Result<()> {
    polar_station_host::run_with_messages_main_thread(run_cli())
}

async fn run_cli() -> Result<()> {
    polar_station_host::operation_trace::init();
    tracing::info!(target: "polar_station_operation", component="Host", event="process_entry");

    let cli = Cli::parse();
    if let Commands::Host {
        action, listen, target_config, ipc_socket, runtime_data_root, advertise, parent_lease_stdin,
    } = cli.command {
        if cli.ssh.is_some() || cli.wsl_distribution.is_some() {
            bail!("Host execution targets must come from --target-config; global --ssh/--wsl-distribution are one-shot CLI options");
        }
        if let Some(action) = action {
            let service = polar_station_settings::host_lifetime::HostLifetime::local()?;
            if action != "status" { service.control(&action)?; }
            if service.managed()? {
                println!("Running (PID {})", service.pid()?.map_or_else(|| "unknown".into(), |pid|pid.to_string()));
            } else if service.paused()? { println!("Stopped until Start Host"); }
            else { println!("Stopped"); }
            return Ok(());
        }
        let execution = host_runtime::StationExecutionResources::with_local_tmux(
            cli.tmux_executable, Duration::from_millis(cli.timeout_ms),
            cli.socket_name, target_config.as_deref(),
        )?;
        return host_runtime::run_config(host_runtime::HostRuntimeConfig {
            composition: host_runtime::HostRuntimeComposition::StandalonePolarStation,
            execution,
            companion_listen: listen,
            ipc_socket,
            runtime_data_root,
            advertise,
            parent_lease_stdin,
        }).await;
    }
    // Old user-owned config.toml files may still invoke this command.
    // Acknowledge it without interpreting the payload or touching tmux.
    if matches!(cli.command, Commands::CodexNotify { .. }) {
        return Ok(());
    }
    let client = make_client(&cli).await?;
    match cli.command {
        #[cfg(unix)]
        Commands::MobilePair { host_socket } => mobile_pair(host_socket).await,
        #[cfg(unix)]
        Commands::MobileRevoke { grant_id, host_socket } => mobile_revoke(grant_id, host_socket).await,
        #[cfg(unix)]
        Commands::Imessage { command } => channel_cli::imessage(command).await,
        #[cfg(unix)]
        Commands::Connector { command } => channel_cli::connector(command).await,
        #[cfg(unix)]
        Commands::Telegram { command } => channel_cli::telegram(command).await,
        #[cfg(unix)]
        Commands::Codex { command } => channel_cli::codex(command).await,
        Commands::Host { .. } => unreachable!("Host startup precedes the direct CLI"),
        #[cfg(unix)]
        Commands::ToolSetupTerminal { host_socket, setup_id } => {
            let code = pane_host::run_tool_setup_terminal(&host_socket, setup_id).await?;
            if code != 0 {
                std::process::exit(i32::from(code));
            }
            Ok(())
        }
        Commands::PaneHost {
            channel_id,
            channel_generation,
            control_socket,
            host_socket,
            initial_execution_target,
            initial_session,
            initial_source,
        } => {
            #[cfg(unix)]
            {
                let host_socket = match host_socket {
                    Some(path) => path,
                    None => local_ipc::default_socket_path()?,
                };
                pane_host::run(
                    channel_id,
                    channel_generation,
                    &control_socket,
                    &host_socket,
                    initial_execution_target.as_deref(),
                    initial_session.as_deref(),
                    initial_source.as_deref().map(serde_json::from_str).transpose()?,
                )
                .await
            }
            #[cfg(not(unix))]
            {
                let _ = (
                    channel_id,
                    channel_generation,
                    control_socket,
                    host_socket,
                    initial_execution_target,
                    initial_session,
                    initial_source,
                );
                bail!("pane-host mode is unavailable on this platform")
            }
        }
        Commands::PairingPayload => {
            let identity = host_identity::HostIdentity::load_platform_isolated()?;
            print_sensitive_json(&pairing_payload(&identity))
        }
        Commands::Availability => match client.availability().await? {
            TmuxAvailability::Available { version } => {
                print_json(&serde_json::json!({"available": true, "version": version}))
            }
            TmuxAvailability::ExecutableMissing { executable } => {
                print_json(&serde_json::json!({"available": false, "executable": executable}))
            }
        },
        Commands::Version => print_json(&client.version().await?),
        Commands::Sessions => print_json(&client.list_sessions().await?),
        Commands::Windows { session } => print_json(&client.list_windows(&session).await?),
        Commands::Panes { target } => print_json(&client.list_panes(&target).await?),
        Commands::Clients => print_json(&client.list_clients().await?),
        Commands::Snapshot => print_json(&client.snapshot().await?),
        Commands::NewSession {
            name,
            working_directory,
            command,
        } => print_json(
            &client
                .create_session(&name, working_directory.as_deref(), command.as_deref())
                .await?,
        ),
        Commands::KillSession { target } => {
            client.kill_session(&target).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::CreateWindow {
            session,
            name,
            working_directory,
            command,
        } => print_json(
            &client
                .create_window(
                    &session,
                    name.as_deref(),
                    working_directory.as_deref(),
                    command.as_deref(),
                )
                .await?,
        ),
        Commands::KillWindow { target } => {
            client.kill_window(&target).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::RenameWindow { target, name } => {
            print_json(&client.rename_window(&target, &name).await?)
        }
        Commands::SplitPane {
            target,
            horizontal,
            working_directory,
            command,
        } => print_json(
            &client
                .split_pane(
                    &target,
                    horizontal,
                    working_directory.as_deref(),
                    command.as_deref(),
                )
                .await?,
        ),
        Commands::KillPane { target } => {
            client.kill_pane(&target).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::SelectPane { target } => {
            client.select_pane(&target).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::ResizePane {
            target,
            direction,
            amount,
        } => {
            client
                .resize_pane(&target, direction.into(), amount)
                .await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::SendKeys { target, keys } => {
            client.send_keys(&target, &keys).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::SendText {
            target,
            text,
            enter,
        } => {
            client.send_text(&target, &text, enter).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::SwitchClient {
            client: name,
            session,
        } => {
            client.switch_client(&name, &session).await?;
            print_json(&serde_json::json!({"accepted": true}))
        }
        Commands::CapturePane { target, history } => print_json(&serde_json::json!({
            "text": client.capture_pane(&target, history).await?
        })),
        #[cfg(feature = "codex-control")]
        Commands::ColumbusInputsV1 => {
            use std::io::{Read, Write};
            let mut input = Vec::new();
            std::io::stdin().take(16385).read_to_end(&mut input)?;
            if input.len() > 16384 { bail!("oversized Columbus request"); }
            let output = polar_station_host::export_inputs(&input).await?;
            std::io::stdout().write_all(&output)?;
            Ok(())
        }
        Commands::CodexNotify { .. } => Ok(()),
        Commands::SftpChannel {
            target_id,
            generation,
            managed_bridge,
            ssh_args,
        } => {
            #[cfg(unix)]
            {
                ssh_connection_manager::serve_mount_sftp(&target_id, generation, managed_bridge.as_deref(), &ssh_args).await?;
                Ok(())
            }
            #[cfg(not(unix))]
            {
                let _ = (target_id, generation, managed_bridge, ssh_args);
                bail!("SFTP channel mode is unavailable on this platform")
            }
        }
    }
}

#[derive(Serialize)]
struct PairingPayload {
    schema: &'static str,
    host_id: String,
    pairing_code: String,
}

impl Drop for PairingPayload {
    fn drop(&mut self) {
        self.pairing_code.zeroize();
    }
}

fn pairing_payload(identity: &host_identity::HostIdentity) -> PairingPayload {
    PairingPayload {
        schema: "polar-tmux-pairing-payload-v1",
        host_id: identity.host_id().to_string(),
        pairing_code: identity.pairing_code().to_string(),
    }
}

async fn make_client(cli: &Cli) -> Result<TmuxClient> {
    let target = if let Some(destination) = &cli.ssh {
        TmuxTarget::ssh(destination)
    } else if cli.wsl_distribution.is_some() {
        TmuxTarget::wsl(cli.wsl_distribution.clone())
    } else {
        TmuxTarget::Local
    };
    let client = TmuxClient::new(target)
        .with_tmux_executable(cli.tmux_executable.clone())
        .with_command_timeout(Duration::from_millis(cli.timeout_ms));
    let client = match &cli.socket_name {
        Some(socket_name) => client.with_socket_name(socket_name),
        None => client,
    };
    if let Some(destination) = &cli.ssh {
        // The direct CLI owns an isolated lease whose supervisor is dropped
        // with the executor after the command completes.
        let manager = ssh_connection_manager::SshConnectionManager::system(
            ssh_connection_manager::platform_ssh_runtime_root().join(format!("c{}", std::process::id())),
        );
        let lease = manager.acquire("cli-direct", destination).await?;
        return Ok(ssh_connection_manager::tmux_client_for_lease(client, manager, lease)?);
    }
    Ok(client)
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn print_sensitive_json(value: &impl serde::Serialize) -> Result<()> {
    let encoded = Zeroizing::new(serde_json::to_string_pretty(value)?);
    println!("{}", encoded.as_str());
    Ok(())
}

#[cfg(unix)]
async fn mobile_pair(host_socket: Option<PathBuf>) -> Result<()> {
    use polar_station_client::session_client::SessionClient;
    use polar_station_protocol::mobile_wire::{
        MobileOwnerRequestV1 as Request, MobileOwnerStatusV1 as Status,
    };
    use std::io::Write;
    let path = match host_socket {
        Some(path) => path,
        None => local_ipc::default_socket_path()?,
    };
    let client = SessionClient::new(path, local_ipc::effective_uid(), None);
    print!("Six-digit code shown on the iPhone: ");
    std::io::stdout().flush()?;
    let mut code = Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut code)?;
    let Status::Waiting { offer_id, .. } = client
        .mobile_owner(Request::Begin {
            code: code.trim().into(),
        })
        .await?
    else {
        bail!("Station Host did not create a pairing request");
    };
    code.zeroize();
    println!("Waiting for the iPhone to confirm the Host.");
    let until = tokio::time::Instant::now() + Duration::from_secs(180);
    while tokio::time::Instant::now() < until {
        match client.mobile_owner(Request::Status { offer_id }).await? {
            Status::ApprovalRequired {
                device_name,
                device_node_id,
                ..
            } => {
                println!("Device: {device_name} ({})", &device_node_id[..12]);
                print!("Approve access to the configured Station execution targets? [y/N] ");
                std::io::stdout().flush()?;
                let mut decision = String::new();
                std::io::stdin().read_line(&mut decision)?;
                let allow = decision.trim().eq_ignore_ascii_case("y");
                client
                    .mobile_owner(Request::Decide { offer_id, allow })
                    .await?;
                if !allow {
                    println!("Pairing declined.");
                    return Ok(());
                }
                break;
            }
            Status::Denied { .. } => bail!("Station pairing expired or was denied"),
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
    while tokio::time::Instant::now() < until {
        match client.mobile_owner(Request::Status { offer_id }).await? {
            Status::Approved { offer_id } | Status::Activated { offer_id } => {
                println!("Approved. The iPhone can now verify its Station directory.");
                println!("Grant ID: {offer_id}");
                return Ok(());
            }
            Status::Denied { .. } => bail!("Station pairing expired or was denied"),
            _ => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    bail!("Station pairing expired")
}

#[cfg(unix)]
async fn mobile_revoke(grant_id: uuid::Uuid, host_socket: Option<PathBuf>) -> Result<()> {
    use polar_station_client::session_client::SessionClient;
    use polar_station_protocol::mobile_wire::{MobileOwnerRequestV1, MobileOwnerStatusV1};
    let path = match host_socket {
        Some(path) => path,
        None => local_ipc::default_socket_path()?,
    };
    let client = SessionClient::new(path, local_ipc::effective_uid(), None);
    let status = client
        .mobile_owner(MobileOwnerRequestV1::Revoke { grant_id })
        .await?;
    anyhow::ensure!(
        matches!(status, MobileOwnerStatusV1::Revoked),
        "Station Host did not confirm revocation"
    );
    println!("Grant {grant_id} is revoked.");
    Ok(())
}


