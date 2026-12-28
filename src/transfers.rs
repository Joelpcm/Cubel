//! Files on their way between browsers and the panel.

use crate::{
    accounts::Accounts,
    archive::check_room,
    connect::{Code, Error, Result},
    crypto,
    rooted::Rooted,
    rpc::{ActionType, ResourceType},
};
use anyhow::Context;
use axum::{
    Json, Router,
    body::Body,
    extract::{Path as FromPath, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use futures_util::{StreamExt, TryStreamExt};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEEP_UPLOAD: Duration = Duration::from_secs(4 * 3600);
const KEEP_DOWNLOAD: Duration = Duration::from_secs(3600);
const MOST_UPLOADS: usize = 20;

struct Upload {
    owner: String,
    name: String,
    size: u64,
    received: u64,
    busy: bool,
    touched: Instant,
}

#[derive(Clone)]
struct Download {
    source: Source,
    name: String,
    since: Instant,
}

#[derive(Clone)]
enum Source {
    /// A file of a server, and the folder of that server.
    Server(PathBuf, String),
    /// Made to be downloaded, and deleted with it.
    Made(Arc<Made>),
}

struct Made(PathBuf);

impl Drop for Made {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct Transfers {
    accounts: Arc<Accounts>,
    folder: PathBuf,
    uploads: Mutex<HashMap<String, Upload>>,
    downloads: Mutex<HashMap<String, Download>>,
}

fn unknown() -> Error {
    Error::new(Code::NotFound, "that transfer does not exist or expired")
}

/// A complete upload. The file is deleted when nobody needs it.
pub struct Received {
    pub name: String,
    pub path: PathBuf,
}

impl Drop for Received {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Transfers {
    /// Whatever was there belongs to transfers that nobody can continue.
    pub fn new(accounts: Arc<Accounts>, folder: PathBuf) -> std::io::Result<Arc<Self>> {
        match std::fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => std::fs::create_dir_all(&folder)?,
        }
        Ok(Arc::new(Self { accounts, folder, uploads: Mutex::default(), downloads: Mutex::default() }))
    }

    /// A place for a file that is only needed for a while.
    pub fn scratch(&self) -> PathBuf {
        self.folder.join(crypto::new_id())
    }

    pub fn begin(&self, owner: &str, name: &str, size: i64) -> Result<String> {
        let size = u64::try_from(size).ok().filter(|size| *size > 0);
        let size = size.ok_or_else(|| Error::new(Code::InvalidArgument, "the file is empty"))?;
        plain_name(name)?;
        let mut uploads = self.uploads.lock();
        uploads.retain(|id, upload| {
            let keep = upload.busy || upload.touched.elapsed() < KEEP_UPLOAD;
            if !keep {
                let _ = std::fs::remove_file(self.folder.join(id));
            }
            keep
        });
        if uploads.values().filter(|upload| upload.owner == owner).count() >= MOST_UPLOADS {
            return Err(Error::new(Code::ResourceExhausted, "there are too many files on their way"));
        }
        let coming: u64 = uploads.values().map(|upload| upload.size - upload.received).sum();
        check_room(&self.folder, size.saturating_add(coming))
            .map_err(|error| Error::new(Code::ResourceExhausted, error.to_string()))?;
        let id = crypto::new_id();
        std::fs::File::create_new(self.folder.join(&id)).map_err(Error::internal)?;
        let upload =
            Upload { owner: owner.into(), name: name.into(), size, received: 0, busy: false, touched: Instant::now() };
        uploads.insert(id.clone(), upload);
        Ok(id)
    }

    /// How many bytes arrived, and of how many.
    pub fn progress(&self, owner: &str, id: &str) -> Result<(u64, u64)> {
        let uploads = self.uploads.lock();
        let upload = uploads.get(id).filter(|upload| upload.owner == owner).ok_or_else(unknown)?;
        Ok((upload.received, upload.size))
    }

    pub fn cancel(&self, owner: &str, id: &str) -> Result<()> {
        let mut uploads = self.uploads.lock();
        uploads.get(id).filter(|upload| upload.owner == owner).ok_or_else(unknown)?;
        uploads.remove(id);
        let _ = std::fs::remove_file(self.folder.join(id));
        Ok(())
    }

    /// Take a complete upload. Only who sent it can.
    pub fn take(&self, owner: &str, id: &str) -> Result<Received> {
        let mut uploads = self.uploads.lock();
        let upload = uploads.get(id).filter(|upload| upload.owner == owner).ok_or_else(unknown)?;
        if upload.received != upload.size || upload.busy {
            return Err(Error::new(Code::FailedPrecondition, "the file has not arrived whole"));
        }
        let upload = uploads.remove(id).ok_or_else(unknown)?;
        Ok(Received { name: upload.name, path: self.folder.join(id) })
    }

    fn offer(&self, source: Source, name: &str) -> String {
        // Whoever has it can download: browsers do not send the session.
        let id = crypto::new_secret();
        let mut downloads = self.downloads.lock();
        downloads.retain(|_, download| download.since.elapsed() < KEEP_DOWNLOAD);
        downloads.insert(id.clone(), Download { source, name: name.into(), since: Instant::now() });
        id
    }

    pub fn offer_server_file(&self, home: PathBuf, path: &str, name: &str) -> String {
        self.offer(Source::Server(home, path.into()), name)
    }

    pub fn offer_made(&self, path: PathBuf, name: &str) -> String {
        self.offer(Source::Made(Arc::new(Made(path))), name)
    }

    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/api/v1/upload/{id}", put(receive))
            .route("/api/v1/download/{id}", get(send))
            // As big as they said when they began.
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(self.clone())
    }

    async fn write(&self, id: &str, at: u64, size: u64, body: Body) -> anyhow::Result<u64> {
        let mut file = tokio::fs::OpenOptions::new().append(true).open(self.folder.join(id)).await?;
        let mut received = at;
        let mut pieces = body.into_data_stream();
        let mut failed = None;
        while let Some(piece) = pieces.next().await {
            let piece = match piece {
                Ok(piece) => piece,
                // What arrived is kept, to go on from there.
                Err(error) => {
                    failed = Some(anyhow::Error::from(error));
                    break;
                }
            };
            if received + piece.len() as u64 > size {
                failed = Some(anyhow::anyhow!("it is bigger than it said"));
                break;
            }
            file.write_all(&piece).await?;
            received += piece.len() as u64;
            if let Some(upload) = self.uploads.lock().get_mut(id) {
                upload.received = received;
            }
        }
        file.flush().await?;
        failed.map_or(Ok(received), Err)
    }
}

/// A name of a file, not a path.
pub fn plain_name(name: &str) -> Result<&str> {
    let wrong = name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.chars().any(|c| matches!(c, '/' | '\\') || c.is_control());
    if wrong { Err(Error::new(Code::InvalidArgument, "that is not a name for a file")) } else { Ok(name) }
}

async fn receive(
    State(transfers): State<Arc<Transfers>>,
    FromPath(id): FromPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response> {
    let caller = transfers.accounts.caller(crate::connect::bearer(&headers).as_deref())?;
    if !caller.access.allows(ResourceType::Uploads, ActionType::Create, crate::access::ALL) {
        return Err(Error::new(Code::PermissionDenied, "you do not have permission to do that"));
    }
    let offset = headers.get("x-upload-offset").and_then(|value| value.to_str().ok()?.parse().ok()).unwrap_or(0);
    let size = {
        let mut uploads = transfers.uploads.lock();
        let upload = uploads.get_mut(&id).filter(|upload| upload.owner == caller.user.id).ok_or_else(unknown)?;
        if upload.busy || offset != upload.received {
            return Err(Error::new(Code::FailedPrecondition, "the upload is not at that point"));
        }
        upload.busy = true;
        upload.size
    };
    /// Also when the browser leaves in the middle, which drops this call.
    struct Free<'a>(&'a Transfers, &'a str);
    impl Drop for Free<'_> {
        fn drop(&mut self) {
            if let Some(upload) = self.0.uploads.lock().get_mut(self.1) {
                upload.busy = false;
                upload.touched = Instant::now();
            }
        }
    }
    let _free = Free(&transfers, &id);
    let received = transfers.write(&id, offset, size, body).await.map_err(|error| {
        tracing::warn!("upload: {error:#}");
        Error::new(Code::InvalidArgument, format!("the upload was cut off: {error}"))
    })?;
    let answer = serde_json::json!({ "sessionId": id, "bytesReceived": received, "completed": received == size });
    Ok(Json(answer).into_response())
}

async fn send(State(transfers): State<Arc<Transfers>>, FromPath(id): FromPath<String>) -> Result<Response> {
    let download = transfers.downloads.lock().get(&id).cloned();
    let download = download.filter(|download| download.since.elapsed() < KEEP_DOWNLOAD).ok_or_else(unknown)?;
    let source = download.source.clone();
    let opened = tokio::task::spawn_blocking(move || match &source {
        Source::Server(home, path) => Ok(Rooted::open(home)?.reader(path)?.into_std()),
        Source::Made(made) => std::fs::File::open(&made.0),
    });
    let file = opened.await.map_err(Error::internal)?.map_err(|_| Error::new(Code::NotFound, "the file is gone"))?;
    let size = file.metadata().map_err(Error::internal)?.len();
    // A log grows while it is sent: only what was promised.
    let pieces = tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(file).take(size), 64 << 10);
    // The file must exist until the end.
    let pieces = pieces.inspect_ok(move |_| {
        let _ = &download.source;
    });
    let name = transfers.downloads.lock().get(&id).map(|download| download.name.clone()).unwrap_or_default();
    let mut encoded = String::new();
    for byte in name.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => encoded.push(byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        (header::CONTENT_LENGTH, size.to_string()),
        // Never shown as a page: it would be one of the panel.
        (header::CONTENT_DISPOSITION, format!("attachment; filename*=UTF-8''{encoded}")),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, Body::from_stream(pieces)).into_response())
}

/// Put a complete upload in the folder of a server.
pub fn place(received: &Path, files: &Rooted, path: &str) -> anyhow::Result<()> {
    let mut source = std::fs::File::open(received).context("the upload")?;
    let mut target = files.create(path)?;
    std::io::copy(&mut source, &mut target)?;
    Ok(target.finish()?)
}
