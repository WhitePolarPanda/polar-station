use super::*;
fn route_socket() -> io::Result<OwnedFd> {
    // SAFETY: AF_NETLINK returns a process-owned descriptor. The zeroed
    // sockaddr_nl is filled with the documented kernel multicast groups before
    // bind, and its pointer remains valid for the duration of the call.
    let descriptor = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_ROUTE,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as u16;
    address.nl_groups = (libc::RTMGRP_LINK
        | libc::RTMGRP_IPV4_IFADDR
        | libc::RTMGRP_IPV4_ROUTE
        | libc::RTMGRP_IPV6_IFADDR
        | libc::RTMGRP_IPV6_ROUTE) as u32;
    // SAFETY: descriptor and address are valid, and the supplied length is the
    // exact size of sockaddr_nl.
    let bound = unsafe {
        libc::bind(
            descriptor,
            (&raw const address).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound != 0 {
        // SAFETY: descriptor is owned by this thread and has not been closed.
        unsafe { libc::close(descriptor) };
        return Err(io::Error::last_os_error());
    }
    // SAFETY: bind succeeded and transfers ownership to this monitor.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor) })
}

pub(super) async fn listen(tx: Publisher, paths: watch::Sender<()>) {
    tokio::join!(
        super::monitor::routes(&tx, route_socket(), paths),
        power(tx.clone())
    );
}

async fn power(tx: Publisher) {
    use futures_util::StreamExt;
    let Ok(bus) = zbus::Connection::system().await else {
        return;
    };
    let Ok(proxy) = zbus::Proxy::new(
        &bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    else {
        return;
    };
    let Ok(mut events) = proxy.receive_signal("PrepareForSleep").await else {
        return;
    };
    while let Some(event) = events.next().await {
        if let Ok((sleep,)) = event.body().deserialize::<(bool,)>() {
            if !sleep {
                tx.refresh();
            }
            tx.publish(if sleep {
                Event::Suspended
            } else {
                Event::Resumed
            });
        }
    }
}
