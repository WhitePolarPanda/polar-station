use super::{MobileConnection, MobileProfile};
use anyhow::{ensure, Context, Result};
use polar_connect_race::{Race, SelectionPolicy, StartPolicy};
use polar_station_protocol::mobile_wire::{
    MobileAddressV1, MobileNetworkV1, MOBILE_ADDRESS_LIMIT, MOBILE_SERVICE_PORT,
};
use std::{collections::BTreeMap, future::Future, net::SocketAddr, time::Duration};
use tokio::{
    sync::watch,
    time::{sleep_until, timeout, timeout_at, Instant},
};

const DISCOVERY_WINDOW: Duration = Duration::from_secs(2);
pub(super) const AUTHENTICATION_BUDGET: Duration = Duration::from_secs(20);

#[derive(Clone, Default, serde::Serialize)]
pub struct DialTimings {
    pub resolve_ms: u128,
    pub tcp_ms: u128,
    pub tls_ms: u128,
    pub websocket_ms: u128,
    pub activate_ms: u128,
}

impl DialTimings {
    fn slowest_exchange_ms(&self) -> u128 {
        self.tcp_ms
            .max(self.tls_ms)
            .max(self.websocket_ms)
            .max(self.activate_ms)
    }
}

pub(super) async fn exchange<F, T, E>(
    stage: &str,
    previous: Option<&DialTimings>,
    current: &DialTimings,
    operation: F,
) -> Result<T>
where
    F: Future<Output = std::result::Result<T, E>>,
    E: Into<anyhow::Error>,
{
    let measured = current
        .slowest_exchange_ms()
        .max(previous.map_or(0, DialTimings::slowest_exchange_ms));
    let milliseconds = measured
        .saturating_mul(2)
        .saturating_add(1_000)
        .clamp(5_000, 10_000) as u64;
    timeout(Duration::from_millis(milliseconds), operation)
        .await
        .with_context(|| format!("{stage} timed out after {milliseconds} ms"))?
        .map_err(Into::into)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Direct,
    RtcDirect,
    RtcRelay,
    OuterWss,
}

#[derive(Debug, serde::Serialize)]
pub struct ManagedFailure {
    carrier: &'static str,
    stage: &'static str,
    category: &'static str,
    elapsed_ms: u128,
    reconnectable: bool,
}

enum Attempt {
    Direct(MobileAddressV1),
    #[cfg(feature = "tunnel-io")]
    Managed(ManagedFailure),
}
type Failed = (Attempt, anyhow::Error);
type Candidate<'a, T> = (
    &'static str,
    futures_util::future::BoxFuture<'a, std::result::Result<T, Failed>>,
);

pub struct ConnectedRoute {
    #[cfg(feature = "tunnel-rtc")]
    pub(super) worker: Option<String>,
    pub(super) grant_revision: u64,
    pub(super) expires_at_ms: i64,
    pub connection: MobileConnection,
    pub address: Option<MobileAddressV1>,
    pub kind: RouteKind,
    pub channel_ms: Option<u128>,
    pub learned: Vec<MobileAddressV1>,
    pub timings: DialTimings,
}

#[derive(Debug, serde::Serialize)]
pub struct RouteFailure {
    address: MobileAddressV1,
    reason: String,
    #[serde(skip)]
    reconnectable: bool,
}

#[derive(Debug)]
pub struct RouteFailures {
    pub attempts: Vec<RouteFailure>,
    pub managed_attempts: Vec<ManagedFailure>,
    last: anyhow::Error,
}

impl std::fmt::Display for RouteFailures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.last.fmt(f)
    }
}

impl std::error::Error for RouteFailures {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.last.as_ref())
    }
}

impl RouteFailures {
    pub(super) fn reconnectable(&self) -> bool {
        (self.attempts.iter().any(|route| route.reconnectable)
            || self.managed_attempts.iter().any(|a| a.reconnectable))
            && !permanent_connection_error(&self.last)
    }
}

impl RouteFailure {
    fn new(address: MobileAddressV1, error: &anyhow::Error) -> Self {
        use std::io::ErrorKind;
        let reconnectable = error.chain().any(|cause| {
            cause.is::<tokio::time::error::Elapsed>()
                || cause.downcast_ref::<std::io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        ErrorKind::TimedOut
                            | ErrorKind::ConnectionRefused
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::UnexpectedEof
                            | ErrorKind::NetworkUnreachable
                            | ErrorKind::HostUnreachable
                    )
                })
        });
        Self {
            address,
            reason: format!("{error:#}").chars().take(512).collect(),
            reconnectable,
        }
    }
}

pub async fn socket_addresses(address: &str) -> Result<Vec<SocketAddr>> {
    if let Ok(socket) = address.parse() {
        ensure!(
            MobileAddressV1::from_socket(socket).validate(),
            "Invalid Station address"
        );
        return Ok(vec![socket]);
    }
    let (host, port) = address.rsplit_once(':').context("Enter a host and port")?;
    let port = port.parse()?;
    let route = MobileAddressV1 {
        network: MobileNetworkV1::LocalNetwork,
        host: host.into(),
        port,
    };
    ensure!(route.validate(), "Invalid Station address");
    Ok(timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host, port)),
    )
    .await?
    .context("Could not resolve the Station address")?
    .take(4)
    .collect())
}

pub(super) async fn connect_routes(
    profile: &MobileProfile,
    exact: Option<MobileAddressV1>,
    saved: Vec<MobileAddressV1>,
    discovered: Vec<MobileAddressV1>,
    mut hints: watch::Receiver<Vec<MobileAddressV1>>,
    recent: &BTreeMap<String, DialTimings>,
    #[cfg(feature = "tunnel-io")] managed: Option<&(
        super::runtime::managed::Binding,
        super::runtime::Role,
    )>,
) -> Result<ConnectedRoute> {
    ensure!(
        discovered.len() <= MOBILE_ADDRESS_LIMIT,
        "Too many discovered Station addresses"
    );
    let deadline = Instant::now() + AUTHENTICATION_BUDGET;
    let dial_route = |route: MobileAddressV1| {
        let previous = recent.get(&route.authority());
        Box::pin(dial(profile, route, previous, deadline))
    };
    if let Some(route) = exact {
        ensure!(route.validate(), "Enter a valid host and port");
        return dial_route(route.clone()).await.map_err(|last| {
            RouteFailures {
                managed_attempts: Vec::new(),
                attempts: vec![RouteFailure::new(route, &last)],
                last,
            }
            .into()
        });
    }
    let pairing = MobileAddressV1::from_socket(profile.address);
    let service = MobileAddressV1 {
        port: MOBILE_SERVICE_PORT,
        ..pairing.clone()
    };
    let (first, remaining) = saved.split_at(saved.len().min(1));
    let initial_hints = hints.borrow_and_update().clone();
    let candidates = first
        .iter()
        .cloned()
        .chain(discovered)
        .chain(initial_hints)
        .chain(remaining.iter().cloned())
        .chain(profile.addresses.iter().cloned())
        .chain([service, pairing]);
    #[cfg(feature = "tunnel-io")]
    let extra = {
        use super::runtime::managed::Carrier;
        let mut extra: Vec<Candidate<'_, ConnectedRoute>> = Vec::new();
        if let Some((binding, role)) = managed {
            for (carrier, key) in [(Carrier::Rtc, "rtc"), (Carrier::OuterWss, "outer_wss")] {
                if binding.allowed(carrier, *role) {
                    extra.push((
                        key,
                        Box::pin(dial_managed(
                            profile, binding, *role, carrier, key, deadline,
                        )),
                    ));
                }
            }
        }
        extra
    };
    #[cfg(not(feature = "tunnel-io"))]
    let extra = Vec::new();
    race_candidates(candidates, hints, dial_route, extra).await
}

fn permanent_connection_error(error: &anyhow::Error) -> bool {
    matches!(
        error.to_string().split(':').next(),
        Some("grant_revoked" | "mobile_version_mismatch")
    )
}

async fn dial(
    profile: &MobileProfile,
    route: MobileAddressV1,
    previous: Option<&DialTimings>,
    deadline: Instant,
) -> Result<ConnectedRoute> {
    let mut error = anyhow::anyhow!("No Station address is reachable");
    let started = Instant::now();
    let sockets = timeout_at(deadline, socket_addresses(&route.authority()))
        .await?
        .context("Address resolution failed")?;
    let resolve_ms = started.elapsed().as_millis();
    for socket in sockets {
        let mut stage = "TLS configuration";
        match timeout_at(deadline, async {
            let (connection, mut timings) =
                MobileConnection::connect_timed(profile, socket, &mut stage, previous).await?;
            timings.resolve_ms = resolve_ms;
            stage = "Host activation";
            activate(profile, connection, timings, previous, Some(route.clone())).await
        })
        .await
        {
            Ok(Ok(connected)) => return Ok(connected),
            Ok(Err(next)) if permanent_connection_error(&next) => return Err(next),
            Ok(Err(next)) => error = next.context(format!("{stage} failed at {socket}")),
            Err(elapsed) => {
                return Err(anyhow::Error::new(elapsed).context(format!(
                    "{stage} timed out at {socket}: authentication deadline exceeded"
                )))
            }
        }
    }
    Err(error)
}

async fn activate(
    profile: &MobileProfile,
    mut connection: MobileConnection,
    mut timings: DialTimings,
    previous: Option<&DialTimings>,
    address: Option<MobileAddressV1>,
) -> Result<ConnectedRoute> {
    let started = Instant::now();
    let activated = exchange(
        "Host activation",
        previous,
        &timings,
        connection.activate(profile.offer_id),
    )
    .await?;
    ensure!(
        activated["grant_id"] == profile.offer_id.to_string(),
        "Invalid Station grant"
    );
    timings.activate_ms = started.elapsed().as_millis();
    let learned = if address.is_some() {
        activated
            .get("addresses")
            .cloned()
            .and_then(|routes| serde_json::from_value(routes).ok())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(ConnectedRoute {
        #[cfg(feature = "tunnel-rtc")]
        worker: activated.get("rendezvous").and_then(|v|v.as_str()).map(str::to_owned),
        grant_revision: activated["grant_revision"]
            .as_u64()
            .context("Missing grant revision")?,
        expires_at_ms: activated["expires_at_ms"]
            .as_i64()
            .context("Missing grant expiry")?,
        connection,
        address,
        learned,
        timings,
        kind: RouteKind::Direct,
        channel_ms: None,
    })
}

#[cfg(feature = "tunnel-io")]
async fn dial_managed(
    profile: &MobileProfile,
    binding: &super::runtime::managed::Binding,
    role: super::runtime::Role,
    carrier: super::runtime::managed::Carrier,
    key: &'static str,
    deadline: Instant,
) -> std::result::Result<ConnectedRoute, Failed> {
    let start = Instant::now();
    let mut stage = "channel";
    let result = timeout_at(deadline, async {
        let (stream, kind, session) = binding.open(carrier, role).await?;
        let channel_ms = start.elapsed().as_millis();
        let (mut connection, timings) =
            MobileConnection::handshake(profile, profile.address, &mut stage, None, Some(stream))
                .await?;
        connection._session = session;
        stage = "activation";
        let mut route = activate(profile, connection, timings, None, None).await?;
        route.kind = kind;
        route.channel_ms = Some(channel_ms);
        Ok::<_, anyhow::Error>(route)
    })
    .await;
    let (category, error) = match result {
        Ok(Ok(result)) => return Ok(result),
        Ok(Err(error)) if stage == "activation" && permanent_connection_error(&error) => {
            if error.to_string().starts_with("grant_revoked") {
                (
                    "revoked",
                    anyhow::anyhow!("grant_revoked: Station authorization revoked"),
                )
            } else {
                (
                    "version",
                    anyhow::anyhow!("mobile_version_mismatch: Incompatible Station Host"),
                )
            }
        }
        Err(_) => (
            "timeout",
            anyhow::anyhow!("Station managed connection timed out"),
        ),
        Ok(Err(_)) => (
            "unavailable",
            anyhow::anyhow!("Station managed connection unavailable"),
        ),
    };
    let attempt = ManagedFailure {
        carrier: key,
        stage,
        category,
        elapsed_ms: start.elapsed().as_millis(),
        reconnectable: !permanent_connection_error(&error),
    };
    Err((Attempt::Managed(attempt), error))
}

fn offer_mobile<'a, T, F>(
    race: &mut Race<'a, String, T, Failed>,
    route: MobileAddressV1,
    dial: &'a (impl Fn(MobileAddressV1) -> F + Sync),
) where
    F: Future<Output = Result<T>> + Send + 'a,
{
    if route.validate() {
        race.offer(
            route.authority().to_ascii_lowercase(),
            0,
            Instant::now(),
            move || {
                let future = dial(route.clone());
                async move {
                    future
                        .await
                        .map_err(|error| (Attempt::Direct(route), error))
                }
            },
        );
    }
}



async fn race_candidates<T, F>(
    routes: impl IntoIterator<Item = MobileAddressV1>,
    mut hints: watch::Receiver<Vec<MobileAddressV1>>,
    dial: impl Fn(MobileAddressV1) -> F + Sync,
    extra: Vec<Candidate<'_, T>>,
) -> Result<T>
where
    F: Future<Output = Result<T>> + Send,
{
    let started = Instant::now();
    let until = started + DISCOVERY_WINDOW;
    let mut discover = true;
    let mut race = Race::new(StartPolicy::Concurrent, SelectionPolicy::FirstReady);
    for route in routes {
        offer_mobile(&mut race, route, &dial);
    }
    for (key, attempt) in extra {
        race.offer(format!("managed:{key}"), 0, Instant::now(), move || attempt);
    }
    #[cfg(not(feature = "tunnel-io"))]
    let managed_attempts = Vec::new();
    #[cfg(feature = "tunnel-io")]
    let mut managed_attempts = Vec::new();
    let mut attempts = Vec::new();
    let mut last = anyhow::anyhow!("No Station address is reachable");
    loop {
        if Instant::now() >= until {
            discover = false;
        }
        if race.is_empty() && !discover {
            return Err(RouteFailures {
                attempts,
                managed_attempts,
                last,
            }
            .into());
        }
        tokio::select! {
            biased;
            Some((key,result)) = race.next(), if !race.is_empty() => match result {
                Ok(connection) => {race.accept(&key); return Ok(connection)},
                Err((route, error)) => {
                    let permanent = permanent_connection_error(&error);
                    match route {
                        Attempt::Direct(route)=>attempts.push(RouteFailure::new(route,&error)),
                        #[cfg(feature="tunnel-io")]
                        Attempt::Managed(failure)=>managed_attempts.push(failure),
                    }
                    last = error;
                    if permanent {
                        return Err(RouteFailures { attempts, managed_attempts, last }.into());
                    }
                }
            },
            changed = hints.changed(), if discover => {
                discover = changed.is_ok();
                if discover {
                    for route in hints.borrow_and_update().iter().cloned() {
                        offer_mobile(&mut race, route, &dial);
                    }
                }
            }
            _ = sleep_until(until), if discover => discover = false,
        }
    }
}


