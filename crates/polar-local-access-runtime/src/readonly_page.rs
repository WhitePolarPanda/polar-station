//! Bounded delivery of an immutable payload on a dedicated, authenticated IPC connection.
#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{ensure, Result};
use memmap2::{Mmap, MmapMut};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
};

#[cfg(target_os = "macos")]
mod darwin;

/// Bounds a single allocation from a peer supplied length, in addition to the
/// application snapshot cache's count bound. Reject oversize pages in full.
pub const MAX_PAGE_BYTES: usize = 128 << 20;
pub struct PublishedPage {
    #[cfg(target_os = "linux")]
    file: std::fs::File,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    data: Mmap,
    #[cfg(target_os = "macos")]
    len: usize,
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    data: Vec<u8>,
}

struct BoundedWriter<W> {
    inner: W,
    size: usize,
}
impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if b.len() > MAX_PAGE_BYTES - self.size {
            return Err(std::io::Error::other("Result page exceeds transfer limit"));
        }
        let n = self.inner.write(b)?;
        self.size += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
impl PublishedPage {
    pub fn publish(encode: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{fcntl_add_seals, memfd_create, MemfdFlags, SealFlags};
            let file = std::fs::File::from(memfd_create(
                "station-explorer",
                MemfdFlags::ALLOW_SEALING | MemfdFlags::CLOEXEC,
            )?);
            let mut w = BoundedWriter {
                inner: std::io::BufWriter::new(&file),
                size: 0,
            };
            encode(&mut w)?;
            w.flush()?;
            ensure!(w.size > 0, "Empty result page");
            drop(w);
            fcntl_add_seals(
                &file,
                SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
            )?;
            // SAFETY: the kernel forbids modifying or truncating the mapped file.
            let data = unsafe { Mmap::map(&file) }?;
            Ok(Self { file, data })
        }
        #[cfg(target_os = "macos")]
        {
            // Anonymous pages are committed on first write. No file or full-size
            // intermediate buffer is needed to discover the encoded length.
            let mut data = MmapMut::map_anon(MAX_PAGE_BYTES)?;
            let len = {
                let mut writer = BoundedWriter {
                    inner: &mut data[..],
                    size: 0,
                };
                encode(&mut writer)?;
                writer.size
            };
            ensure!(len > 0, "Empty result page");
            Ok(Self {
                data: data.make_read_only()?,
                len,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let mut w = BoundedWriter {
                inner: Vec::new(),
                size: 0,
            };
            encode(&mut w)?;
            ensure!(w.size > 0, "Empty result page");
            Ok(Self { data: w.inner })
        }
    }
    /// Retain the ticket if a forwarder drops the handle and the receiver
    /// disconnects to retry the same snapshot on a byte-only connection.
    pub fn deliver(&self, mut socket: &UnixStream, prefer_handle: bool) -> Result<bool> {
        socket.set_write_timeout(Some(std::time::Duration::from_secs(10)))?;
        socket.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        self.send(socket, prefer_handle)?;
        let mut receipt = [0];
        Ok(socket.read(&mut receipt)? == 1 && receipt == *b"K")
    }
    fn send(&self, mut stream: &UnixStream, prefer_handle: bool) -> Result<()> {
        #[cfg(target_os = "linux")]
        if prefer_handle {
            use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
            use std::{io::IoSlice, mem::MaybeUninit, os::fd::AsFd};
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut ancillary = SendAncillaryBuffer::new(&mut space);
            let fds = [self.file.as_fd()];
            ensure!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
            ensure!(
                sendmsg(
                    stream,
                    &[IoSlice::new(b"F")],
                    &mut ancillary,
                    SendFlags::NOSIGNAL
                )? == 1
            );
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if prefer_handle && darwin::send(stream, &self.data, self.len)? {
            return Ok(());
        }
        let _ = prefer_handle;
        stream.write_all(b"B")?;
        stream.write_all(self.as_ref())?;
        Ok(())
    }
}
impl AsRef<[u8]> for PublishedPage {
    fn as_ref(&self) -> &[u8] {
        #[cfg(target_os = "macos")]
        {
            &self.data[..self.len]
        }
        #[cfg(not(target_os = "macos"))]
        {
            &self.data
        }
    }
}

/// A forwarder can pass the marker without the ancillary descriptor. In that
/// case the caller reopens the same snapshot in byte-stream mode.
pub fn receive(mut socket: &UnixStream, len: usize) -> Result<Option<Mmap>> {
    ensure!(
        (1..=MAX_PAGE_BYTES).contains(&len),
        "Invalid result page size"
    );
    let mut tag = [0u8];
    #[cfg(target_os = "linux")]
    {
        use rustix::{
            fs::{fcntl_get_seals, SealFlags},
            net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags},
        };
        use std::{io::IoSliceMut, mem::MaybeUninit};
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        ensure!(
            recvmsg(
                socket,
                &mut [IoSliceMut::new(&mut tag)],
                &mut control,
                RecvFlags::CMSG_CLOEXEC
            )?
            .bytes
                == 1,
            "Host closed result transfer"
        );
        if tag == *b"F" {
            let Some(RecvAncillaryMessage::ScmRights(mut fds)) = control.drain().next() else {
                return Ok(None);
            };
            let file = std::fs::File::from(fds.next().context("Missing page descriptor")?);
            ensure!(
                fcntl_get_seals(&file)?
                    .contains(SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK),
                "Writable result page"
            );
            ensure!(
                file.metadata()?.len() == len as u64,
                "Result page length changed"
            );
            // SAFETY: the file cannot be modified or resized after these seals.
            return Ok(Some(unsafe { Mmap::map(&file) }?));
        }
    }
    #[cfg(not(target_os = "linux"))]
    socket.read_exact(&mut tag)?;
    if tag == *b"M" {
        #[cfg(target_os = "macos")]
        return Ok(darwin::receive_page(socket, len).ok());
        #[cfg(not(target_os = "macos"))]
        return Ok(None);
    }
    #[cfg(not(target_os = "linux"))]
    if tag == *b"F" {
        return Ok(None);
    }
    ensure!(tag == *b"B", "Invalid result transfer");
    let mut data = MmapMut::map_anon(len)?;
    socket.read_exact(&mut data)?;
    Ok(Some(data.make_read_only()?))
}

/// Fetch a page issued on the caller's selected local backend. An SSH forward
/// may carry ordinary bytes without carrying Unix descriptor control messages.
pub fn fetch(path: &std::path::Path, extension: &str, ticket: &str, len: usize) -> Result<Mmap> {
    use std::{
        os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
        time::Duration,
    };
    ensure!((1..=MAX_PAGE_BYTES).contains(&len), "Invalid page size");
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        path.is_absolute()
            && metadata.file_type().is_socket()
            && metadata.uid() == crate::effective_uid()
            && metadata.permissions().mode() & 0o077 == 0,
        "Invalid backend socket"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let timeout = Duration::from_secs(10);
    for prefer_handle in [cfg!(any(target_os = "linux", target_os = "macos")), false] {
        let stream = runtime.block_on(async {
            tokio::time::timeout(timeout, async {
                let mut stream = tokio::net::UnixStream::connect(path).await?;
                ensure!(
                    stream.peer_cred()?.uid() == crate::effective_uid(),
                    "Backend peer mismatch"
                );
                let request = polar_local_access_contract::LocalExtensionRequestV1 {
                    extension: extension.into(),
                    version: 1,
                    request_id: ticket.into(),
                    timeout_ms: 10000,
                    payload: serde_json::json!({"ticket":ticket,"prefer_handle":prefer_handle}),
                };
                request.validate()?;
                crate::codec::write_json_frame(
                    &mut stream,
                    &serde_json::json!({"type":"extension_request","request":request}),
                )
                .await?;
                stream.into_std().map_err(anyhow::Error::from)
            })
            .await?
        })?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(timeout))?;
        if let Some(page) = receive(&stream, len)? {
            // Old peers may already have closed after sending the complete page.
            let _ = (&stream).write_all(b"K");
            return Ok(page);
        }
        if !prefer_handle {
            break;
        }
    }
    anyhow::bail!("Host did not send a readable page")
}
