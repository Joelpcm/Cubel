//! Servers and their settings.

use crate::{
    accounts::{Accounts, Caller},
    connect::{Code, Context, Error, Result, Service},
    faces::{read_image, write_png},
    kept::{self, Kept},
    packs::outside,
    proto::*,
    rpc::{ActionType, ResourceType, properties_service, server_service as call},
    servers::{self, Record, Servers},
    settings,
    transfers::Transfers,
};
use axum::Router;
use base64::Engine as _;
use serde_json::json;
use std::{collections::HashMap, sync::Arc};

const MCLOGS: &str = "https://api.mclo.gs/1/log";

struct Api {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    transfers: Arc<Transfers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, transfers: &Arc<Transfers>) -> Router {
    let api = || Api { accounts: accounts.clone(), servers: servers.clone(), transfers: transfers.clone() };
    let own = Service::new(accounts, api())
        .method(call::ListServers, Api::list)
        .method(call::GetServer, Api::get)
        .method(call::GetServerLogs, Api::logs)
        .method(call::ClearServerLogs, Api::clear_logs)
        .method(call::GetNextAvailablePort, Api::free_port)
        .method(call::GetHostMemory, Api::memory)
        .method(call::CreateServer, Api::create)
        .method(call::UpdateServer, Api::update)
        .method(call::DeleteServer, Api::delete)
        .method(call::StartServer, Api::start)
        .method(call::StopServer, Api::stop)
        .method(call::RestartServer, Api::restart)
        .method(call::RecreateServer, Api::recreate)
        .method(call::SendCommand, Api::command)
        .method(call::SendChat, Api::chat)
        .method(call::UploadToMcLogs, Api::upload_logs)
        .method(call::AnalyzeServerImport, Api::analyze_import)
        .method(call::DiscardServerImport, Api::discard_import)
        .method(call::GetServerActions, Api::actions)
        .method(call::DismissModpackUpdate, Api::dismiss_update)
        .method(call::UploadServerIcon, Api::icon)
        .method(call::GetServerPerformanceReport, Api::findings)
        .method(call::DismissPerformanceFinding, Api::dismiss_finding)
        .method(call::GetServerMetricsHistory, Api::metrics)
        .method(call::GetCommandCompletions, Api::complete)
        .method(call::IsCommandCompletionAvailable, Api::completes)
        .router();
    let properties = Service::new(accounts, api())
        .method(properties_service::GetServerProperties, Api::settings)
        .method(properties_service::UpdateServerProperties, Api::update_settings)
        .method(properties_service::GetGlobalSettings, Api::defaults)
        .method(properties_service::UpdateGlobalSettings, Api::update_defaults)
        .method(properties_service::ListKeptSettings, Api::kept)
        .method(properties_service::KeepSetting, Api::keep)
        .method(properties_service::ForgetSetting, Api::forget)
        .method(properties_service::ListSettingsFiles, Api::settings_files)
        .method(properties_service::ListFileSettings, Api::file_settings)
        .router();
    own.merge(properties)
}

/// Folders of the machine can hold anything, also the keys of the panel.
fn check_volumes(caller: &Caller, wanted: Option<&DockerOverrides>, had: Option<&DockerOverrides>) -> Result<()> {
    let volumes = |overrides: Option<&DockerOverrides>| overrides.map(|own| own.volumes.clone()).unwrap_or_default();
    let (wanted, had) = (volumes(wanted), volumes(had));
    if caller.access.is_administrator() || wanted.iter().all(|volume| had.contains(volume)) {
        Ok(())
    } else {
        Err(Error::new(Code::PermissionDenied, "only administrators can give a server folders of the machine"))
    }
}

fn shorten(text: &str) -> String {
    text.chars().take(500).collect()
}

fn wrong(what: &str) -> Error {
    Error::new(Code::InvalidArgument, what)
}

/// Do something slow with files.
async fn slowly<T: Send + 'static>(run: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(run).await.map_err(Error::internal)?
}

fn written(kept: Kept) -> FileSetting {
    FileSetting { file: kept.file, key: kept.key, value: kept.value }
}

impl Api {
    fn show(&self, record: &Record) -> Option<Server> {
        Some(self.servers.show(record))
    }

    async fn list(self: Arc<Self>, cx: Context, _: ListServersRequest) -> Result<ListServersResponse> {
        let access = &cx.caller()?.access;
        let mut all = self.servers.list()?;
        all.retain(|record| access.allows(ResourceType::Servers, ActionType::Read, &record.config.id));
        Ok(ListServersResponse { servers: all.iter().map(|record| self.servers.show(record)).collect() })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetServerRequest) -> Result<GetServerResponse> {
        Ok(GetServerResponse { server: self.show(&self.servers.find(&request.id)?) })
    }

    async fn logs(self: Arc<Self>, _: Context, request: GetServerLogsRequest) -> Result<GetServerLogsResponse> {
        self.servers.find(&request.id)?;
        let (logs, _) = self.servers.console(&request.id, request.tail.max(0) as usize);
        Ok(GetServerLogsResponse { total: logs.len() as i32, logs })
    }

    async fn clear_logs(
        self: Arc<Self>,
        _: Context,
        request: ClearServerLogsRequest,
    ) -> Result<ClearServerLogsResponse> {
        self.servers.find(&request.id)?;
        self.servers.clear_console(&request.id);
        Ok(ClearServerLogsResponse {})
    }

    async fn free_port(
        self: Arc<Self>,
        _: Context,
        _: GetNextAvailablePortRequest,
    ) -> Result<GetNextAvailablePortResponse> {
        let all = self.servers.list()?;
        let port = self
            .servers
            .free_port(&all)?
            .ok_or_else(|| Error::new(Code::ResourceExhausted, "there are no free ports"))?
            .into();
        let used_ports = self.servers.used_ports(&all)?.into_iter().map(|port| UsedPort { port }).collect();
        Ok(GetNextAvailablePortResponse { port, used_ports })
    }

    async fn memory(self: Arc<Self>, cx: Context, _: GetHostMemoryRequest) -> Result<GetHostMemoryResponse> {
        cx.caller()?;
        let known = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let total = known.lines().find_map(|line| line.strip_prefix("MemTotal:")?.trim().strip_suffix(" kB"));
        let allocations = self.servers.list()?.into_iter().map(|record| ServerMemoryAllocation {
            server_id: record.config.id,
            server_name: record.config.name,
            memory: record.config.memory,
        });
        Ok(GetHostMemoryResponse {
            total_mb: total.and_then(|total| total.parse::<i64>().ok()).unwrap_or_default() / 1024,
            allocations: allocations.collect(),
        })
    }

    async fn create(self: Arc<Self>, cx: Context, request: CreateServerRequest) -> Result<CreateServerResponse> {
        let caller = cx.caller()?;
        check_volumes(caller, request.docker_overrides.as_ref(), None)?;
        let ways = [&request.modpack_id, &request.import_id, &request.world_upload_session_id];
        if ways.iter().filter(|way| !way.is_empty()).count() > 1 {
            return Err(wrong("choose one of a modpack, a whole server and a world"));
        }
        let (mut loader, mut mc_version) = (request.mod_loader(), request.mc_version);
        let mut pack = String::new();
        if request.modpack_id.is_empty() {
            if loader == ModLoader::Unspecified {
                loader = ModLoader::Vanilla;
            }
            self.check_version(loader, &mc_version).await?;
        } else {
            let packs = &self.servers.packs;
            let version = packs.choose(&request.modpack_id, &request.modpack_version_id).await.map_err(outside)?;
            // The pack says the exact ones when it is installed.
            loader = version.loaders.first().copied().unwrap_or(ModLoader::Vanilla);
            mc_version = version.mc_versions.first().cloned().unwrap_or_default();
            pack = version.id;
        }
        let port = match request.port {
            0 => self.servers.free_port(&self.servers.list()?)?.unwrap_or_default().into(),
            port => port,
        };
        let memory = match request.memory {
            // Packs need more than the game alone.
            0 if !request.modpack_id.is_empty() => 6144,
            memory => memory,
        };
        let config = Server {
            name: request.name,
            description: request.description,
            mod_loader: loader as i32,
            mc_version,
            modpack_id: request.modpack_id,
            modpack_version_id: pack,
            port,
            max_players: request.max_players,
            memory,
            memory_min: request.memory_min,
            memory_max: request.memory_max,
            docker_image: request.docker_image,
            auto_start: request.auto_start,
            detached: request.detached,
            additional_ports: request.additional_ports,
            docker_overrides: request.docker_overrides,
            proxy_hostnames: request.proxy_hostnames,
            proxy_listener_id: request.proxy_listener_id,
            ..Default::default()
        };
        let mut chosen = HashMap::new();
        let import = match request.import_id.as_str() {
            "" => None,
            id => Some(self.servers.imports.take(&caller.user.id, id)?),
        };
        if let Some(import) = &import {
            chosen.extend(import.found.settings.clone());
            if import.found.loader == loader && import.found.mc_version == config.mc_version {
                chosen.insert("loaderVersion".into(), import.found.loader_version.clone());
            }
        }
        let world = match request.world_upload_session_id.as_str() {
            "" => None,
            id => Some(self.transfers.take(&caller.user.id, id)?),
        };
        if request.accept_eula {
            chosen.insert("eula".to_owned(), "true".to_owned());
        }
        let record = self.servers.create(config, chosen)?;
        if import.is_some() || world.is_some() {
            let (servers, home) = (self.servers.clone(), self.servers.home(&record.config.id));
            let level = settings::text(&record.settings, "level").to_owned();
            let placed = tokio::task::spawn_blocking(move || match (import, world) {
                (Some(import), _) => import.place(&home),
                (_, Some(world)) => servers.imports.world(&world, &home, &level),
                _ => Ok(()),
            });
            if let Err(error) = placed.await.map_err(Error::internal)? {
                self.servers.delete(&record.config.id).await?;
                return Err(error);
            }
        }
        self.servers.act(&record.config.id, &caller.user.username, ServerActionKind::ServerCreate, "");
        if request.start_immediately {
            self.servers.start(&record.config.id)?;
        }
        Ok(CreateServerResponse { server: self.show(&record) })
    }

    async fn check_version(&self, loader: ModLoader, version: &str) -> Result<()> {
        if !crate::install::installs(loader) {
            return Err(Error::new(Code::InvalidArgument, "Cubel does not know how to install that loader"));
        }
        let manifest = self.servers.installer.versions.manifest().await.map_err(|error| {
            tracing::warn!("versions of Minecraft: {error:#}");
            Error::new(Code::Unavailable, "could not get the versions of Minecraft")
        })?;
        if manifest.versions.iter().any(|known| known.id == version) {
            Ok(())
        } else {
            Err(Error::new(Code::InvalidArgument, "there is no such version of Minecraft"))
        }
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateServerRequest) -> Result<UpdateServerResponse> {
        let caller = cx.caller()?;
        let old = self.servers.find(&request.id)?.config;
        check_volumes(caller, request.docker_overrides.as_ref(), old.docker_overrides.as_ref())?;
        let who = caller.user.username.clone();
        let mut pack = None;
        // Its web sends the one that it has with every change.
        if !request.modpack_id.is_empty()
            && (request.modpack_id != old.modpack_id
                || (!request.modpack_version_id.is_empty() && request.modpack_version_id != old.modpack_version_id))
        {
            let packs = &self.servers.packs;
            let version = packs.choose(&request.modpack_id, &request.modpack_version_id).await.map_err(outside)?;
            self.servers.act(&request.id, &who, ServerActionKind::ModpackSelect, version.name);
            pack = Some((request.modpack_id.clone(), version.id));
        }
        let loader = match request.mod_loader() {
            ModLoader::Unspecified => old.mod_loader(),
            loader => loader,
        };
        let version = if request.mc_version.is_empty() { old.mc_version.clone() } else { request.mc_version.clone() };
        if loader != old.mod_loader() || version != old.mc_version {
            self.check_version(loader, &version).await?;
        }
        let (record, ()) = self.servers.edit(&request.id, |record| {
            let config = &mut record.config;
            if !request.name.is_empty() {
                config.name = request.name;
            }
            config.description = request.description;
            // The version of a loader is not one of another.
            if loader != config.mod_loader() || version != config.mc_version {
                record.settings.remove("loaderVersion");
            }
            if let Some((id, version)) = pack {
                config.modpack_id = id;
                config.modpack_version_id = version;
                config.modpack_update_version_id.clear();
                config.modpack_update_version_name.clear();
                config.modpack_update_file_date = None;
            }
            config.set_mod_loader(loader);
            config.mc_version = version;
            config.docker_image = request.docker_image;
            config.port = request.port.unwrap_or(config.port);
            config.auto_start = request.auto_start.unwrap_or(config.auto_start);
            config.detached = request.detached.unwrap_or(config.detached);
            config.public_status = request.public_status.unwrap_or(config.public_status);
            if request.max_players > 0 {
                config.max_players = request.max_players;
            }
            if request.memory > 0 {
                // Zero works out the ones of Java again.
                config.memory = request.memory;
                config.memory_min = request.memory_min;
                config.memory_max = request.memory_max;
            }
            if !request.additional_ports.is_empty() || request.clear_additional_ports {
                config.additional_ports = request.additional_ports;
            }
            if request.docker_overrides.is_some() {
                config.docker_overrides = request.docker_overrides;
            }
            Ok(())
        })?;
        Ok(UpdateServerResponse { server: self.show(&record) })
    }

    async fn delete(self: Arc<Self>, _: Context, request: DeleteServerRequest) -> Result<DeleteServerResponse> {
        self.servers.delete(&request.id).await?;
        Ok(DeleteServerResponse {})
    }

    async fn actions(
        self: Arc<Self>,
        _: Context,
        request: GetServerActionsRequest,
    ) -> Result<GetServerActionsResponse> {
        self.servers.find(&request.id)?;
        let mut actions = self.servers.actions(&request.id, 500)?;
        actions.retain(|action| action.id > request.after_id);
        Ok(GetServerActionsResponse { actions })
    }

    async fn start(self: Arc<Self>, cx: Context, request: StartServerRequest) -> Result<StartServerResponse> {
        self.servers.start(&request.id)?;
        self.servers.act(&request.id, &cx.caller()?.user.username, ServerActionKind::ServerStart, "");
        Ok(StartServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn stop(self: Arc<Self>, cx: Context, request: StopServerRequest) -> Result<StopServerResponse> {
        self.servers.stop(&request.id)?;
        self.servers.act(&request.id, &cx.caller()?.user.username, ServerActionKind::ServerStop, "");
        Ok(StopServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn restart(self: Arc<Self>, cx: Context, request: RestartServerRequest) -> Result<RestartServerResponse> {
        self.servers.restart(&request.id)?;
        let who = &cx.caller()?.user.username;
        self.servers.act(&request.id, who, ServerActionKind::ServerStop, "to start it again");
        Ok(RestartServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    /// Every start makes the container again, so it is the same as restarting.
    async fn recreate(self: Arc<Self>, cx: Context, request: RecreateServerRequest) -> Result<RecreateServerResponse> {
        self.servers.restart(&request.id)?;
        let who = &cx.caller()?.user.username;
        self.servers.act(&request.id, who, ServerActionKind::ServerStop, "to start it again");
        Ok(RecreateServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn command(self: Arc<Self>, cx: Context, request: SendCommandRequest) -> Result<SendCommandResponse> {
        self.servers.find(&request.id)?;
        let who = &cx.caller()?.user.username;
        self.servers.act(&request.id, who, ServerActionKind::CommandRun, shorten(&request.command));
        Ok(match self.servers.command(&request.id, &request.command).await {
            // What the game answers arrives with the console.
            Ok(()) => SendCommandResponse { success: true, ..Default::default() },
            Err(error) => SendCommandResponse { error: error.message, ..Default::default() },
        })
    }

    async fn chat(self: Arc<Self>, _: Context, request: SendChatRequest) -> Result<SendChatResponse> {
        self.servers.find(&request.id)?;
        let line = json!([{ "text": format!("<{}> ", request.sender) }, { "text": request.message }]);
        self.servers.command(&request.id, &format!("tellraw @a {line}")).await?;
        Ok(SendChatResponse {})
    }

    async fn upload_logs(
        self: Arc<Self>,
        _: Context,
        request: UploadToMcLogsRequest,
    ) -> Result<UploadToMcLogsResponse> {
        self.servers.find(&request.id)?;
        let (lines, _) = self.servers.console(&request.id, 0);
        let content: Vec<_> = lines.into_iter().map(|line| line.message).collect();
        let sent = async {
            let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build()?;
            let answer = client.post(MCLOGS).json(&json!({ "content": content.join("\n") })).send().await?;
            answer.error_for_status()?.json::<serde_json::Value>().await
        };
        let answer = sent.await.map_err(|error| {
            tracing::warn!("mclo.gs: {error}");
            Error::new(Code::Unavailable, "mclo.gs does not answer")
        })?;
        match answer["url"].as_str() {
            Some(url) => Ok(UploadToMcLogsResponse { url: url.into() }),
            None => Err(Error::new(Code::Unavailable, "mclo.gs did not accept the log")),
        }
    }

    async fn analyze_import(
        self: Arc<Self>,
        cx: Context,
        request: AnalyzeServerImportRequest,
    ) -> Result<AnalyzeServerImportResponse> {
        let owner = cx.caller()?.user.id.clone();
        let received = self.transfers.take(&owner, &request.upload_session_id)?;
        let servers = self.servers.clone();
        let (import_id, found) = slowly(move || servers.imports.analyze(&owner, &received)).await?;
        Ok(AnalyzeServerImportResponse {
            import_id,
            name: found.name,
            mod_loader: found.loader as i32,
            loader_version: found.loader_version,
            mc_version: found.mc_version,
            has_world: found.has_world,
            mod_count: found.mods as i32,
            plugin_count: found.plugins as i32,
            file_count: found.files as i32,
            max_players: found.max_players,
            warnings: found.warnings,
        })
    }

    async fn discard_import(
        self: Arc<Self>,
        cx: Context,
        request: DiscardServerImportRequest,
    ) -> Result<DiscardServerImportResponse> {
        let import = self.servers.imports.take(&cx.caller()?.user.id, &request.import_id)?;
        slowly(move || {
            drop(import);
            Ok(DiscardServerImportResponse {})
        })
        .await
    }

    async fn dismiss_update(
        self: Arc<Self>,
        _: Context,
        request: DismissModpackUpdateRequest,
    ) -> Result<DismissModpackUpdateResponse> {
        let (record, ()) = self.servers.edit(&request.id, |record| {
            record.config.modpack_update_dismissed_id = request.version_id;
            Ok(())
        })?;
        Ok(DismissModpackUpdateResponse { server: self.show(&record) })
    }

    async fn icon(self: Arc<Self>, cx: Context, request: UploadServerIconRequest) -> Result<UploadServerIconResponse> {
        self.servers.find(&request.id)?;
        let png = tokio::task::spawn_blocking(move || {
            let image = read_image(&request.image, 8192)?;
            // The game only takes this size.
            let image = image.resize_to_fill(64, 64, image::imageops::FilterType::Lanczos3);
            write_png(&image.to_rgba8())
        });
        let png = png.await.map_err(Error::internal)?.map_err(|_| wrong("that is not an image"))?;
        self.servers.files(&request.id)?.write("server-icon.png", &png).map_err(Error::internal)?;
        self.servers.act(&request.id, &cx.caller()?.user.username, ServerActionKind::IconUpload, "");
        let favicon = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
        Ok(UploadServerIconResponse { favicon })
    }

    async fn findings(
        self: Arc<Self>,
        _: Context,
        request: GetServerPerformanceReportRequest,
    ) -> Result<GetServerPerformanceReportResponse> {
        let agent_connected = self.servers.show(&self.servers.find(&request.id)?).agent_connected;
        Ok(GetServerPerformanceReportResponse { findings: self.servers.findings(&request.id)?, agent_connected })
    }

    async fn dismiss_finding(
        self: Arc<Self>,
        _: Context,
        request: DismissPerformanceFindingRequest,
    ) -> Result<DismissPerformanceFindingResponse> {
        let found = self.servers.findings(&request.id)?;
        let found = found.iter().find(|one| one.id == request.finding_id);
        self.accounts.db.with(|tx| match found {
            Some(one) if !request.restore => tx.execute(
                "INSERT OR REPLACE INTO dismissed VALUES (?1, ?2, ?3)",
                rusqlite::params![request.id, one.id, one.epoch],
            ),
            _ => tx.execute(
                "DELETE FROM dismissed WHERE server_id = ?1 AND finding = ?2",
                [&request.id, &request.finding_id],
            ),
        })?;
        Ok(DismissPerformanceFindingResponse {})
    }

    async fn metrics(
        self: Arc<Self>,
        _: Context,
        request: GetServerMetricsHistoryRequest,
    ) -> Result<GetServerMetricsHistoryResponse> {
        self.servers.find(&request.id)?;
        let second = |at: Option<crate::Timestamp>| at.map(|at| at.seconds);
        let (from, to, resolution) = (second(request.from), second(request.to), request.resolution.max(0).into());
        let (samples, resolution) =
            self.servers.metrics.history(&self.accounts.db, &request.id, from, to, resolution)?;
        Ok(GetServerMetricsHistoryResponse { samples, resolution: resolution as i32 })
    }

    async fn complete(
        self: Arc<Self>,
        _: Context,
        request: GetCommandCompletionsRequest,
    ) -> Result<GetCommandCompletionsResponse> {
        self.servers.find(&request.id)?;
        Ok(GetCommandCompletionsResponse { tokens: self.servers.complete(&request.id, &request.command).await })
    }

    async fn completes(
        self: Arc<Self>,
        _: Context,
        request: IsCommandCompletionAvailableRequest,
    ) -> Result<IsCommandCompletionAvailableResponse> {
        let available = self.servers.ask(&request.id, &["help help"]).await.is_ok();
        Ok(IsCommandCompletionAvailableResponse { available })
    }

    async fn kept(self: Arc<Self>, _: Context, request: ListKeptSettingsRequest) -> Result<ListKeptSettingsResponse> {
        self.servers.find(&request.server_id)?;
        let kept = self.accounts.db.with(|tx| kept::list(tx, &request.server_id))?;
        Ok(ListKeptSettingsResponse { settings: kept.into_iter().map(written).collect() })
    }

    async fn keep(self: Arc<Self>, _: Context, request: KeepSettingRequest) -> Result<KeepSettingResponse> {
        self.servers.find(&request.server_id)?;
        let files = self.servers.files(&request.server_id)?;
        let own = request.setting.ok_or_else(|| wrong("choose a setting"))?;
        let own = Kept { file: own.file, key: own.key, value: own.value };
        if !kept::is_settings(&own.file) || own.value.len() > 64 << 10 {
            return Err(wrong("that cannot be kept"));
        }
        slowly(move || {
            let (_, problems) = kept::apply(&files, std::slice::from_ref(&own));
            match problems.first() {
                Some(problem) => Err(wrong(problem)),
                None => self.accounts.db.with(|tx| kept::keep(tx, &request.server_id, &own)),
            }
        })
        .await?;
        Ok(KeepSettingResponse {})
    }

    async fn forget(self: Arc<Self>, _: Context, request: ForgetSettingRequest) -> Result<ForgetSettingResponse> {
        self.accounts.db.with(|tx| kept::forget(tx, &request.server_id, &request.file, &request.key))?;
        Ok(ForgetSettingResponse {})
    }

    async fn settings_files(
        self: Arc<Self>,
        _: Context,
        request: ListSettingsFilesRequest,
    ) -> Result<ListSettingsFilesResponse> {
        self.servers.find(&request.server_id)?;
        let files = self.servers.files(&request.server_id)?;
        Ok(ListSettingsFilesResponse { files: slowly(move || Ok(kept::find(&files))).await? })
    }

    async fn file_settings(
        self: Arc<Self>,
        _: Context,
        request: ListFileSettingsRequest,
    ) -> Result<ListFileSettingsResponse> {
        self.servers.find(&request.server_id)?;
        let files = self.servers.files(&request.server_id)?;
        if !kept::is_settings(&request.file) {
            return Err(wrong("that is not a file of settings"));
        }
        let found = slowly(move || kept::values(&files, &request.file).map_err(super::files::explain)).await?;
        Ok(ListFileSettingsResponse { settings: found.into_iter().map(written).collect() })
    }

    fn categories(&self, caller: &Caller, record: &Record) -> Vec<PropertyCategory> {
        let id = &record.config.id;
        let file = self.servers.files(id).and_then(|files| {
            files.read("server.properties", 1 << 20).map_err(|_| Error::new(Code::NotFound, "it has none yet"))
        });
        let file = file.map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
        let passwords = caller.access.allows(ResourceType::ServerProperties, ActionType::Update, id);
        let mut all = settings::categories(&record.settings, &file, passwords);
        // That one belongs to the panel.
        for category in &mut all {
            category.properties.retain(|property| property.key != settings::KEY);
        }
        all
    }

    async fn settings(
        self: Arc<Self>,
        cx: Context,
        request: GetServerPropertiesRequest,
    ) -> Result<GetServerPropertiesResponse> {
        let record = self.servers.find(&request.server_id)?;
        Ok(GetServerPropertiesResponse { categories: self.categories(cx.caller()?, &record) })
    }

    async fn update_settings(
        self: Arc<Self>,
        cx: Context,
        request: UpdateServerPropertiesRequest,
    ) -> Result<UpdateServerPropertiesResponse> {
        let caller = cx.caller()?;
        let changed: Vec<_> = request.updates.keys().cloned().collect();
        let (record, ()) = self.servers.edit(&request.server_id, |record| {
            settings::update(&mut record.settings, request.updates)?;
            record.settings.remove(settings::KEY);
            Ok(())
        })?;
        // Not the values: there are passwords among them.
        let who = &caller.user.username;
        self.servers.act(&record.config.id, who, ServerActionKind::PropertiesUpdate, changed.join(", "));
        Ok(UpdateServerPropertiesResponse { categories: self.categories(caller, &record) })
    }

    async fn defaults(self: Arc<Self>, cx: Context, _: GetGlobalSettingsRequest) -> Result<GetGlobalSettingsResponse> {
        let access = &cx.caller()?.access;
        let passwords = access.allows(ResourceType::Settings, ActionType::Update, crate::access::ALL);
        let own = self.accounts.db.with(servers::defaults)?;
        Ok(GetGlobalSettingsResponse { categories: settings::categories(&own, "", passwords) })
    }

    async fn update_defaults(
        self: Arc<Self>,
        _: Context,
        request: UpdateGlobalSettingsRequest,
    ) -> Result<UpdateGlobalSettingsResponse> {
        let own = self.accounts.db.with(|tx| {
            let mut own = servers::defaults(tx)?;
            settings::update(&mut own, request.updates)?;
            servers::save_defaults(tx, &own)?;
            Ok::<_, Error>(own)
        })?;
        Ok(UpdateGlobalSettingsResponse { categories: settings::categories(&own, "", true) })
    }
}
