//! Help to find out why something does not work.

use crate::{
    accounts::Accounts,
    connect::{Code, Context, Error, Result, Service},
    proto::*,
    rpc::{ActionType, ResourceType, support_service as call},
    servers::Servers,
    support::Support,
    transfers::Transfers,
};
use axum::Router;
use std::sync::Arc;

struct Api {
    servers: Arc<Servers>,
    support: Arc<Support>,
    transfers: Arc<Transfers>,
}

pub fn router(
    accounts: &Arc<Accounts>,
    servers: &Arc<Servers>,
    support: &Arc<Support>,
    transfers: &Arc<Transfers>,
) -> Router {
    let api = Api { servers: servers.clone(), support: support.clone(), transfers: transfers.clone() };
    Service::new(accounts, api)
        .method(call::GenerateSupportBundle, Api::pack)
        .method(call::DownloadSupportBundle, Api::download)
        .method(call::GetSupportBundle, Api::bundle)
        .method(call::GetApplicationLogs, Api::log)
        .method(call::RunDiagnostics, Api::diagnose)
        .method(call::GetDiagnostics, Api::report)
        .method(call::GetVersionStatus, Api::version)
        .router()
}

fn unknown() -> Error {
    Error::new(Code::NotFound, "that file does not exist or expired")
}

fn file_name(since: i64) -> String {
    let when = chrono::DateTime::from_timestamp(since, 0).unwrap_or_default();
    format!("cubel-support-{}.zip", when.format("%Y-%m-%d-%H%M"))
}

impl Api {
    async fn pack(
        self: Arc<Self>,
        cx: Context,
        request: GenerateSupportBundleRequest,
    ) -> Result<GenerateSupportBundleResponse> {
        let caller = cx.caller()?;
        let mut servers = self.servers.list()?;
        // The logs have what everybody said and from where.
        servers.retain(|record| {
            let id = &record.config.id;
            (request.server_ids.is_empty() || request.server_ids.contains(id))
                && caller.access.allows(ResourceType::Servers, ActionType::Read, id)
                && caller.access.allows(ResourceType::Files, ActionType::Read, id)
        });
        Ok(GenerateSupportBundleResponse { bundle_id: self.support.pack(&caller.user.id, servers) })
    }

    async fn bundle(
        self: Arc<Self>,
        cx: Context,
        request: GetSupportBundleRequest,
    ) -> Result<GetSupportBundleResponse> {
        let owner = &cx.caller()?.user.id;
        let found = self.support.bundle(owner, &request.bundle_id, |bundle| GetSupportBundleResponse {
            state: bundle.state as i32,
            message: bundle.message.clone(),
            filename: file_name(bundle.since.seconds),
            size: std::fs::metadata(&bundle.path).map_or(0, |about| about.len() as i64),
            created_at: Some(bundle.since),
            diagnostics: bundle.report.clone(),
        });
        found.ok_or_else(unknown)
    }

    async fn download(
        self: Arc<Self>,
        cx: Context,
        request: DownloadSupportBundleRequest,
    ) -> Result<DownloadSupportBundleResponse> {
        let owner = &cx.caller()?.user.id;
        let since = self.support.bundle(owner, &request.bundle_id, |bundle| bundle.since.seconds);
        let path = self.support.take(owner, &request.bundle_id).ok_or_else(unknown)?;
        let filename = file_name(since.unwrap_or_default());
        let total_size = std::fs::metadata(&path).map_err(Error::internal)?.len() as i64;
        let session_id = self.transfers.offer_made(path, &filename);
        Ok(DownloadSupportBundleResponse { session_id, filename, total_size })
    }

    async fn log(
        self: Arc<Self>,
        _: Context,
        request: GetApplicationLogsRequest,
    ) -> Result<GetApplicationLogsResponse> {
        let (content, size) = self.support.journal.read(request.tail.max(0) as usize).map_err(Error::internal)?;
        Ok(GetApplicationLogsResponse { content, filename: "panel.log".into(), size: size as i64 })
    }

    async fn diagnose(self: Arc<Self>, _: Context, _: RunDiagnosticsRequest) -> Result<RunDiagnosticsResponse> {
        self.support.diagnose("manual");
        Ok(RunDiagnosticsResponse { running: true })
    }

    async fn report(self: Arc<Self>, _: Context, _: GetDiagnosticsRequest) -> Result<GetDiagnosticsResponse> {
        let (report, running) = self.support.last_report();
        Ok(GetDiagnosticsResponse { report, running })
    }

    async fn version(self: Arc<Self>, _: Context, _: GetVersionStatusRequest) -> Result<GetVersionStatusResponse> {
        Ok(self.support.version().await)
    }
}
