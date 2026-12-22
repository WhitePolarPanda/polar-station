//! Single-use local Codex client. Data travels only on stdin/stdout and a Unix socket.
#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    use anyhow::{ensure, Context};
    use polar_station_codex_inputs::{Request, Scan, ITEMS_PER_PAGE, LIMIT};
    use serde_json::{json, Value};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    use tungstenite::Message;

    let mut args = std::env::args_os().skip(1);
    if let Some(arg) = args.next() {
        ensure!(
            arg == "--version" && args.next().is_none(),
            "invalid argument"
        );
        println!("columbus-inputs-v1");
        return Ok(());
    }
    let mut input = Vec::new();
    std::io::stdin().take(16385).read_to_end(&mut input)?;
    ensure!(input.len() <= 16384, "invalid request length");
    let req: Request = serde_json::from_slice(&input)?;
    ensure!(
        req.socket.is_absolute() && !req.thread.is_empty(),
        "invalid source"
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    let socket = UnixStream::connect(&req.socket)?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (mut ws, _) = tungstenite::client("ws://localhost/", socket)
        .map_err(|_| anyhow::anyhow!("Codex handshake failed"))?;
    let mut scan = Scan::new(req.boundary.as_deref(), req.cursor.as_deref());
    let mut id = 1;
    ws.send(Message::Text(
        json!({"id":id,"method":"initialize","params":{
            "clientInfo":{"name":"polar_station","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }})
        .to_string(),
    ))?;
    let batch = loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("history timeout")?;
        ws.get_mut().set_read_timeout(Some(remaining))?;
        let Message::Text(body) = ws.read()? else {
            continue;
        };
        let response: Value = serde_json::from_str(&body)?;
        if response["id"].as_u64() != Some(id) {
            continue;
        }
        if id == 1 {
            ensure!(response["result"].is_object(), "initialization rejected");
            ws.send(Message::Text(
                json!({"method":"initialized","params":{}}).to_string(),
            ))?;
        } else if response.get("error").is_some() {
            break scan.rejected()?;
        } else if !scan.push(&response["result"])? {
            break scan.finish();
        }
        id += 1;
        ws.send(Message::Text(json!({"id":id,"method":"thread/items/list","params":{
            "threadId":req.thread,"limit":ITEMS_PER_PAGE,"cursor":scan.cursor(),"sortDirection":"desc"
        }}).to_string()))?;
    };
    let output = serde_json::to_vec(&batch)?;
    ensure!(output.len() <= LIMIT, "history batch too large");
    std::io::stdout().write_all(&output)?;
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    std::process::exit(1)
}
