//! Device verification is independent of the local handle password.
use super::*;
use age::secrecy::ExposeSecret;
use zeroize::Zeroizing;

pub(crate) struct Pin(Zeroizing<[u8; 64]>);
impl Pin {
    fn new(text: &str) -> io::Result<Self> {
        if text.chars().count() < 4 || text.len() >= 64 || text.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid security key PIN length or encoding.",
            ));
        }
        let mut bytes = Zeroizing::new([0; 64]);
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self(bytes))
    }
    pub(super) fn value(&self) -> &std::ffi::CStr {
        std::ffi::CStr::from_bytes_until_nul(&self.0[..]).expect("PIN is terminated")
    }
    pub(crate) async fn prompt() -> io::Result<Self> {
        let pin = tokio::time::timeout(
            std::time::Duration::from_secs(29),
            catalog::prompt(
                "Enter your FIDO2 security key PIN. Incorrect attempts can lock the device.",
            ),
        )
        .await
        .map_err(|_| io::ErrorKind::TimedOut)??;
        Self::new(pin.expose_secret())
    }
    #[cfg(target_os = "linux")]
    pub(crate) async fn send(&self, stream: &mut tokio::net::UnixStream) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        stream.write_all(&self.0[..]).await
    }
    #[cfg(target_os = "linux")]
    async fn receive(stream: &mut tokio::net::UnixStream) -> io::Result<Self> {
        use tokio::io::AsyncReadExt;
        let mut bytes = Zeroizing::new([0; 64]);
        stream.read_exact(&mut bytes[..]).await?;
        let end = bytes.iter().position(|&b| b == 0).ok_or_else(invalid)?;
        if bytes[end..].iter().any(|&b| b != 0) {
            return Err(invalid());
        }
        Self::new(std::str::from_utf8(&bytes[..end]).map_err(|_| invalid())?)
    }
}

pub(super) async fn obtain(
    device: &Device,
    verify: bool,
    channel: Option<&mut tokio::net::UnixStream>,
) -> io::Result<Option<Pin>> {
    if !needs_pin(verify, device.pin_configured, device.uv_configured) {
        return Ok(None);
    }
    if let Some(stream) = channel {
        #[cfg(target_os = "linux")]
        {
            use polar_local_access_runtime::codec::write_json_frame;
            write_json_frame(stream, &crate::private_tpm::Response::DevicePinRequired)
                .await
                .map_err(io::Error::other)?;
            return tokio::time::timeout(std::time::Duration::from_secs(30), Pin::receive(stream))
                .await
                .map_err(|_| io::ErrorKind::TimedOut)?
                .map(Some);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = stream;
            return Err(invalid());
        }
    }
    Pin::prompt().await.map(Some)
}

fn needs_pin(verify: bool, pin: bool, uv: bool) -> bool {
    verify && pin && !uv
}


