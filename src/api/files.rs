//! Files of the servers, and those on their way.

use crate::{
    accounts::Accounts,
    archive::{self, Names},
    connect::{Code, Context, Error, Result, Service},
    crypto, kept,
    proto::*,
    rooted::{Entry, Rooted, join},
    rpc::{ActionType, ResourceType, file_service as call, upload_service},
    servers::Servers,
    transfers::{Transfers, place, plain_name},
};
use axum::Router;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// What the editor of the web opens and saves.
const MOST: u64 = 10 << 20;
const MOST_LISTED: usize = 20_000;
const DEPTH: usize = 10;
/// The number of the kernel for links that go round.
const LOOP: i32 = 40;

struct Extraction {
    server: String,
    state: ExtractionState,
    count: usize,
    error: String,
    since: Instant,
}

struct Files {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
    extractions: Arc<Mutex<HashMap<String, Extraction>>>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, transfers: &Arc<Transfers>) -> Router {
    let files = Files {
        accounts: accounts.clone(),
        servers: servers.clone(),
        transfers: transfers.clone(),
        extractions: Arc::new(Mutex::default()),
    };
    let files = Service::new(accounts, files)
        .method(call::ListFiles, Files::list)
        .method(call::GetFile, Files::get)
        .method(call::SaveUploadedFile, Files::save_upload)
        .method(call::UpdateFile, Files::update)
        .method(call::DeleteFile, Files::delete)
        .method(call::RenameFile, Files::rename)
        .method(call::ExtractArchive, Files::extract)
        .method(call::GetExtractionStatus, Files::extraction)
        .method(call::CreateFolder, Files::create_folder)
        .method(call::MoveFile, Files::move_file)
        .method(call::CopyFile, Files::copy)
        .method(call::CreateArchive, Files::pack)
        .method(call::DownloadArchive, Files::download_archive)
        .method(call::InitFileDownload, Files::download)
        .method(call::ListHostFiles, Files::host)
        .router();
    let uploads = Service::new(accounts, Uploads(transfers.clone()))
        .method(upload_service::InitUpload, Uploads::begin)
        .method(upload_service::GetUploadStatus, Uploads::status)
        .method(upload_service::CancelUpload, Uploads::cancel)
        .router();
    files.merge(uploads).merge(transfers.router())
}

/// What a mistake with a file means for who asked.
pub fn explain(error: io::Error) -> Error {
    use io::ErrorKind::*;
    match error.kind() {
        _ if error.raw_os_error() == Some(LOOP) => Error::new(Code::InvalidArgument, "that path cannot be used"),
        NotFound => Error::new(Code::NotFound, "there is no such file"),
        AlreadyExists => Error::new(Code::AlreadyExists, "there is already something with that name"),
        FileTooLarge => Error::new(Code::FailedPrecondition, "the file is too big to open: download it instead"),
        InvalidInput => Error::new(Code::InvalidArgument, error.to_string()),
        // The kernel says so of paths that leave the folder.
        PermissionDenied | NotADirectory | IsADirectory => {
            Error::new(Code::InvalidArgument, "that path cannot be used")
        }
        StorageFull | QuotaExceeded => Error::new(Code::ResourceExhausted, "there is not enough room in the disk"),
        _ => Error::internal(error),
    }
}

fn editable(entry: &Entry) -> bool {
    const TEXT: &str = " txt json json5 jsonc toml yml yaml properties cfg conf config ini log md sh bat js ts mcmeta \
                        mcfunction snbt lang xml csv zs groovy html css list env info sk ";
    let kind = entry.name.rsplit_once('.').map(|(_, kind)| kind.to_lowercase());
    entry.file && entry.size <= MOST && kind.is_none_or(|kind| TEXT.contains(&format!(" {kind} ")))
}

fn list(files: &Rooted, path: &str, depth: usize, left: &mut usize) -> io::Result<Vec<FileInfo>> {
    let mut found = Vec::new();
    for entry in files.entries(path)? {
        if *left == 0 {
            break;
        }
        *left -= 1;
        let inside = join(path, &entry.name);
        // A folder that disappears meanwhile is an empty one.
        let children = if entry.folder && depth > 0 {
            list(files, &inside, depth - 1, left).unwrap_or_default()
        } else {
            Vec::new()
        };
        found.push(FileInfo {
            is_editable: editable(&entry),
            name: entry.name,
            path: inside,
            is_dir: entry.folder,
            size: entry.size as i64,
            modified: entry.modified,
            children,
        });
    }
    Ok(found)
}

impl Files {
    /// Do something slow with the files of a server.
    async fn with<T: Send + 'static>(
        &self,
        server: &str,
        run: impl FnOnce(&Rooted, &Path) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        self.servers.find(server)?;
        let (files, home) = (self.servers.files(server)?, self.servers.home(server));
        tokio::task::spawn_blocking(move || run(&files, &home)).await.map_err(Error::internal)?.map_err(explain)
    }

    async fn list(self: Arc<Self>, _: Context, request: ListFilesRequest) -> Result<ListFilesResponse> {
        let depth = if request.tree { DEPTH } else { 0 };
        let found =
            self.with(&request.server_id, move |files, _| list(files, &request.path, depth, &mut MOST_LISTED.clone()));
        Ok(ListFilesResponse { files: found.await? })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetFileRequest) -> Result<GetFileResponse> {
        let content = self.with(&request.server_id, move |files, _| files.read(&request.path, MOST)).await?;
        let text = !content.contains(&0) && std::str::from_utf8(&content).is_ok();
        let mime_type = if text { "text/plain; charset=utf-8" } else { "application/octet-stream" };
        Ok(GetFileResponse { mime_type: mime_type.into(), content })
    }

    async fn save_upload(
        self: Arc<Self>,
        cx: Context,
        request: SaveUploadedFileRequest,
    ) -> Result<SaveUploadedFileResponse> {
        self.servers.find(&request.server_id)?;
        if !request.filename.is_empty() {
            plain_name(&request.filename)?;
        }
        let received = self.transfers.take(&cx.caller()?.user.id, &request.upload_session_id)?;
        let name = if request.filename.is_empty() { &received.name } else { &request.filename };
        let path = join(&request.destination_path, name);
        let target = path.clone();
        let placed = self.with(&request.server_id, move |files, _| {
            place(&received.path, files, &target).map_err(|error| error.downcast().unwrap_or_else(io::Error::other))
        });
        placed.await?;
        Ok(SaveUploadedFileResponse { message: "file uploaded".into(), path })
    }

    async fn update(self: Arc<Self>, _: Context, request: UpdateFileRequest) -> Result<UpdateFileResponse> {
        let path = request.path.clone();
        if request.content.len() as u64 > MOST {
            return Err(Error::new(Code::FailedPrecondition, "the file is too big: upload it instead"));
        }
        let server = request.server_id.clone();
        let edits = self.with(&request.server_id, move |files, _| {
            let file = request.path.trim_start_matches('/');
            let before = if kept::is_settings(file) { files.read(file, MOST).unwrap_or_default() } else { Vec::new() };
            files.write(&request.path, &request.content)?;
            Ok(kept::edits(file, &before, &request.content))
        });
        let edits = edits.await?;
        self.accounts.db.with(|tx| edits.iter().try_for_each(|edit| kept::keep(tx, &server, edit)))?;
        Ok(UpdateFileResponse { message: "file saved".into(), path })
    }

    async fn delete(self: Arc<Self>, _: Context, request: DeleteFileRequest) -> Result<DeleteFileResponse> {
        let paths = if request.paths.is_empty() { vec![request.path] } else { request.paths };
        let removed = self.with(&request.server_id, move |files, _| {
            paths.iter().try_for_each(|path| match files.remove(path) {
                // Somebody else did it.
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                done => done,
            })
        });
        removed.await?;
        Ok(DeleteFileResponse {})
    }

    async fn rename(self: Arc<Self>, _: Context, request: RenameFileRequest) -> Result<RenameFileResponse> {
        plain_name(&request.new_name)?;
        let path = request.path.trim_matches('/').to_owned();
        let new_path = join(path.rsplit_once('/').map_or("", |(folder, _)| folder), &request.new_name);
        let to = new_path.clone();
        self.with(&request.server_id, move |files, _| files.rename(&path, &to)).await?;
        Ok(RenameFileResponse { message: "renamed".into(), new_path })
    }

    async fn move_file(self: Arc<Self>, _: Context, request: MoveFileRequest) -> Result<MoveFileResponse> {
        self.with(&request.server_id, move |files, _| files.rename(&request.source_path, &request.destination_path))
            .await?;
        Ok(MoveFileResponse { message: "moved".into() })
    }

    async fn copy(self: Arc<Self>, _: Context, request: CopyFileRequest) -> Result<CopyFileResponse> {
        self.with(&request.server_id, move |files, _| files.copy(&request.source_path, &request.destination_path))
            .await?;
        Ok(CopyFileResponse { message: "copied".into() })
    }

    async fn create_folder(self: Arc<Self>, _: Context, request: CreateFolderRequest) -> Result<CreateFolderResponse> {
        self.with(&request.server_id, move |files, _| files.create_folder(&request.path)).await?;
        Ok(CreateFolderResponse { message: "folder created".into() })
    }

    /// Compress some paths into a file outside of the server.
    async fn make_archive(&self, server: &str, paths: Vec<String>) -> Result<(PathBuf, usize)> {
        if paths.is_empty() {
            return Err(Error::new(Code::InvalidArgument, "choose what to compress"));
        }
        let made = self.transfers.scratch();
        let path = made.clone();
        let packed = self.with(server, move |files, _| {
            let done = std::fs::File::create_new(&path)
                .map_err(anyhow::Error::from)
                .and_then(|out| archive::pack(files, &paths, Names::Short, io::BufWriter::new(out), &mut |_| Ok(())));
            done.map_err(|error| {
                let _ = std::fs::remove_file(&path);
                error.downcast().unwrap_or_else(io::Error::other)
            })
        });
        Ok((made, packed.await?))
    }

    async fn pack(self: Arc<Self>, _: Context, request: CreateArchiveRequest) -> Result<CreateArchiveResponse> {
        let name = if request.archive_name.is_empty() { "archive" } else { &request.archive_name };
        let name = if name.to_lowercase().ends_with(".zip") { name.to_owned() } else { format!("{name}.zip") };
        let archive_path = join(&request.destination_path, plain_name(&name)?);
        // Made outside first: it could be inside of what it compresses.
        let (made, count) = self.make_archive(&request.server_id, request.paths).await?;
        let to = archive_path.clone();
        let placed = self.with(&request.server_id, move |files, _| {
            let done = place(&made, files, &to).map_err(|error| error.downcast().unwrap_or_else(io::Error::other));
            let _ = std::fs::remove_file(&made);
            done
        });
        placed.await?;
        Ok(CreateArchiveResponse { message: "archive created".into(), archive_path, files_archived: count as i32 })
    }

    async fn download_archive(
        self: Arc<Self>,
        _: Context,
        request: DownloadArchiveRequest,
    ) -> Result<DownloadArchiveResponse> {
        let only = match request.paths.as_slice() {
            [only] => only.trim_matches('/').rsplit('/').next().filter(|name| !name.is_empty()),
            _ => None,
        };
        let filename = format!("{}.zip", only.unwrap_or("files"));
        let (made, _) = self.make_archive(&request.server_id, request.paths).await?;
        let total_size = std::fs::metadata(&made).map_err(Error::internal)?.len() as i64;
        let session_id = self.transfers.offer_made(made, &filename);
        Ok(DownloadArchiveResponse { session_id, filename, total_size })
    }

    async fn download(
        self: Arc<Self>,
        _: Context,
        request: InitFileDownloadRequest,
    ) -> Result<InitFileDownloadResponse> {
        let path = request.path.clone();
        let size = self.with(&request.server_id, move |files, _| Ok(files.reader(&path)?.metadata()?.len())).await?;
        let filename = request.path.rsplit('/').next().unwrap_or_default().to_owned();
        let home = self.servers.home(&request.server_id);
        let session_id = self.transfers.offer_server_file(home, &request.path, &filename);
        Ok(InitFileDownloadResponse { session_id, filename, total_size: size as i64 })
    }

    async fn extract(self: Arc<Self>, _: Context, request: ExtractArchiveRequest) -> Result<ExtractArchiveResponse> {
        self.servers.find(&request.server_id)?;
        if !archive::is_archive(&request.path) {
            return Err(Error::new(Code::InvalidArgument, "only .zip, .tar and .tar.gz can be extracted"));
        }
        let (files, home) = (self.servers.files(&request.server_id)?, self.servers.home(&request.server_id));
        let source = files.reader(&request.path).map_err(explain)?;
        let operation_id = crypto::new_id();
        {
            let mut extractions = self.extractions.lock();
            extractions.retain(|_, own| own.since.elapsed() < Duration::from_secs(24 * 3600));
            let own = Extraction {
                server: request.server_id,
                state: ExtractionState::Extracting,
                count: 0,
                error: String::new(),
                since: Instant::now(),
            };
            extractions.insert(operation_id.clone(), own);
        }
        let (extractions, id) = (self.extractions.clone(), operation_id.clone());
        tokio::task::spawn_blocking(move || {
            let folder = request.path.trim_matches('/').rsplit_once('/').map_or("", |(folder, _)| folder).to_owned();
            let change = |change: &dyn Fn(&mut Extraction)| {
                if let Some(own) = extractions.lock().get_mut(&id) {
                    change(own);
                }
            };
            let source = io::BufReader::new(source);
            let count = |count| change(&|own| own.count = count);
            match archive::unpack(&request.path, source, &files, &home, &folder, &count) {
                Ok(_) => change(&|own| own.state = ExtractionState::Completed),
                Err(error) => change(&|own| {
                    own.state = ExtractionState::Failed;
                    own.error = format!("{error:#}");
                }),
            }
        });
        Ok(ExtractArchiveResponse { operation_id })
    }

    async fn extraction(
        self: Arc<Self>,
        _: Context,
        request: GetExtractionStatusRequest,
    ) -> Result<GetExtractionStatusResponse> {
        let extractions = self.extractions.lock();
        let own = extractions.get(&request.operation_id).filter(|own| own.server == request.server_id);
        let own = own.ok_or_else(|| Error::new(Code::NotFound, "there is no such extraction"))?;
        Ok(GetExtractionStatusResponse {
            state: own.state as i32,
            files_extracted: own.count as i32,
            error: own.error.clone(),
        })
    }

    /// Folders of the machine, to choose one that a server will see.
    async fn host(self: Arc<Self>, cx: Context, request: ListHostFilesRequest) -> Result<ListHostFilesResponse> {
        if !cx.caller()?.access.allows(ResourceType::Unspecified, ActionType::Unspecified, crate::access::ALL) {
            return Err(Error::new(Code::PermissionDenied, "only administrators can see the files of the machine"));
        }
        let path = if request.path.is_empty() { "/".to_owned() } else { request.path };
        if !path.starts_with('/') {
            return Err(Error::new(Code::InvalidArgument, "that is not a whole path"));
        }
        let entries = std::fs::read_dir(&path).map_err(explain)?.flatten();
        let mut files: Vec<_> = entries
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| FileInfo {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: entry.path().to_string_lossy().into_owned(),
                is_dir: true,
                ..Default::default()
            })
            .collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ListHostFilesResponse { path, files })
    }
}

struct Uploads(Arc<Transfers>);

impl Uploads {
    async fn begin(self: Arc<Self>, cx: Context, request: InitUploadRequest) -> Result<InitUploadResponse> {
        let session_id = self.0.begin(&cx.caller()?.user.id, &request.filename, request.total_size)?;
        Ok(InitUploadResponse { session_id, total_chunks: 1 })
    }

    async fn status(self: Arc<Self>, cx: Context, request: GetUploadStatusRequest) -> Result<GetUploadStatusResponse> {
        let (received, total) = self.0.progress(&cx.caller()?.user.id, &request.session_id)?;
        Ok(GetUploadStatusResponse {
            session_id: request.session_id,
            bytes_received: received as i64,
            total_bytes: total as i64,
            total_chunks: 1,
            completed: received == total,
            ..Default::default()
        })
    }

    async fn cancel(self: Arc<Self>, cx: Context, request: CancelUploadRequest) -> Result<CancelUploadResponse> {
        self.0.cancel(&cx.caller()?.user.id, &request.session_id)?;
        Ok(CancelUploadResponse {})
    }
}
