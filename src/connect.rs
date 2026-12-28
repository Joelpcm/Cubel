//! The part of the Connect protocol that the web uses: one request and one
//! answer, in JSON or binary. See <https://connectrpc.com/docs/protocol>.

use crate::{
    accounts::{Accounts, Caller},
    rpc::{Body, Call, Rule},
};
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::json;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

/// Uploads come in pieces of up to 10 MB, a third bigger in JSON.
const MAX_BODY: usize = 16 << 20;
/// What somebody without an account may send.
const MAX_PUBLIC_BODY: usize = 64 << 10;

/// Why a call failed, in the words of the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    InvalidArgument,
    NotFound,
    AlreadyExists,
    PermissionDenied,
    FailedPrecondition,
    Unimplemented,
    Internal,
    Unavailable,
    Unauthenticated,
    ResourceExhausted,
}

impl Code {
    fn parts(self) -> (&'static str, StatusCode) {
        match self {
            Self::InvalidArgument => ("invalid_argument", StatusCode::BAD_REQUEST),
            Self::NotFound => ("not_found", StatusCode::NOT_FOUND),
            Self::AlreadyExists => ("already_exists", StatusCode::CONFLICT),
            Self::PermissionDenied => ("permission_denied", StatusCode::FORBIDDEN),
            Self::FailedPrecondition => ("failed_precondition", StatusCode::BAD_REQUEST),
            Self::Unimplemented => ("unimplemented", StatusCode::NOT_IMPLEMENTED),
            Self::Internal => ("internal", StatusCode::INTERNAL_SERVER_ERROR),
            Self::Unavailable => ("unavailable", StatusCode::SERVICE_UNAVAILABLE),
            Self::Unauthenticated => ("unauthenticated", StatusCode::UNAUTHORIZED),
            Self::ResourceExhausted => ("resource_exhausted", StatusCode::TOO_MANY_REQUESTS),
        }
    }
}

/// What the web is told. Details for the owner go to the log instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: Code,
    pub message: String,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// Something that is not the fault of who asks: they only learn that it failed.
    pub fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!("{error:#}");
        Self::new(Code::Internal, "something failed in the panel, its log says what")
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<anyhow::Error> for Error {
    fn from(error: anyhow::Error) -> Self {
        Self::internal(error)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(format!("database: {error}"))
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, status) = self.code.parts();
        (status, Json(json!({ "code": code, "message": self.message }))).into_response()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
enum Format {
    Json,
    Binary,
}

impl Format {
    fn of(headers: &HeaderMap) -> Option<Self> {
        let kind = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
        match kind.split(';').next()?.trim() {
            "application/json" => Some(Self::Json),
            "application/proto" => Some(Self::Binary),
            _ => None,
        }
    }

    fn read<T: Body>(self, raw: &[u8]) -> Result<T> {
        let read = match self {
            Self::Json => serde_json::from_slice(raw).map_err(|error| error.to_string()),
            Self::Binary => T::decode(raw).map_err(|error| error.to_string()),
        };
        read.map_err(|error| Error::new(Code::InvalidArgument, format!("the request cannot be read: {error}")))
    }

    fn write<T: Body>(self, answer: &T) -> Response {
        match self {
            Self::Json => Json(answer).into_response(),
            Self::Binary => ([(header::CONTENT_TYPE, "application/proto")], answer.encode_to_vec()).into_response(),
        }
    }
}

/// Who asks, and from where.
pub struct Context {
    pub address: IpAddr,
    /// What proves who they are.
    pub token: Option<String>,
    caller: Option<Caller>,
}

impl Context {
    pub fn caller(&self) -> Result<&Caller> {
        self.caller.as_ref().ok_or_else(|| Error::new(Code::Unauthenticated, "sign in first"))
    }
}

/// The address of the visitor. A reverse proxy adds the one it saw at the end;
/// the rest of the header may be made up.
fn address(request: &Request, trust_proxy: bool) -> IpAddr {
    let written = request.headers().get_all("x-forwarded-for").iter().next_back();
    let written = written.and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok());
    let direct = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip());
    written.filter(|_| trust_proxy).or(direct).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let (kind, token) = headers.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    (kind.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then(|| token.trim().to_owned())
}

/// The methods of one service, all with the same state.
pub struct Service<S> {
    accounts: Arc<Accounts>,
    state: Arc<S>,
    router: Router,
}

impl<S: Send + Sync + 'static> Service<S> {
    pub fn new(accounts: &Arc<Accounts>, state: S) -> Self {
        Self { accounts: accounts.clone(), state: Arc::new(state), router: Router::new() }
    }

    /// Answer a method. Its rule is checked here, so that no service can forget it.
    pub fn method<C: Call, F>(
        mut self,
        _: C,
        call: impl Fn(Arc<S>, Context, C::Request) -> F + Clone + Send + Sync + 'static,
    ) -> Self
    where
        C::Request: Send,
        F: Future<Output = Result<C::Answer>> + Send + 'static,
    {
        let (accounts, state) = (self.accounts.clone(), self.state.clone());
        let handler = async move |request: Request| {
            let Some(format) = Format::of(request.headers()) else {
                return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
            };
            let answer = async {
                let public = C::RULE == Rule::Public;
                let address = address(&request, accounts.trust_proxy);
                let token = bearer(request.headers());
                // Strangers are turned away before reading what they send.
                let caller = if public { None } else { Some(accounts.caller(token.as_deref())?) };
                let limit = if public { MAX_PUBLIC_BODY } else { MAX_BODY };
                let raw = to_bytes(request.into_body(), limit).await;
                let raw = raw.map_err(|_| Error::new(Code::ResourceExhausted, "the request is too big"))?;
                let request: C::Request = format.read(&raw)?;
                if let Some(caller) = &caller {
                    accounts.admit(caller, C::RULE, C::object(&request))?;
                }
                call(state, Context { address, token, caller }, request).await
            };
            match answer.await {
                Ok(answer) => format.write(&answer),
                Err(error) => error.into_response(),
            }
        };
        self.router = self.router.route(C::PATH, post(handler));
        self
    }

    pub fn router(self) -> Router {
        self.router
    }
}

/// Join the services into the API. Calls to anything else say so.
pub fn api(services: impl IntoIterator<Item = Router>) -> Router {
    let missing = async || Error::new(Code::Unimplemented, "this panel does not have that method");
    services.into_iter().fold(Router::new(), Router::merge).fallback(missing)
}
