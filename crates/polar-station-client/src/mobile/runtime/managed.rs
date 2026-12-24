//! Trusted connectors are supplied by the pairing owner. JSON never creates a
//! carrier, passes a credential, or selects a relay endpoint.
#[cfg(feature = "tunnel-rtc")]
pub mod rtc;
#[cfg(feature = "tunnel-rtc")]
pub(super) mod service;
use super::*;
use polar_tunnel::BoxIo;
use tokio::sync::OnceCell;

#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Carrier {
    Rtc,
    OuterWss,
}

/// A successful channel reports the selected ICE pair after nomination.
/// Implementations own their background tasks and cancel them on Drop.
pub trait Peer: Send + Sync {
    fn channel(&self, role: Role) -> BoxFuture<'_, Result<(BoxIo, IcePath)>>;
}
pub enum IcePath {
    Direct,
    Relay,
}

/// Check authorization at each attempt, including on a reused peer.
pub trait Provider: Send + Sync {
    fn allowed(&self, carrier: Carrier, role: Role) -> bool;
    fn negotiate(&self, role: Role) -> BoxFuture<'_, Result<Arc<dyn Peer>>>;
    fn outer_wss(&self, role: Role) -> BoxFuture<'_, Result<BoxIo>>;
}

pub(in crate::mobile) type PeerCell = OnceCell<Arc<dyn Peer>>;
pub(in crate::mobile) type Session = Arc<PeerCell>;

#[derive(Clone)]
pub(in crate::mobile) struct Binding {
    identity: (String, uuid::Uuid),
    provider: Arc<dyn Provider>,
    current: Arc<Mutex<Weak<PeerCell>>>,
}

impl ConnectionPool {
    /// The provider is scoped to this one validated pairing, including when
    /// the native client selects a different Host in the same pool.
    pub fn with_managed(
        cache: Option<MobileCache>,
        host: String,
        offer: uuid::Uuid,
        provider: Arc<dyn Provider>,
    ) -> Self {
        let mut pool = Self::new(cache);
        pool.managed = Some(Binding {
            identity: (host, offer),
            provider,
            current: Default::default(),
        });
        pool
    }
}

impl Binding {
    pub(super) fn matches(&self, identity: &(String, uuid::Uuid)) -> bool {
        self.identity == *identity
    }
    pub(super) fn invalidate(&self) {
        *self.current.lock().expect("Station RTC") = Weak::new();
    }
    pub(in crate::mobile) fn allowed(&self, carrier: Carrier, role: Role) -> bool {
        self.provider.allowed(carrier, role)
    }
    pub(in crate::mobile) async fn open(
        &self,
        carrier: Carrier,
        role: Role,
    ) -> Result<(BoxIo, super::super::routes::RouteKind, Option<Session>)> {
        use super::super::routes::RouteKind;
        ensure!(self.allowed(carrier, role), "Carrier unavailable");
        if carrier == Carrier::OuterWss {
            return Ok((
                self.provider.outer_wss(role).await?,
                RouteKind::OuterWss,
                None,
            ));
        }
        let session = {
            let mut current = self.current.lock().expect("Station RTC");
            current.upgrade().unwrap_or_else(|| {
                let cell = Arc::new(OnceCell::new());
                *current = Arc::downgrade(&cell);
                cell
            })
        };
        let peer = session
            .get_or_try_init(|| self.provider.negotiate(role))
            .await?;
        ensure!(self.allowed(carrier, role), "Carrier unavailable");
        match peer.channel(role).await {
            Ok((stream, path)) => {
                let kind = match path {
                    IcePath::Direct => RouteKind::RtcDirect,
                    IcePath::Relay => RouteKind::RtcRelay,
                };
                Ok((stream, kind, Some(session)))
            }
            Err(error) => {
                let mut current = self.current.lock().expect("Station RTC");
                if current.ptr_eq(&Arc::downgrade(&session)) {
                    *current = Weak::new();
                }
                Err(error)
            }
        }
    }
}


