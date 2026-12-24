//! Bounded framing for the temporary enrollment channel.

#[path = "pairing_frames/managed.rs"]
pub mod managed;
#[cfg(feature = "rendezvous")]
#[path = "pairing_frames/rendezvous.rs"]
pub mod rendezvous;

use anyhow::{ensure, Result};
use polar_station_protocol::{
    mobile_pairing::MobileEnrollmentChannel, mobile_wire::MOBILE_MAX_PAIR_FRAME_BYTES,
};
use serde::{de::DeserializeOwned, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

async fn read_frame(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let size = stream.read_u32().await? as usize;
    ensure!(
        (1..=MOBILE_MAX_PAIR_FRAME_BYTES).contains(&size),
        "Invalid pairing frame length"
    );
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write_frame(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    bytes: &[u8],
) -> Result<()> {
    ensure!(
        (1..=MOBILE_MAX_PAIR_FRAME_BYTES).contains(&bytes.len()),
        "Invalid pairing frame length"
    );
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(bytes).await?;
    stream.flush().await?;
    Ok(())
}

pub async fn read_json<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<T> {
    Ok(serde_json::from_slice(&read_frame(stream).await?)?)
}

pub async fn write_json<T: Serialize>(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &T,
) -> Result<()> {
    write_frame(stream, &serde_json::to_vec(value)?).await
}

pub async fn read_protected<T: DeserializeOwned>(
    stream: &mut TcpStream,
    channel: &mut MobileEnrollmentChannel,
) -> Result<T> {
    Ok(serde_json::from_slice(
        &channel.reader.open(&read_frame(stream).await?)?,
    )?)
}

pub async fn write_protected<T: Serialize>(
    stream: &mut TcpStream,
    channel: &mut MobileEnrollmentChannel,
    value: &T,
) -> Result<()> {
    write_frame(stream, &channel.writer.seal(&serde_json::to_vec(value)?)?).await
}
