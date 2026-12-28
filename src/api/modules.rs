//! Modules and their templates.

use crate::{
    accounts::{Accounts, Caller, time},
    connect::{Code, Context, Error, Result, Service},
    crypto,
    db::now,
    modules::{self, Modules, is_inside, is_of_server},
    proto::*,
    rpc::{ActionType, ResourceType, module_service as call},
    servers::Servers,
};
use axum::Router;
use std::sync::Arc;

struct Api {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    modules: Arc<Modules>,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, modules: &Arc<Modules>) -> Router {
    let api = Api { accounts: accounts.clone(), servers: servers.clone(), modules: modules.clone() };
    Service::new(accounts, api)
        .method(call::ListModuleTemplates, Api::templates)
        .method(call::GetModuleTemplate, Api::template)
        .method(call::CreateModuleTemplate, Api::create_template)
        .method(call::UpdateModuleTemplate, Api::update_template)
        .method(call::DeleteModuleTemplate, Api::delete_template)
        .method(call::ListModules, Api::list)
        .method(call::GetModule, Api::get)
        .method(call::CreateModule, Api::create)
        .method(call::UpdateModule, Api::update)
        .method(call::DeleteModule, Api::delete)
        .method(call::StartModule, Api::start)
        .method(call::StopModule, Api::stop)
        .method(call::RestartModule, Api::restart)
        .method(call::GetModuleLogs, Api::logs)
        .method(call::GetAvailableAliases, Api::names)
        .router()
}

fn denied(what: &str) -> Error {
    Error::new(Code::PermissionDenied, what)
}

/// Other folders of the machine can hold anything, also the keys of the panel.
fn check_folders(caller: &Caller, wanted: &[VolumeMount], given: &[&[VolumeMount]]) -> Result<()> {
    let fine = |volume: &VolumeMount| is_inside(volume) || given.iter().any(|given| given.contains(volume));
    if caller.access.is_administrator() || wanted.iter().all(fine) {
        Ok(())
    } else {
        Err(denied("only administrators can give a module folders of the machine"))
    }
}

/// A module does nothing that who writes it could not do by hand.
fn check(caller: &Caller, module: &Module) -> Result<()> {
    let allowed = |resource, action| caller.access.allows(resource, action, &module.server_id);
    for volume in module.volume_overrides.iter().filter(|volume| is_of_server(volume)) {
        if !allowed(ResourceType::Files, if volume.read_only { ActionType::Read } else { ActionType::Update }) {
            return Err(denied("you do not have permission over the files of the server that the module would have"));
        }
    }
    let commands = module.event_hooks.iter().any(|hook| hook.action() == ModuleEventAction::Rcon);
    if commands && !allowed(ResourceType::Servers, ActionType::Command) {
        return Err(denied("you do not have permission to send commands to the server"));
    }
    Ok(())
}

/// What a template says, unless who creates a module says something.
fn or<T: Clone>(own: Vec<T>, template: &[T]) -> Vec<T> {
    if own.is_empty() { template.to_vec() } else { own }
}

impl Api {
    fn find_template(&self, id: &str) -> Result<ModuleTemplate> {
        self.accounts.db.with(|tx| modules::template(tx, id))
    }

    async fn templates(
        self: Arc<Self>,
        _: Context,
        request: ListModuleTemplatesRequest,
    ) -> Result<ListModuleTemplatesResponse> {
        let mut templates = self.accounts.db.with(modules::templates)?;
        templates.retain(|one| {
            request.r#type.is_none_or(|kind| one.r#type == kind)
                && request.category.as_ref().is_none_or(|category| one.category == *category)
        });
        Ok(ListModuleTemplatesResponse { templates })
    }

    async fn template(
        self: Arc<Self>,
        _: Context,
        request: GetModuleTemplateRequest,
    ) -> Result<GetModuleTemplateResponse> {
        Ok(GetModuleTemplateResponse { template: Some(self.find_template(&request.id)?) })
    }

    fn keep_template(
        &self,
        caller: &Caller,
        mut template: ModuleTemplate,
        had: &[VolumeMount],
    ) -> Result<ModuleTemplate> {
        modules::check_template(&mut template)?;
        check_folders(caller, &template.default_volumes, &[had])?;
        template.updated_at = Some(time(now()));
        self.accounts.db.with(|tx| modules::save_template(tx, &template))?;
        Ok(template)
    }

    async fn create_template(
        self: Arc<Self>,
        cx: Context,
        request: CreateModuleTemplateRequest,
    ) -> Result<CreateModuleTemplateResponse> {
        let template = ModuleTemplate {
            id: crypto::new_id(),
            name: request.name,
            description: request.description,
            r#type: ModuleTemplateType::Custom as i32,
            docker_image: request.docker_image,
            config_fields: request.config_fields,
            default_env: request.default_env,
            default_volumes: request.default_volumes,
            requires_server: request.requires_server,
            icon: request.icon,
            category: request.category,
            documentation: request.documentation,
            ports: request.ports,
            default_hooks: request.default_hooks,
            default_cmd: request.default_cmd,
            default_access_urls: request.default_access_urls,
            default_init_command: request.default_init_command,
            default_init_command_delay: request.default_init_command_delay,
            default_restart_after_init: request.default_restart_after_init,
            created_at: Some(time(now())),
            ..Default::default()
        };
        Ok(CreateModuleTemplateResponse { template: Some(self.keep_template(cx.caller()?, template, &[])?) })
    }

    async fn update_template(
        self: Arc<Self>,
        cx: Context,
        request: UpdateModuleTemplateRequest,
    ) -> Result<UpdateModuleTemplateResponse> {
        let mut template = self.find_template(&request.id)?;
        if template.r#type() != ModuleTemplateType::Custom {
            return Err(Error::new(Code::FailedPrecondition, "the templates of Cubel cannot be changed"));
        }
        let had = template.default_volumes.clone();
        macro_rules! set {
            ($($name:ident),*) => { $(if let Some(value) = request.$name { template.$name = value; })* };
        }
        set!(name, description, docker_image, requires_server, icon, category, documentation, default_cmd);
        set!(default_init_command, default_init_command_delay, default_restart_after_init);
        // The web sends the whole template with each change.
        template.config_fields = request.config_fields;
        template.default_env = request.default_env;
        template.default_volumes = request.default_volumes;
        template.ports = request.ports;
        template.default_hooks = request.default_hooks;
        template.default_access_urls = request.default_access_urls;
        Ok(UpdateModuleTemplateResponse { template: Some(self.keep_template(cx.caller()?, template, &had)?) })
    }

    async fn delete_template(
        self: Arc<Self>,
        _: Context,
        request: DeleteModuleTemplateRequest,
    ) -> Result<DeleteModuleTemplateResponse> {
        if self.find_template(&request.id)?.r#type() != ModuleTemplateType::Custom {
            return Err(Error::new(Code::FailedPrecondition, "the templates of Cubel cannot be deleted"));
        }
        self.accounts.db.with(|tx| modules::delete_template(tx, &request.id))?;
        Ok(DeleteModuleTemplateResponse {})
    }

    async fn full(&self, module: &Module) -> Result<Module> {
        let mut shown = self.modules.show(module)?;
        let usage = self.modules.usage(&module.id).await;
        shown.cpu_percent = usage.cpu_percent;
        shown.memory_usage = usage.memory as f64 / f64::from(1 << 20);
        Ok(shown)
    }

    async fn list(self: Arc<Self>, cx: Context, request: ListModulesRequest) -> Result<ListModulesResponse> {
        let access = &cx.caller()?.access;
        let mut shown = Vec::new();
        for module in self.modules.list()? {
            let object = if module.server_id.is_empty() { crate::access::ALL } else { &module.server_id };
            let wanted = request.server_id.as_ref().is_none_or(|id| module.server_id == *id)
                && request.template_id.as_ref().is_none_or(|id| module.template_id == *id);
            if wanted && access.allows(ResourceType::Modules, ActionType::Read, object) {
                let full = request.full_stats.unwrap_or_default();
                shown.push(if full { self.full(&module).await? } else { self.modules.show(&module)? });
            }
        }
        Ok(ListModulesResponse { modules: shown })
    }

    async fn get(self: Arc<Self>, _: Context, request: GetModuleRequest) -> Result<GetModuleResponse> {
        Ok(GetModuleResponse { module: Some(self.full(&self.modules.find(&request.id)?).await?) })
    }

    async fn create(self: Arc<Self>, cx: Context, request: CreateModuleRequest) -> Result<CreateModuleResponse> {
        let caller = cx.caller()?;
        let template = self.find_template(&request.template_id)?;
        if !request.server_id.is_empty() {
            self.servers.find(&request.server_id)?;
        }
        let text = |own: String, usual: &String| if own.is_empty() { usual.clone() } else { own };
        let module = Module {
            name: text(request.name, &template.name),
            server_id: request.server_id,
            env_overrides: request.env_overrides,
            volume_overrides: or(request.volume_overrides, &template.default_volumes),
            memory: request.memory,
            cpu_limit: request.cpu_limit,
            auto_start: request.auto_start,
            follow_server_lifecycle: request.follow_server_lifecycle,
            detached: request.detached,
            created_by_user_id: caller.user.id.clone(),
            created_by_username: caller.user.username.clone(),
            ports: or(request.ports, &template.ports),
            dependencies: request.dependencies,
            event_hooks: or(request.event_hooks, &template.default_hooks),
            cmd_override: text(request.cmd_override, &template.default_cmd),
            access_urls: or(request.access_urls, &template.default_access_urls),
            init_command: text(request.init_command, &template.default_init_command),
            init_command_delay: request.init_command_delay.max(template.default_init_command_delay),
            restart_after_init: request.restart_after_init || template.default_restart_after_init,
            template_id: template.id,
            ..Default::default()
        };
        check_folders(caller, &module.volume_overrides, &[&template.default_volumes])?;
        check(caller, &module)?;
        let module = self.modules.keep(module)?;
        if request.start_immediately {
            self.modules.start(&module.id)?;
        }
        Ok(CreateModuleResponse { module: Some(self.modules.show(&module)?) })
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateModuleRequest) -> Result<UpdateModuleResponse> {
        let caller = cx.caller()?;
        let old = self.modules.find(&request.id)?;
        let template = self.find_template(&old.template_id)?;
        // Neither is it a way to take what somebody else wrote.
        check(caller, &old)?;
        let mut module = old.clone();
        macro_rules! set {
            ($($name:ident),*) => { $(if let Some(value) = request.$name { module.$name = value; })* };
        }
        set!(name, memory, cpu_limit, auto_start, follow_server_lifecycle, detached, cmd_override);
        set!(init_command, init_command_delay, restart_after_init);
        // The web sends the whole module with each change.
        module.env_overrides = request.env_overrides;
        module.volume_overrides = request.volume_overrides;
        module.dependencies = request.dependencies;
        module.event_hooks = request.event_hooks;
        module.access_urls = request.access_urls;
        if request.clear_ports || !request.ports.is_empty() {
            module.ports = request.ports;
        }
        check_folders(caller, &module.volume_overrides, &[&template.default_volumes, &old.volume_overrides])?;
        check(caller, &module)?;
        Ok(UpdateModuleResponse { module: Some(self.modules.show(&self.modules.keep(module)?)?) })
    }

    async fn delete(self: Arc<Self>, _: Context, request: DeleteModuleRequest) -> Result<DeleteModuleResponse> {
        self.modules.delete(&request.id).await?;
        Ok(DeleteModuleResponse {})
    }

    fn status(&self, id: &str) -> Result<i32> {
        Ok(self.modules.show(&self.modules.find(id)?)?.status)
    }

    async fn start(self: Arc<Self>, _: Context, request: StartModuleRequest) -> Result<StartModuleResponse> {
        self.modules.start(&request.id)?;
        Ok(StartModuleResponse { status: self.status(&request.id)? })
    }

    async fn stop(self: Arc<Self>, _: Context, request: StopModuleRequest) -> Result<StopModuleResponse> {
        self.modules.stop(&request.id)?;
        Ok(StopModuleResponse { status: self.status(&request.id)? })
    }

    async fn restart(self: Arc<Self>, _: Context, request: RestartModuleRequest) -> Result<RestartModuleResponse> {
        self.modules.restart(&request.id)?;
        Ok(RestartModuleResponse { status: self.status(&request.id)? })
    }

    async fn logs(self: Arc<Self>, _: Context, request: GetModuleLogsRequest) -> Result<GetModuleLogsResponse> {
        self.modules.find(&request.id)?;
        let logs = self.modules.console(&request.id, request.tail.max(0) as usize);
        Ok(GetModuleLogsResponse { total: logs.len() as i32, logs })
    }

    async fn names(
        self: Arc<Self>,
        cx: Context,
        request: GetAvailableAliasesRequest,
    ) -> Result<GetAvailableAliasesResponse> {
        let module = request.module_id.map(|id| self.modules.find(&id)).transpose()?;
        let server = request.server_id.or_else(|| module.as_ref().map(|module| module.server_id.clone()));
        // Their values are only for who can see that server.
        let server = server
            .filter(|id| cx.caller().is_ok_and(|own| own.access.allows(ResourceType::Modules, ActionType::Read, id)));
        let server = server.filter(|id| !id.is_empty()).map(|id| self.servers.find(&id)).transpose()?;
        let module = module.filter(|module| server.as_ref().is_some_and(|server| server.config.id == module.server_id));
        let all = self.modules.known(module.as_ref(), server.as_ref()).into_iter();
        let aliases = all.map(|(name, description, value)| AliasInfo {
            alias: format!("{{{{{name}}}}}"),
            description,
            example_value: value,
        });
        Ok(GetAvailableAliasesResponse { aliases: aliases.collect() })
    }
}
