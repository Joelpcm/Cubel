//! Servers and their settings.

use crate::{
    accounts::{Accounts, Caller},
    connect::{Code, Context, Error, Result, Service},
    proto::*,
    rpc::{ActionType, ResourceType, properties_service, server_service as call},
    servers::{self, Record, Servers},
    settings,
};
use axum::Router;
use serde_json::json;
use std::{collections::HashMap, sync::Arc};

const MCLOGS: &str = "https://api.mclo.gs/1/log";

struct Api {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>) -> Router {
    let api = || Api { accounts: accounts.clone(), servers: servers.clone() };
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
        .router();
    let properties = Service::new(accounts, api())
        .method(properties_service::GetServerProperties, Api::settings)
        .method(properties_service::UpdateServerProperties, Api::update_settings)
        .method(properties_service::GetGlobalSettings, Api::defaults)
        .method(properties_service::UpdateGlobalSettings, Api::update_defaults)
        .router();
    own.merge(properties)
}

/// Folders of the machine can hold anything, also the keys of the panel.
fn check_volumes(caller: &Caller, wanted: Option<&DockerOverrides>, had: Option<&DockerOverrides>) -> Result<()> {
    let volumes = |overrides: Option<&DockerOverrides>| overrides.map(|own| own.volumes.clone()).unwrap_or_default();
    let (wanted, had) = (volumes(wanted), volumes(had));
    let administrator = caller.access.allows(ResourceType::Unspecified, ActionType::Unspecified, crate::access::ALL);
    if administrator || wanted.iter().all(|volume| had.contains(volume)) {
        Ok(())
    } else {
        Err(Error::new(Code::PermissionDenied, "only administrators can give a server folders of the machine"))
    }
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
        let port = servers::free_port(&all)
            .ok_or_else(|| Error::new(Code::ResourceExhausted, "there are no free ports"))?
            .into();
        let used_ports = servers::used_ports(&all).into_iter().map(|port| UsedPort { port }).collect();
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
        check_volumes(cx.caller()?, request.docker_overrides.as_ref(), None)?;
        if !request.modpack_id.is_empty() || !request.world_upload_session_id.is_empty() {
            return Err(Error::new(Code::Unimplemented, "modpacks and worlds cannot be used yet"));
        }
        let loader = match request.mod_loader() {
            ModLoader::Unspecified => ModLoader::Vanilla,
            loader => loader,
        };
        self.check_version(loader, &request.mc_version).await?;
        let port = match request.port {
            0 => servers::free_port(&self.servers.list()?).unwrap_or_default().into(),
            port => port,
        };
        let config = Server {
            name: request.name,
            description: request.description,
            mod_loader: loader as i32,
            mc_version: request.mc_version,
            port,
            max_players: request.max_players,
            memory: request.memory,
            memory_min: request.memory_min,
            memory_max: request.memory_max,
            docker_image: request.docker_image,
            auto_start: request.auto_start,
            detached: request.detached,
            additional_ports: request.additional_ports,
            docker_overrides: request.docker_overrides,
            ..Default::default()
        };
        let mut chosen = HashMap::new();
        if request.accept_eula {
            chosen.insert("eula".to_owned(), "true".to_owned());
        }
        let record = self.servers.create(config, chosen)?;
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
        if !request.modpack_id.is_empty() {
            return Err(Error::new(Code::Unimplemented, "modpacks cannot be used yet"));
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
            config.set_mod_loader(loader);
            config.mc_version = version;
            config.docker_image = request.docker_image;
            config.port = request.port.unwrap_or(config.port);
            config.auto_start = request.auto_start.unwrap_or(config.auto_start);
            config.detached = request.detached.unwrap_or(config.detached);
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

    async fn start(self: Arc<Self>, _: Context, request: StartServerRequest) -> Result<StartServerResponse> {
        self.servers.start(&request.id)?;
        Ok(StartServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn stop(self: Arc<Self>, _: Context, request: StopServerRequest) -> Result<StopServerResponse> {
        self.servers.stop(&request.id)?;
        Ok(StopServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn restart(self: Arc<Self>, _: Context, request: RestartServerRequest) -> Result<RestartServerResponse> {
        self.servers.restart(&request.id)?;
        Ok(RestartServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    /// Every start makes the container again, so it is the same as restarting.
    async fn recreate(self: Arc<Self>, _: Context, request: RecreateServerRequest) -> Result<RecreateServerResponse> {
        self.servers.restart(&request.id)?;
        Ok(RecreateServerResponse { status: self.servers.status(&request.id) as i32 })
    }

    async fn command(self: Arc<Self>, _: Context, request: SendCommandRequest) -> Result<SendCommandResponse> {
        self.servers.find(&request.id)?;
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

    fn categories(&self, caller: &Caller, record: &Record) -> Vec<PropertyCategory> {
        let id = &record.config.id;
        let file = self.servers.files(id).and_then(|files| {
            files.read("server.properties", 1 << 20).map_err(|_| Error::new(Code::NotFound, "it has none yet"))
        });
        let file = file.map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
        let passwords = caller.access.allows(ResourceType::ServerProperties, ActionType::Update, id);
        settings::categories(&record.settings, &file, passwords)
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
        let (record, ()) =
            self.servers.edit(&request.server_id, |record| settings::update(&mut record.settings, request.updates))?;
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
