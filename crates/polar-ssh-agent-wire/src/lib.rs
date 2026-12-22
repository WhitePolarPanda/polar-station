//! Bounded Unix agent transport for OpenSSH identity and signature requests.
#![cfg(unix)]
use anyhow::{ensure, Result};
use ssh_agent_lib::{
    agent::Session,
    proto::message::{Request, Response},
};
use ssh_encoding::{Decode, Encode};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::JoinSet,
};
use zeroize::Zeroizing;
mod private_listener;
pub use private_listener::bind_private;
const MAX_FRAME: usize = 65_536;
const MAX_CLIENTS: usize = 16;

/// Normal product shutdown joins client cancellation before returning. No
/// authorization or device queue is duplicated by this lifecycle adapter.
pub async fn serve_until<S: Session + Clone>(
    listener: UnixListener,
    agent: S,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    let slots = Arc::new(Semaphore::new(MAX_CLIENTS));
    let mut clients = JoinSet::new();
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            biased;
            _=&mut shutdown=>break Ok(()),
            accepted=listener.accept()=>{
                let (stream,_)=match accepted { Ok(value)=>value, Err(error)=>break Err(error.into()) };
                let credentials=match stream.peer_cred() { Ok(value)=>value, Err(error)=>break Err(error.into()) };
                if credentials.uid()!=unsafe{libc::geteuid()}{continue;}
                let Ok(permit)=slots.clone().try_acquire_owned() else{continue;};
                let session=agent.clone();
                clients.spawn(async move {let _permit=permit;let _=connection(stream,session).await;});
            }
            Some(_)=clients.join_next(),if !clients.is_empty()=>{}
        }
    };
    clients.abort_all();
    while clients.join_next().await.is_some() {}
    result
}
async fn connection(mut stream: UnixStream, mut agent: impl Session) -> Result<()> {
    loop {
        // ssh-agent-lib 0.6.0's codec has no size ceiling; use its actual message
        // implementations within our exact, bounded frame instead. Never log
        // decoded requests: even rejected AddIdentity can contain private bytes.
        let length =
            tokio::time::timeout(Duration::from_secs(60), stream.read_u32()).await?? as usize;
        ensure!(
            (1..=MAX_FRAME).contains(&length),
            "SSH frame exceeds capacity"
        );
        let mut input = Zeroizing::new(vec![0; length]);
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut input)).await??;
        // Only list/sign reach the upstream decoder; rejected key imports cannot
        // allocate sensitive backend key structures or mutate the shared owner.
        let response = if matches!(input[0], 11 | 13) {
            let mut bytes = input.as_slice();
            let request = Request::decode(&mut bytes)?;
            ensure!(bytes.is_empty(), "trailing SSH request bytes");
            tokio::time::timeout(Duration::from_secs(10), agent.handle(request))
                .await?
                .unwrap_or(Response::Failure)
        } else {
            Response::Failure
        };
        let mut output = Vec::new();
        response.encode(&mut output)?;
        ensure!(output.len() <= MAX_FRAME, "SSH response exceeds capacity");
        tokio::time::timeout(Duration::from_secs(5), async {
            stream.write_u32(output.len() as u32).await?;
            stream.write_all(&output).await
        })
        .await??;
    }
}
