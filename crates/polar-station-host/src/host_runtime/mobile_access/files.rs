//! A single authenticated transfer consumes the socket. SFTP has no authority
//! to resolve Host paths, create directories or start an SSH connection.
use super::*;
use polar_station_protocol::mobile_file_wire::*;
use polar_station_runtime::services::resource_service::mobile_files::PreparedFile;
use russh_sftp::{
    protocol::{Data, FileAttributes, Handle, OpenFlags, Status, StatusCode},
    server::Handler,
};
use std::{io, num::NonZeroUsize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

impl MobileAccess {
    pub(super) async fn file_query(
        &self,
        certificate: &str,
        request: &MobileRpcRequestV1,
    ) -> Result<Value, ProtocolError> {
        let grant = self.mobile_grant(certificate).await?;
        let state = self
            .state
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)?;
        let map_error = |e: io::Error| match e.kind() {
            io::ErrorKind::PermissionDenied => denied(),
            io::ErrorKind::NotFound => ProtocolError::new(
                "file_missing",
                "File unavailable. Refresh the directory.",
                true,
            ),
            _ => ProtocolError::new(
                "file_unavailable",
                "File operation failed. Check the location and permissions.",
                true,
            ),
        };
        let page = if request.method == MOBILE_FILE_ATTACHMENTS_METHOD {
            #[cfg(feature = "codex-control")]
            {
                let input: MobileAttachmentRequestV1 = params(request)?;
                let auth: MobileAuthorizationV1 =
                    serde_json::from_str(&grant.authorization).map_err(|_| denied())?;
                if !auth.validate() || !auth.read.contains(&ExecutionTarget::local()) {
                    return Err(denied());
                }
                let (target, owner, endpoint, thread, revision) = match &input.source {
                    MobileChatSourceV1::Session(locator) => {
                        let target = &locator.session_key.execution_target;
                        if locator.host_node_id != self.node_id || !auth.write.contains(target) {
                            return Err(denied());
                        }
                        let (entry, _, _, _) = self.selected_session(&state, locator).await?;
                        let backend = Backend {
                            state: (*state).clone(),
                        };
                        let binding = backend.original_codex_binding(&entry).await?;
                        (
                            target.clone(),
                            binding.owner_host_id,
                            binding.endpoint_id,
                            binding.thread_id,
                            binding.revision,
                        )
                    }
                    MobileChatSourceV1::Notice(id) => {
                        let (origin, target) = self.notice_origin(&state, id, &auth).await?;
                        if !auth.write.contains(&target) {
                            return Err(denied());
                        }
                        (
                            target,
                            origin.owner_host_id,
                            origin.endpoint_id,
                            origin.thread_id,
                            0,
                        )
                    }
                };
                let key = polar_station_session::codex_recipient(&owner, &endpoint, &thread)
                    .ok_or_else(changed_session)?;
                let scope = fingerprint(
                    &serde_json::to_vec(&(
                        &grant.grant_id,
                        grant.revision,
                        &input.source,
                        revision,
                        &key,
                    ))
                    .map_err(|_| unavailable())?,
                );
                if self.mobile_grant(certificate).await? != grant {
                    return Err(revoked());
                }
                let control = state.codex.clone().ok_or_else(unavailable)?;
                let response = Box::pin(state.resources.mobile_attachments(
                    control,
                    target.as_str(),
                    key,
                    scope,
                    &auth,
                    input.action,
                ))
                .await
                .map_err(|reason| ProtocolError::new("attachment_unavailable", &reason, false))?;
                serde_json::to_value(response)
            }
            #[cfg(not(feature = "codex-control"))]
            return Err(unavailable());
        } else if request.method == MOBILE_FILE_LIVE_METHOD {
            #[cfg(feature = "codex-control")]
            {
                let input: MobileLiveFileHitV1 = params(request)?;
                serde_json::to_value(self.live_reference(&state, certificate, &grant, input).await?)
            }
            #[cfg(not(feature = "codex-control"))]
            return Err(unavailable());
        } else if request.method == MOBILE_FILE_REFERENCE_METHOD {
            #[cfg(feature = "codex-control")]
            {
                let input: MobileFileReferenceV1 = params(request)?;
                let resolution = self.chat_reference(&state, certificate, &grant, input).await?;
                serde_json::to_value(resolution)
            }
            #[cfg(not(feature = "codex-control"))]
            return Err(unavailable());
        } else if request.method == MOBILE_FILE_BROWSER_METHOD {
            serde_json::to_value(
                state
                    .resources
                    .mobile_browser(&grant, params(request)?)
                    .await
                    .map_err(map_error)?,
            )
        } else {
            serde_json::to_value(
                state
                    .resources
                    .mobile_history(&grant, params(request)?)
                    .await
                    .map_err(map_error)?,
            )
        }
        .map_err(|_| unavailable())?;
        if self.mobile_grant(certificate).await? != grant {
            return Err(revoked());
        }
        Ok(page)
    }

    async fn prepare_file(
        &self,
        certificate: &str,
        request: &MobileRpcRequestV1,
    ) -> Result<(ActiveMobileGrant, PreparedFile), ProtocolError> {
        let grant = self.mobile_grant(certificate).await?;
        let state = self
            .state
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)?;
        let file = state
            .resources
            .prepare_mobile_file(&grant, params(request)?)
            .await
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => denied(),
                io::ErrorKind::NotFound => ProtocolError::new(
                    "file_missing",
                    "The local copy or History folder is missing",
                    false,
                ),
                io::ErrorKind::InvalidInput => {
                    ProtocolError::new("invalid_request", "Invalid file request", false)
                }
                _ => {
                    ProtocolError::new("file_unavailable", "Could not prepare the local file", true)
                }
            })?;
        Ok((grant, file))
    }

    pub(super) async fn file_connection(
        &self,
        mut ws: MobileSocket,
        certificate: &str,
        request: MobileRpcRequestV1,
    ) -> Result<()> {
        let mut revocations = self.revocations.subscribe();
        let (reply, transfer) = match self.prepare_file(certificate, &request).await {
            Err(error) => (MobileRpcResultV1::Error(error), None),
            Ok((grant, file)) => {
                ensure!(
                    self.mobile_grant(certificate).await.ok().as_ref() == Some(&grant),
                    "Device authorization changed"
                );
                (
                    MobileRpcResultV1::Result(serde_json::to_value(&file.ready)?),
                    (!file.ready.unchanged).then_some((grant, file)),
                )
            }
        };
        let response = MobileRpcResponseV1 {
            version: MOBILE_VERSION,
            request_id: request.request_id,
            payload: reply,
        };
        timeout(
            HANDSHAKE_DURATION,
            ws.send(Message::Text(serde_json::to_string(&response)?)),
        )
        .await??;
        let Some((grant, file)) = transfer else {
            // A flushed response may still be queued in SCTP. Immediately
            // dropping the detached channel can reset it before the peer
            // reads the cache confirmation. Drive the WebSocket close until
            // the peer replies or releases its one-shot socket.
            let _ = timeout(HANDSHAKE_DURATION, async {
                if ws.close(None).await.is_ok() {
                    let _ = ws.next().await;
                }
            })
            .await;
            return Ok(());
        };
        let mut wire =
            polar_tunnel::wss::from_upgraded(ws, NonZeroUsize::new(MOBILE_FILE_FRAME).unwrap())?;
        // server::run spawns a detached worker. Its only access to the peer
        // goes through this bounded stream, dropped on revoke or cancellation.
        let (mut bridge, stream) = tokio::io::duplex(65536);
        let handler = SingleFile {
            
            
            offset: file.ready.prefix.map_or(0, |v| v.size),
            digest: file.digest.clone(),
            file: Some(file),
            opened: false,
            stores: self.stores.clone(),
            certificate: certificate.into(),
            grant: grant.clone(),
        };
        russh_sftp::server::run(stream, handler).await;
        let pump = tokio::io::copy_bidirectional(&mut bridge, &mut wire);
        let remaining = grant.expires_at_ms.saturating_sub(now_ms()).max(0) as u64;
        let expiry = tokio::time::sleep(Duration::from_millis(remaining));
        tokio::pin!(pump, expiry);
        loop {
            tokio::select! {
                _ = &mut expiry => anyhow::bail!("Device authorization expired"),
                result = &mut pump => { result?; return Ok(()) }
                _ = revocations.recv() => {
                    ensure!(self.mobile_grant(certificate).await.ok().as_ref() == Some(&grant), "Device authorization changed");
                }
            }
        }
    }
}

struct SingleFile {
    
    
    file: Option<PreparedFile>,
    opened: bool,
    offset: u64,
    digest: Sha256,
    stores: MobileStores,
    certificate: String,
    grant: ActiveMobileGrant,
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

impl SingleFile {
    fn check(&self, handle: &str, offset: u64) -> Result<(), StatusCode> {
        if handle != MOBILE_FILE_OBJECT || !self.opened || self.offset != offset {
            return Err(StatusCode::PermissionDenied);
        }
        Ok(())
    }
}

impl Handler for SingleFile {
    type Error = StatusCode;
    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        flags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let file = self.file.as_ref().ok_or(StatusCode::PermissionDenied)?;
        let expected = if file.incoming.is_some() && file.ready.prefix.is_some() {
            OpenFlags::WRITE
        } else if file.incoming.is_some() {
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE
        } else {
            OpenFlags::READ
        };
        if self.opened || filename != MOBILE_FILE_OBJECT || flags.bits() != expected.bits() {
            return Err(StatusCode::PermissionDenied);
        }
        self.opened = true;
        Ok(Handle {
            id,
            handle: MOBILE_FILE_OBJECT.into(),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        self.check(&handle, offset)?;
        let file = self.file.as_mut().ok_or(StatusCode::PermissionDenied)?;
        if file.incoming.is_some() || len == 0 {
            return Err(StatusCode::PermissionDenied);
        }
        let remaining = file.ready.version.size - self.offset;
        if remaining == 0 {
            return Err(StatusCode::Eof);
        }
        let mut data = vec![0; remaining.min(u64::from(len)).min(65536) as usize];
        file.file
            .read_exact(&mut data)
            .await
            .map_err(|_| StatusCode::Failure)?;
        self.digest.update(&data);
        self.offset += data.len() as u64;
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        self.check(&handle, offset)?;
        let file = self.file.as_mut().ok_or(StatusCode::PermissionDenied)?;
        if file.incoming.is_none() || data.len() as u64 > file.ready.version.size - self.offset {
            return Err(StatusCode::PermissionDenied);
        }
        if file.file.write_all(&data).await.is_err() {
            self.file = None;
            return Err(StatusCode::Failure);
        }
        self.digest.update(&data);
        self.offset += data.len() as u64;
        
        if file.incoming.as_mut().unwrap().wrote(data.len()).is_err() {
            self.file = None;
            return Err(StatusCode::Failure);
        }
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.check(&handle, self.offset)?;
        let file = self.file.take().ok_or(StatusCode::PermissionDenied)?;
        let digest: [u8; 32] = std::mem::take(&mut self.digest).finalize().into();
        if self.offset != file.ready.version.size {
            return Err(StatusCode::Failure);
        }
        if digest != file.ready.version.sha256 {
            if let Some(incoming) = file.incoming {
                incoming.reject();
            }
            return Err(StatusCode::Failure);
        }
        let grants = self.stores.grants.clone();
        let certificate = self.certificate.clone();
        let grant = tokio::task::spawn_blocking(move || grants.lookup(&certificate, now_ms()))
            .await
            .map_err(|_| StatusCode::Failure)?
            .map_err(|_| StatusCode::Failure)?;
        if grant.as_ref() != Some(&self.grant) {
            return Err(StatusCode::PermissionDenied);
        }
        if let Some(incoming) = file.incoming {
            incoming
                .commit(file.file)
                .await
                .map_err(|_| StatusCode::Failure)?;
            
        }
        Ok(ok(id))
    }
}




