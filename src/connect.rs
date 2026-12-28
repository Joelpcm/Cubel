//! The part of the Connect protocol that the web uses: one request and one
//! answer, in JSON or binary. See <https://connectrpc.com/docs/protocol>.

use axum::{
    Json, Router,
    body::Bytes,
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use prost::Message;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::sync::Arc;

/// Uploads come in pieces of up to 10 MB, a third bigger in JSON.
const MAX_BODY: usize = 16 << 20;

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
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, status) = self.code.parts();
        (status, Json(json!({ "code": code, "message": self.message }))).into_response()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A request or an answer.
pub trait Body: Message + Default + Serialize + DeserializeOwned {}
impl<T: Message + Default + Serialize + DeserializeOwned> Body for T {}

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

/// The methods of one service, all with the same state.
pub struct Service<S> {
    name: &'static str,
    state: Arc<S>,
    router: Router,
}

impl<S: Send + Sync + 'static> Service<S> {
    pub fn new(name: &'static str, state: S) -> Self {
        Self { name, state: Arc::new(state), router: Router::new() }
    }

    pub fn method<Q, A, F>(mut self, name: &str, call: impl Fn(Arc<S>, Q) -> F + Clone + Send + Sync + 'static) -> Self
    where
        Q: Body + 'static,
        A: Body + 'static,
        F: Future<Output = Result<A>> + Send + 'static,
    {
        let state = self.state.clone();
        let handler = async move |headers: HeaderMap, raw: Bytes| {
            let Some(format) = Format::of(&headers) else {
                return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
            };
            let request = match format.read(&raw) {
                Ok(request) => request,
                Err(error) => return error.into_response(),
            };
            match call(state, request).await {
                Ok(answer) => format.write(&answer),
                Err(error) => error.into_response(),
            }
        };
        self.router = self.router.route(&format!("/cubel.v1.{}/{name}", self.name), post(handler));
        self
    }

    pub fn router(self) -> Router {
        self.router
    }
}

/// Join the services into the API. Calls to anything else say so.
pub fn api(services: impl IntoIterator<Item = Router>) -> Router {
    services
        .into_iter()
        .fold(Router::new(), Router::merge)
        .fallback(async || Error::new(Code::Unimplemented, "this panel does not have that method"))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}
