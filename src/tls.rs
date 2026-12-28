//! The web of the panel through HTTPS, also at home. The panel makes its own
//! certificate, unless it is given one. One port has both ways in: who comes
//! without encryption is sent to the other.

use anyhow::{Context as _, Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State, connect_info::Connected},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    serve::IncomingStream,
};
use parking_lot::{Mutex, RwLock};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc},
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::{ClientHello, ResolvesServerCert},
        sign::CertifiedKey,
    },
    server::TlsStream,
};

const PANEL: &str = "Cubel";
const DAY: i64 = 86400;
/// Apple takes no longer ones, not even from somebody it was told to trust.
const LEAF_DAYS: i64 = 800;
const CA_DAYS: i64 = 3650;
const RENEW_DAYS: i64 = 60;
/// Names learned from visitors, who could make up any number of them.
const MOST_NAMES: usize = 32;
const PATIENCE: Duration = Duration::from_secs(15);
const MOST_AT_THE_DOOR: usize = 1024;
/// What is answered without encryption too.
const OPEN: &[&str] = &["/ca.crt"];

/// Names that only mean something at home.
const HOME: &[&str] = &["localhost", "local", "lan", "home", "home.arpa", "internal", "localdomain"];
/// The same for addresses, those of Tailscale included.
const RANGES: &[(&str, u8)] = &[
    ("127.0.0.0", 8),
    ("10.0.0.0", 8),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("169.254.0.0", 16),
    ("100.64.0.0", 10),
    ("::1", 128),
    ("fc00::", 7),
    ("fe80::", 10),
];

fn now() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

fn bits(address: IpAddr) -> u128 {
    match address {
        IpAddr::V4(address) => u128::from(u32::from(address)) << 96,
        IpAddr::V6(address) => address.into(),
    }
}

fn at_home(address: IpAddr) -> bool {
    RANGES.iter().any(|(start, size)| {
        let start: IpAddr = start.parse().expect("written above");
        start.is_ipv4() == address.is_ipv4() && (bits(start) ^ bits(address)) >> (128 - u32::from(*size)) == 0
    })
}

/// The addresses and the name of a container only mean something inside, and
/// change each time: the certificate would too, and browsers warn again.
fn contained() -> bool {
    ["/run/.containerenv", "/.dockerenv"].iter().any(|path| Path::new(path).exists())
}

/// The name as it goes in the certificate, if it can: the authority of the
/// panel is only good for those at home, so that trusting it is not a risk.
fn ours(name: &str) -> Option<String> {
    let name = name.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    if let Ok(address) = name.parse::<IpAddr>() {
        let address = address.to_canonical();
        return at_home(address).then(|| address.to_string());
    }
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let home = HOME.iter().any(|own| name.strip_suffix(own).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')));
    (home && name.len() <= 253 && name.split('.').all(label)).then_some(name)
}

fn period(params: &mut CertificateParams, days: i64) -> Result<i64> {
    let until = now() + days * DAY;
    // Not all clocks agree.
    params.not_before = time::OffsetDateTime::from_unix_timestamp(now() - DAY)?;
    params.not_after = time::OffsetDateTime::from_unix_timestamp(until)?;
    Ok(until)
}

fn named(name: String) -> DistinguishedName {
    let mut all = DistinguishedName::new();
    all.push(DnType::CommonName, name);
    all.push(DnType::OrganizationName, PANEL);
    all
}

/// The authority of this panel. The same key always gives the same one.
fn authority(key: &KeyPair) -> CertificateParams {
    let mut params = CertificateParams::default();
    let id = hex::encode(&Sha256::digest(key.public_key_raw())[..4]);
    params.distinguished_name = named(format!("{PANEL} {id}"));
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    let names = HOME.iter().map(|name| GeneralSubtree::DnsName((*name).into()));
    let addresses = RANGES.iter().map(|(start, size)| {
        let start = start.parse().expect("written above");
        GeneralSubtree::IpAddress(CidrSubnet::from_addr_prefix(start, *size))
    });
    params.name_constraints =
        Some(NameConstraints { permitted_subtrees: names.chain(addresses).collect(), excluded_subtrees: vec![] });
    params
}

/// What the panel makes and keeps.
#[derive(Serialize, Deserialize)]
struct Made {
    ca: String,
    ca_key: String,
    ca_until: i64,
    leaf: String,
    leaf_key: String,
    until: i64,
    /// Those that visitors used, the last at the end.
    names: Vec<String>,
}

impl Made {
    fn new() -> Result<Self> {
        let key = KeyPair::generate()?;
        let mut params = authority(&key);
        let ca_until = period(&mut params, CA_DAYS)?;
        let ca = params.self_signed(&key)?.pem();
        let leaf_key = KeyPair::generate()?.serialize_pem();
        let mut made = Self {
            ca,
            ca_key: key.serialize_pem(),
            ca_until,
            leaf: String::new(),
            leaf_key,
            until: 0,
            names: Vec::new(),
        };
        made.sign()?;
        Ok(made)
    }

    fn sign(&mut self) -> Result<()> {
        let mut names: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(str::to_owned).into();
        let machine = rustix::system::uname().nodename().to_string_lossy().into_owned();
        if !contained() {
            names.extend(ours(&format!("{}.local", machine.split('.').next().unwrap_or_default())));
        }
        names.extend(self.names.iter().cloned());
        names.sort_unstable();
        names.dedup();
        let mut params = CertificateParams::new(names)?;
        params.distinguished_name = named(PANEL.into());
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let until = period(&mut params, LEAF_DAYS)?;
        let ca = KeyPair::from_pem(&self.ca_key)?;
        let issuer = Issuer::new(authority(&ca), ca);
        self.leaf = params.signed_by(&KeyPair::from_pem(&self.leaf_key)?, &issuer)?.pem();
        self.until = until;
        Ok(())
    }

    fn save(&self, folder: &Path) -> Result<()> {
        let (path, coming) = (folder.join(MADE), folder.join(format!("{MADE}.new")));
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&coming)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        Ok(std::fs::rename(coming, path)?)
    }

    fn ready(&self) -> Result<Arc<CertifiedKey>> {
        certified(format!("{}{}", self.leaf, self.ca).as_bytes(), self.leaf_key.as_bytes())
    }
}

fn certified(chain: &[u8], key: &[u8]) -> Result<Arc<CertifiedKey>> {
    let chain = CertificateDer::pem_slice_iter(chain).collect::<Result<Vec<_>, _>>().context("the certificate")?;
    ensure!(!chain.is_empty(), "there is no certificate");
    let key = PrivateKeyDer::from_pem_slice(key).context("the key")?;
    Ok(Arc::new(CertifiedKey::from_der(chain, key, &aws_lc_rs::default_provider())?))
}

const MADE: &str = "made.json";
/// The files of a real certificate, which goes before the one of the panel.
const OWN: [&str; 2] = ["own.crt", "own.key"];

#[derive(Default)]
struct Own {
    /// When the files changed, to notice when they are renewed.
    changed: Option<[SystemTime; 2]>,
    used: bool,
    problem: Option<String>,
}

/// The certificates of the panel.
pub struct Tls {
    folder: PathBuf,
    made: Mutex<Made>,
    own: Mutex<Own>,
    shown: RwLock<Arc<CertifiedKey>>,
}

impl Tls {
    pub fn open(data: &Path) -> Result<Arc<Self>> {
        let folder = data.join("tls");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
        let kept = match std::fs::read(folder.join(MADE)) {
            Ok(raw) => Some(serde_json::from_slice::<Made>(&raw).with_context(|| format!("tls/{MADE}"))?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let made = match kept.filter(|made| made.ca_until - now() > LEAF_DAYS * DAY) {
            Some(made) => made,
            None => {
                let made = Made::new()?;
                made.save(&folder)?;
                made
            }
        };
        let shown = RwLock::new(made.ready()?);
        let tls = Arc::new(Self { folder, made: Mutex::new(made), own: Mutex::default(), shown });
        tls.tend();
        let weak = Arc::downgrade(&tls);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(tls) = weak.upgrade() else { return };
                tls.tend();
            }
        });
        Ok(tls)
    }

    /// Notice the files of a real certificate, and renew the own one.
    fn tend(&self) {
        let paths = OWN.map(|name| self.folder.join(name));
        let time = |path: &PathBuf| std::fs::metadata(path).and_then(|data| data.modified()).ok();
        let changed = time(&paths[0]).zip(time(&paths[1])).map(|(one, other)| [one, other]);
        let mut own = self.own.lock();
        if own.changed != changed {
            own.changed = changed;
            own.problem = None;
            if changed.is_some() {
                let read = || certified(&std::fs::read(&paths[0])?, &std::fs::read(&paths[1])?);
                match read() {
                    Ok(ready) => {
                        tracing::info!("using the certificate in {}", paths[0].display());
                        *self.shown.write() = ready;
                        own.used = true;
                    }
                    // What was there before goes on.
                    Err(error) => {
                        tracing::warn!("the certificate in {} cannot be used: {error:#}", paths[0].display());
                        own.problem = Some(format!("{error:#}"));
                    }
                }
            } else {
                own.used = false;
            }
        }
        let mut made = self.made.lock();
        if made.until - now() < RENEW_DAYS * DAY {
            self.sign(&mut made);
        }
        if !own.used {
            self.show(&made);
        }
    }

    fn sign(&self, made: &mut Made) {
        if let Err(error) = made.sign().and_then(|()| made.save(&self.folder)) {
            tracing::warn!("could not make the certificate of the panel: {error:#}");
        }
    }

    fn show(&self, made: &Made) {
        match made.ready() {
            Ok(ready) => *self.shown.write() = ready,
            Err(error) => tracing::warn!("could not use the certificate of the panel: {error:#}"),
        }
    }

    /// Somebody reached the panel by this name or address. From inside of a
    /// container there is no other way to know them.
    pub fn learn(&self, name: &str) {
        let Some(name) = ours(name) else { return };
        if name == "localhost" || name.parse::<IpAddr>().is_ok_and(|address| address.is_loopback()) {
            return;
        }
        let own = self.own.lock();
        let mut made = self.made.lock();
        if own.used || made.names.contains(&name) {
            return;
        }
        if made.names.len() >= MOST_NAMES {
            made.names.remove(0);
        }
        made.names.push(name);
        self.sign(&mut made);
        self.show(&made);
    }

    /// What to install in a device so that it trusts the panel.
    pub fn authority(&self) -> String {
        self.made.lock().ca.clone()
    }

    fn state(&self) -> Told {
        let own = self.own.lock();
        let fingerprint = CertificateDer::from_pem_slice(self.made.lock().ca.as_bytes())
            .map(|raw| Sha256::digest(&raw).iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":"));
        Told {
            mode: if own.used { "given" } else { "made" },
            fingerprint: fingerprint.unwrap_or_default(),
            // Paths and the like are not for everybody.
            problem: own.problem.is_some(),
            proxied: false,
        }
    }

    pub fn acceptor(self: &Arc<Self>) -> TlsAcceptor {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("this library has them")
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Chooser(self.clone())));
        // Browsers would open the WebSockets in another way with HTTP/2.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        TlsAcceptor::from(Arc::new(config))
    }
}

struct Chooser(Arc<Tls>);

impl std::fmt::Debug for Chooser {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Chooser")
    }
}

impl ResolvesServerCert for Chooser {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if let Some(name) = hello.server_name() {
            self.0.learn(name);
        }
        Some(self.0.shown.read().clone())
    }
}

/// What the web tells about the connection.
#[derive(Serialize)]
struct Told {
    /// `made`, `given`, or `off`.
    mode: &'static str,
    /// Of the authority, to compare it before trusting it.
    fingerprint: String,
    /// The files of the real certificate cannot be used: the log says why.
    problem: bool,
    /// Another program is in front, with a certificate of its own.
    proxied: bool,
}

/// What anybody may ask: a certificate is not a secret.
pub fn routes(tls: Option<Arc<Tls>>) -> Router {
    let file = {
        let tls = tls.clone();
        async move || match &tls {
            Some(tls) => {
                let name = format!("attachment; filename=\"{}-ca.crt\"", PANEL.to_lowercase());
                let kind = "application/x-x509-ca-cert".to_owned();
                ([(header::CONTENT_TYPE, kind), (header::CONTENT_DISPOSITION, name)], tls.authority()).into_response()
            }
            None => StatusCode::NOT_FOUND.into_response(),
        }
    };
    let state = async move |headers: HeaderMap| {
        let off = || Told { mode: "off", fingerprint: String::new(), problem: false, proxied: false };
        let state = tls.as_ref().map_or_else(off, |tls| tls.state());
        axum::Json(Told { proxied: proxied(&headers), ..state })
    };
    Router::new().route("/ca.crt", get(file)).route("/api/v1/tls", get(state))
}

/// Whether another program passed this request, and so takes care of HTTPS.
fn proxied(headers: &HeaderMap) -> bool {
    headers.keys().any(|name| passed_on(name.as_str()))
}

/// Whether a header is one that reverse proxies add.
pub fn passed_on(name: &str) -> bool {
    ["forwarded", "x-forwarded-for", "x-forwarded-proto", "x-forwarded-host"].contains(&name)
}

/// Who is on the other side.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    address: SocketAddr,
    secure: bool,
}

/// A connection that may be encrypted.
pub enum Stream<S = TcpStream> {
    Plain(S),
    Secure(Box<TlsStream<S>>),
}

impl<S> Stream<S> {
    pub fn is_secure(&self) -> bool {
        matches!(self, Self::Secure(_))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buffer),
            Self::Secure(stream) => Pin::new(stream).poll_read(cx, buffer),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, bytes),
            Self::Secure(stream) => Pin::new(stream).poll_write(cx, bytes),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Secure(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Secure(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// Look at the first byte, which says if it is encrypted.
async fn greet(stream: TcpStream, tls: &Tls, acceptor: &TlsAcceptor) -> std::io::Result<Stream> {
    stream.set_nodelay(true)?;
    // Browsers do not say which address they went to, only names.
    if !contained() {
        tls.learn(&stream.local_addr()?.ip().to_string());
    }
    let mut first = [0];
    match stream.peek(&mut first).await? {
        0 => Err(std::io::ErrorKind::UnexpectedEof.into()),
        _ if first[0] == 0x16 => Ok(Stream::Secure(Box::new(acceptor.accept(stream).await?))),
        _ => Ok(Stream::Plain(stream)),
    }
}

/// Those who already said how they come.
struct Arrivals {
    ready: mpsc::Receiver<(Stream, Peer)>,
    address: SocketAddr,
}

impl Arrivals {
    fn new(listener: TcpListener, tls: Arc<Tls>) -> std::io::Result<Self> {
        let (send, ready) = mpsc::channel(64);
        let (address, acceptor) = (listener.local_addr()?, tls.acceptor());
        let room = Arc::new(Semaphore::new(MOST_AT_THE_DOOR));
        tokio::spawn(async move {
            loop {
                let Ok(place) = room.clone().acquire_owned().await else { return };
                let accepted = tokio::select! {
                    accepted = listener.accept() => accepted,
                    () = send.closed() => return,
                };
                let Ok((stream, address)) = accepted else {
                    // Too many open files, for example.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let (send, tls, acceptor) = (send.clone(), tls.clone(), acceptor.clone());
                // One that is slow does not make the others wait.
                tokio::spawn(async move {
                    let greeted = timeout(PATIENCE, greet(stream, &tls, &acceptor)).await;
                    drop(place);
                    if let Ok(Ok(stream)) = greeted {
                        let secure = stream.is_secure();
                        let _ = send.send((stream, Peer { address, secure })).await;
                    }
                });
            }
        });
        Ok(Self { ready, address })
    }
}

impl axum::serve::Listener for Arrivals {
    type Io = Stream;
    type Addr = Peer;

    async fn accept(&mut self) -> (Stream, Peer) {
        match self.ready.recv().await {
            Some(arrival) => arrival,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Peer> {
        Ok(Peer { address: self.address, secure: false })
    }
}

impl Connected<IncomingStream<'_, Arrivals>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Arrivals>) -> Self {
        *stream.remote_addr()
    }
}

struct Door {
    tls: Arc<Tls>,
    trust_proxy: bool,
}

/// Send who comes without encryption to the same place with it. Browsers must
/// not remember it, or they would insist after turning HTTPS off.
pub fn redirect(host: &Authority, path: &str) -> Response {
    let to = format!("https://{host}{path}");
    let Ok(to) = HeaderValue::try_from(to) else { return StatusCode::BAD_REQUEST.into_response() };
    let headers = [(header::LOCATION, to), (header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
    (StatusCode::TEMPORARY_REDIRECT, headers, "This panel only talks through HTTPS.\n").into_response()
}

/// What goes on without encryption.
fn plain(request: &Request, host: &str) -> bool {
    // It does not leave the machine, or a tunnel protects it.
    let here = ["localhost", "127.0.0.1", "[::1]"].contains(&host);
    here || (request.method() == Method::GET && OPEN.contains(&request.uri().path()))
}

async fn guard(State(door): State<Arc<Door>>, mut request: Request, next: Next) -> Response {
    let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<Peer>>().copied() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    request.extensions_mut().insert(ConnectInfo(peer.address));
    let headers = request.headers();
    if !door.trust_proxy && !proxied(headers) {
        let host = headers.get(header::HOST).and_then(|host| host.to_str().ok()?.parse::<Authority>().ok());
        if let Some(host) = &host {
            door.tls.learn(host.host());
        }
        if !peer.secure && !host.as_ref().is_some_and(|host| plain(&request, host.host())) {
            let path = request.uri().path_and_query().map_or("/", |path| path.as_str());
            return host.map_or_else(|| StatusCode::BAD_REQUEST.into_response(), |host| redirect(&host, path));
        }
    }
    let secure = peer.secure || headers.get("x-forwarded-proto").is_some_and(|value| value == "https");
    let mut response = next.run(request).await;
    if secure {
        protect_cookies(&mut response);
    }
    response
}

/// Cookies that came encrypted never go in another way.
fn protect_cookies(response: &mut Response<Body>) {
    let cookies: Vec<HeaderValue> = response.headers().get_all(header::SET_COOKIE).iter().cloned().collect();
    response.headers_mut().remove(header::SET_COOKIE);
    for cookie in cookies {
        let marked = match cookie.to_str() {
            Ok(text) if !text.to_ascii_lowercase().contains("; secure") => format!("{text}; Secure").parse().ok(),
            _ => None,
        };
        response.headers_mut().append(header::SET_COOKIE, marked.unwrap_or(cookie));
    }
}

/// Serve the web until told to stop.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    tls: Option<Arc<Tls>>,
    trust_proxy: bool,
    stop: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let Some(tls) = tls else {
        let service = router.into_make_service_with_connect_info::<SocketAddr>();
        return axum::serve(listener, service).with_graceful_shutdown(stop).await;
    };
    let arrivals = Arrivals::new(listener, tls.clone())?;
    let router = router.layer(middleware::from_fn_with_state(Arc::new(Door { tls, trust_proxy }), guard));
    let service = router.into_make_service_with_connect_info::<Peer>();
    axum::serve(arrivals, service).with_graceful_shutdown(stop).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authority_is_only_good_at_home() {
        for (name, same) in [
            ("192.168.1.138", "192.168.1.138"),
            ("[FD00::1]", "fd00::1"),
            ("::ffff:10.0.0.1", "10.0.0.1"),
            ("Panel.LAN.", "panel.lan"),
            ("a.home.arpa", "a.home.arpa"),
            ("100.100.1.2", "100.100.1.2"),
        ] {
            assert_eq!(ours(name).as_deref(), Some(same), "{name}");
        }
        for name in
            ["8.8.8.8", "172.32.0.1", "192.169.0.1", "100.128.0.1", "2001:db8::1", "example.com", "notlocal", "a_b.lan"]
        {
            assert_eq!(ours(name), None, "{name}");
        }
        for name in ["-a.lan", "a..lan", ".lan", "*.lan", ""] {
            assert_eq!(ours(name), None, "{name}");
        }
    }
}
