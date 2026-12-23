//! SSH route selection and resolution for a shared system network snapshot.
use polar_system_events::SystemEvents;
pub(super) use polar_system_events::network::LocalNetworkSnapshot;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshRouteKind {
    Opaque,
    Lan,
    Wan,
    Jump,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SshRoute {
    Opaque,
    Lan {
        address: Ipv4Addr,
        port: u16,
        host_key_alias: String,
    },
    Wan {
        address: Ipv4Addr,
        port: u16,
        host_key_alias: String,
    },
    Jump {
        host: String,
        port: u16,
        jump_host_id: String,
    },
}

impl SshRoute {
    pub(super) fn kind(&self) -> SshRouteKind {
        match self {
            Self::Opaque => SshRouteKind::Opaque,
            Self::Lan { .. } => SshRouteKind::Lan,
            Self::Wan { .. } => SshRouteKind::Wan,
            Self::Jump { .. } => SshRouteKind::Jump,
        }
    }

    pub(super) fn proxy_endpoint(&self) -> Option<(String, u16)> {
        match self {
            Self::Opaque | Self::Jump { .. } => None,
            Self::Lan { address, port, .. } | Self::Wan { address, port, .. } => {
                Some((address.to_string(), *port))
            }
        }
    }

    pub(super) fn host_key_alias(&self) -> Option<&str> {
        match self {
            Self::Opaque | Self::Jump { .. } => None,
            Self::Lan { host_key_alias, .. } | Self::Wan { host_key_alias, .. } => {
                Some(host_key_alias)
            }
        }
    }

    pub(super) fn socket_tag(&self) -> &'static str {
        match self {
            Self::Opaque => "o",
            Self::Lan { .. } => "l",
            Self::Wan { .. } => "w",
            Self::Jump { .. } => "j",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DohProvider {
    Google,
    Cloudflare,
}

impl SshAddress {
    pub(super) fn jump_route(&self) -> Option<SshRoute> {
        self.jump_host_id.as_ref().map(|id| SshRoute::Jump {
            host: self.host.clone(),
            port: self.port,
            jump_host_id: id.clone(),
        })
    }

    pub(super) fn resolved_route(&self, address: Ipv4Addr) -> SshRoute {
        let port = self.port;
        let host_key_alias = if port == 22 { self.host.clone() } else {format!("[{}]:{port}", self.host)};
        if self.lan_only {SshRoute::Lan { address, port, host_key_alias }}
        else {SshRoute::Wan {address, port, host_key_alias}}
    }
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedWanRoute {
    pub(super) addresses: Vec<Ipv4Addr>,
    pub(super) ttl: Duration,
}

pub(super) trait NetworkRouteBackend: Send + Sync {
    fn local_network(&self) -> io::Result<LocalNetworkSnapshot>;
    fn lan_is_direct(&self, address: Ipv4Addr) -> io::Result<bool> {
        self.local_network()
            .map(|snapshot| snapshot.authorizes_lan_address(address))
    }
    fn resolve_wan<'a>(&'a self, host: &'a str, providers: &'a [DohProvider]) -> ResolveFuture<'a>;
}

pub(super) struct SystemNetworkRouteBackend(pub SystemEvents);

impl NetworkRouteBackend for SystemNetworkRouteBackend {
    fn local_network(&self) -> io::Result<LocalNetworkSnapshot> {
        self.0.network_snapshot()
    }

    fn lan_is_direct(&self, address: Ipv4Addr) -> io::Result<bool> {
        let snapshot = self.0.network_snapshot()?;
        system_route_is_physical_direct(&snapshot, address)
    }

    fn resolve_wan<'a>(&'a self, host: &'a str, providers: &'a [DohProvider]) -> ResolveFuture<'a> {
        Box::pin(resolve_wan_sequential(
            providers,
            host,
            |provider, host| async move { resolve_doh_provider(provider, &host).await },
        ))
    }
}

pub(super) async fn resolve_wan_sequential<F, Fut>(
    providers: &[DohProvider],
    host: &str,
    mut resolve: F,
) -> io::Result<ResolvedWanRoute>
where
    F: FnMut(DohProvider, String) -> Fut,
    Fut: Future<Output = io::Result<ResolvedWanRoute>>,
{
    let mut last_error = io::Error::other("no approved DoH provider returned an address");
    for provider in providers {
        match resolve(*provider, host.to_owned()).await {
            Ok(resolution) => return Ok(resolution),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

#[derive(Debug, Deserialize)]
pub(super) struct DohJsonResponse {
    #[serde(rename = "Status")]
    pub(super) status: i64,
    #[serde(rename = "Answer", default)]
    pub(super) answers: Vec<DohJsonAnswer>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DohJsonAnswer {
    #[serde(rename = "type")]
    pub(super) record_type: u16,
    #[serde(rename = "TTL")]
    pub(super) ttl: u64,
    pub(super) data: String,
}

pub(super) async fn resolve_doh_provider(
    provider: DohProvider,
    host: &str,
) -> io::Result<ResolvedWanRoute> {
    let (base, pinned_provider) = match provider {
        DohProvider::Google => ("https://dns.google/resolve", "dns.google:443:8.8.8.8"),
        DohProvider::Cloudflare => (
            "https://cloudflare-dns.com/dns-query",
            "cloudflare-dns.com:443:1.1.1.1",
        ),
    };
    let output = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("/usr/bin/curl")
            .kill_on_drop(true)
            .args([
                "-fsS",
                "--max-time",
                "3",
                "--noproxy",
                "*",
                "--resolve",
                pinned_provider,
                "-H",
                "Accept: application/dns-json",
            ])
            .arg(format!("{base}?name={host}&type=A"))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DoH provider timed out"))??;
    if !output.status.success() {
        return Err(io::Error::other("DoH provider failed"));
    }
    let response: DohJsonResponse = serde_json::from_slice(&output.stdout)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid DoH response"))?;
    if response.status != 0 {
        return Err(io::Error::other("DoH provider returned a DNS error"));
    }
    let mut addresses = Vec::new();
    let mut ttl = u64::MAX;
    for answer in response.answers {
        if answer.record_type == 1 {
            if let Ok(address) = answer.data.parse::<Ipv4Addr>() {
                if !addresses.contains(&address) {
                    addresses.push(address);
                }
                ttl = ttl.min(answer.ttl);
            }
        }
    }
    if addresses.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "DoH provider returned no IPv4 address",
        ));
    }
    Ok(ResolvedWanRoute {
        addresses,
        ttl: Duration::from_secs(ttl.clamp(30, 86_400)),
    })
}

pub(super) fn route_matches_physical_direct_subnet(
    snapshot: &LocalNetworkSnapshot,
    address: Ipv4Addr,
    interface: Option<&str>,
    uses_gateway: bool,
) -> bool {
    !uses_gateway
        && interface.is_some_and(|interface| {
            snapshot.subnets.iter().any(|subnet| {
                subnet.physical && subnet.interface_name == interface && subnet.contains(address)
            })
        })
}

#[cfg(target_os = "macos")]
pub(super) fn system_route_is_physical_direct(
    snapshot: &LocalNetworkSnapshot,
    address: Ipv4Addr,
) -> io::Result<bool> {
    let output = std::process::Command::new("/sbin/route")
        .args(["-n", "get", &address.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Ok(false);
    }
    let route = String::from_utf8_lossy(&output.stdout);
    let interface = route
        .lines()
        .find_map(|line| line.trim().strip_prefix("interface:").map(str::trim));
    let uses_gateway = route
        .lines()
        .any(|line| line.trim().starts_with("gateway:"));
    Ok(route_matches_physical_direct_subnet(
        snapshot,
        address,
        interface,
        uses_gateway,
    ))
}

#[cfg(target_os = "linux")]
pub(super) fn system_route_is_physical_direct(
    snapshot: &LocalNetworkSnapshot,
    address: Ipv4Addr,
) -> io::Result<bool> {
    let ip = ["/usr/sbin/ip", "/usr/bin/ip"]
        .into_iter()
        .find(|candidate| Path::new(candidate).is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "ip route tool is unavailable"))?;
    let output = std::process::Command::new(ip)
        .args(["-4", "route", "get", &address.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Ok(false);
    }
    let route = String::from_utf8_lossy(&output.stdout);
    let fields = route.split_whitespace().collect::<Vec<_>>();
    let interface = fields
        .windows(2)
        .find_map(|pair| (pair[0] == "dev").then_some(pair[1]));
    let uses_gateway = fields.contains(&"via");
    Ok(route_matches_physical_direct_subnet(
        snapshot,
        address,
        interface,
        uses_gateway,
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn system_route_is_physical_direct(
    snapshot: &LocalNetworkSnapshot,
    address: Ipv4Addr,
) -> io::Result<bool> {
    Ok(snapshot.authorizes_lan_address(address))
}
