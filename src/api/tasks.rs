//! Tasks, backups, and what happened in each server.

use crate::{
    accounts::{Accounts, Caller, time},
    backups::{self, Order},
    connect::{Code, Context, Error, Result, Service},
    db::now,
    proto::*,
    rpc::{ActionType, ResourceType, backup_service, task_service as call},
    servers::Servers,
    tasks::{self, Tasks},
    transfers::Transfers,
};
use axum::Router;
use std::sync::Arc;

struct Api {
    accounts: Arc<Accounts>,
    servers: Arc<Servers>,
    tasks: Arc<Tasks>,
    transfers: Arc<Transfers>,
}

pub fn router(
    accounts: &Arc<Accounts>,
    servers: &Arc<Servers>,
    tasks: &Arc<Tasks>,
    transfers: &Arc<Transfers>,
) -> Router {
    let api = || Api {
        accounts: accounts.clone(),
        servers: servers.clone(),
        tasks: tasks.clone(),
        transfers: transfers.clone(),
    };
    let tasks = Service::new(accounts, api())
        .method(call::ListTasks, Api::list)
        .method(call::GetTask, Api::get)
        .method(call::CreateTask, Api::create)
        .method(call::UpdateTask, Api::update)
        .method(call::DeleteTask, Api::delete)
        .method(call::ToggleTask, Api::toggle)
        .method(call::TriggerTask, Api::trigger)
        .method(call::ListTaskExecutions, Api::of_task)
        .method(call::ListServerExecutions, Api::of_server)
        .method(call::GetTaskExecution, Api::execution)
        .method(call::CancelExecution, Api::cancel)
        .method(call::GetSchedulerStatus, Api::status)
        .router();
    let backups = Service::new(accounts, api())
        .method(backup_service::ListBackups, Api::backups)
        .method(backup_service::CreateBackup, Api::back_up)
        .method(backup_service::RestoreBackup, Api::restore)
        .method(backup_service::DeleteBackup, Api::delete_backup)
        .method(backup_service::InitBackupDownload, Api::download)
        .router();
    tasks.merge(backups)
}

/// A task does nothing that who writes it could not do by hand.
fn check(caller: &Caller, task: &ScheduledTask) -> Result<()> {
    let needed = match task.task_type() {
        TaskType::Command => (ResourceType::Servers, ActionType::Command),
        TaskType::Backup => (ResourceType::Servers, ActionType::Update),
        TaskType::Restart => (ResourceType::Servers, ActionType::Restart),
        TaskType::Start => (ResourceType::Servers, ActionType::Start),
        TaskType::Stop => (ResourceType::Servers, ActionType::Stop),
        // It can change any file of the server.
        TaskType::Script => (ResourceType::Files, ActionType::Update),
        TaskType::Webhook | TaskType::Unspecified => return Ok(()),
    };
    if caller.access.allows(needed.0, needed.1, &task.server_id) {
        Ok(())
    } else {
        Err(Error::new(Code::PermissionDenied, "you do not have permission to do what that task does"))
    }
}

/// The address and the secrets of a webhook are only for who can change it.
fn hide(caller: &Caller, task: &mut ScheduledTask) {
    if !caller.access.allows(ResourceType::Tasks, ActionType::Update, &task.server_id)
        && let Some(own) = &mut task.webhook_config
    {
        *own = WebhookTaskConfig::default();
    }
}

impl Api {
    fn find(&self, id: &str) -> Result<ScheduledTask> {
        self.accounts.db.with(|tx| tasks::find(tx, id))
    }

    async fn list(self: Arc<Self>, cx: Context, request: ListTasksRequest) -> Result<ListTasksResponse> {
        self.servers.find(&request.server_id)?;
        let mut tasks = self.accounts.db.with(|tx| tasks::list(tx, &request.server_id))?;
        let caller = cx.caller()?;
        tasks.iter_mut().for_each(|task| hide(caller, task));
        Ok(ListTasksResponse { tasks })
    }

    async fn get(self: Arc<Self>, cx: Context, request: GetTaskRequest) -> Result<GetTaskResponse> {
        let mut task = self.find(&request.id)?;
        hide(cx.caller()?, &mut task);
        Ok(GetTaskResponse { task: Some(task) })
    }

    async fn create(self: Arc<Self>, cx: Context, request: CreateTaskRequest) -> Result<CreateTaskResponse> {
        self.servers.find(&request.server_id)?;
        let task = ScheduledTask {
            server_id: request.server_id,
            name: request.name,
            description: request.description,
            task_type: request.task_type,
            status: TaskStatus::Enabled as i32,
            schedule: request.schedule,
            cron_expr: request.cron_expr,
            interval_secs: request.interval_secs,
            run_at: request.run_at,
            timezone: request.timezone,
            command_config: request.command_config,
            backup_config: request.backup_config,
            script_config: request.script_config,
            webhook_config: request.webhook_config,
            timeout: request.timeout,
            retry_count: request.retry_count,
            retry_delay: request.retry_delay,
            require_online: request.require_online,
            event_triggers: request.event_triggers,
            ..Default::default()
        };
        let caller = cx.caller()?;
        check(caller, &task)?;
        let task = self.tasks.keep(task)?;
        self.servers.act(&task.server_id, &caller.user.username, ServerActionKind::TaskCreate, &task.name);
        Ok(CreateTaskResponse { task: Some(task) })
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateTaskRequest) -> Result<UpdateTaskResponse> {
        let caller = cx.caller()?;
        let mut task = self.find(&request.id)?;
        // Neither is it a way to take what somebody else wrote.
        check(caller, &task)?;
        macro_rules! set {
            ($($name:ident),*) => { $(if let Some(value) = request.$name { task.$name = value; })* };
        }
        set!(name, description, task_type, schedule, cron_expr, interval_secs, timezone);
        set!(timeout, retry_count, retry_delay, require_online);
        task.run_at = request.run_at.or(task.run_at);
        task.command_config = request.command_config.or(task.command_config);
        task.backup_config = request.backup_config.or(task.backup_config);
        task.script_config = request.script_config.or(task.script_config);
        task.webhook_config = request.webhook_config.or(task.webhook_config);
        if request.clear_event_triggers || !request.event_triggers.is_empty() {
            task.event_triggers = request.event_triggers;
        }
        check(caller, &task)?;
        let task = self.tasks.keep(task)?;
        self.servers.act(&task.server_id, &caller.user.username, ServerActionKind::TaskUpdate, &task.name);
        Ok(UpdateTaskResponse { task: Some(task) })
    }

    async fn delete(self: Arc<Self>, cx: Context, request: DeleteTaskRequest) -> Result<DeleteTaskResponse> {
        let task = self.tasks.delete(&request.id)?;
        self.servers.act(&task.server_id, &cx.caller()?.user.username, ServerActionKind::TaskDelete, task.name);
        Ok(DeleteTaskResponse {})
    }

    async fn toggle(self: Arc<Self>, cx: Context, request: ToggleTaskRequest) -> Result<ToggleTaskResponse> {
        let caller = cx.caller()?;
        let mut task = self.find(&request.id)?;
        check(caller, &task)?;
        task.set_status(match (request.status(), task.status()) {
            (TaskStatus::Unspecified, TaskStatus::Enabled) => TaskStatus::Disabled,
            (TaskStatus::Unspecified, _) => TaskStatus::Enabled,
            (wanted, _) => wanted,
        });
        let task = self.tasks.keep(task)?;
        self.servers.act(&task.server_id, &caller.user.username, ServerActionKind::TaskToggle, &task.name);
        Ok(ToggleTaskResponse { task: Some(task) })
    }

    async fn trigger(self: Arc<Self>, cx: Context, request: TriggerTaskRequest) -> Result<TriggerTaskResponse> {
        let task = self.find(&request.id)?;
        check(cx.caller()?, &task)?;
        Ok(TriggerTaskResponse { execution: Some(self.tasks.run(task, TaskTrigger::Manual, None)?) })
    }

    async fn of_task(
        self: Arc<Self>,
        _: Context,
        request: ListTaskExecutionsRequest,
    ) -> Result<ListTaskExecutionsResponse> {
        let limit = request.limit;
        let executions = self.accounts.db.with(|tx| tasks::executions(tx, Some(&request.task_id), "", limit))?;
        Ok(ListTaskExecutionsResponse { executions })
    }

    async fn of_server(
        self: Arc<Self>,
        _: Context,
        request: ListServerExecutionsRequest,
    ) -> Result<ListServerExecutionsResponse> {
        let limit = request.limit;
        let executions = self.accounts.db.with(|tx| tasks::executions(tx, None, &request.server_id, limit))?;
        Ok(ListServerExecutionsResponse { executions })
    }

    async fn execution(
        self: Arc<Self>,
        _: Context,
        request: GetTaskExecutionRequest,
    ) -> Result<GetTaskExecutionResponse> {
        Ok(GetTaskExecutionResponse { execution: Some(self.accounts.db.with(|tx| tasks::execution(tx, &request.id))?) })
    }

    async fn cancel(self: Arc<Self>, _: Context, request: CancelExecutionRequest) -> Result<CancelExecutionResponse> {
        Ok(CancelExecutionResponse { execution: Some(self.tasks.cancel(&request.id)?) })
    }

    async fn status(self: Arc<Self>, _: Context, _: GetSchedulerStatusRequest) -> Result<GetSchedulerStatusResponse> {
        let mut active = Vec::new();
        for record in self.servers.list()? {
            let all = self.accounts.db.with(|tx| tasks::list(tx, &record.config.id))?;
            active.extend(all.into_iter().filter(|task| task.status() == TaskStatus::Enabled));
        }
        let next = active.iter().filter_map(|task| task.next_run).map(|at| at.seconds).min();
        Ok(GetSchedulerStatusResponse {
            running: true,
            active_tasks: active.len() as i32,
            running_executions: self.tasks.running() as i32,
            last_check: Some(time(now())),
            next_check: next.map(time),
        })
    }

    async fn backups(self: Arc<Self>, _: Context, request: ListBackupsRequest) -> Result<ListBackupsResponse> {
        self.servers.find(&request.server_id)?;
        let backups = self.accounts.db.with(|tx| backups::list(tx, &request.server_id))?;
        Ok(ListBackupsResponse { backups, operation: Some(self.servers.backup_operation(&request.server_id)) })
    }

    async fn back_up(self: Arc<Self>, cx: Context, request: CreateBackupRequest) -> Result<CreateBackupResponse> {
        let scope = match request.scope() {
            BackupScope::Full => BackupScope::Full,
            BackupScope::Paths => {
                return Err(Error::new(Code::InvalidArgument, "only tasks copy some files"));
            }
            _ => BackupScope::World,
        };
        let order = Order { scope, reason: BackupReason::Manual, ..Default::default() };
        self.servers.begin_backup(&request.server_id, order)?;
        let who = &cx.caller()?.user.username;
        self.servers.act(&request.server_id, who, ServerActionKind::BackupCreate, "");
        Ok(CreateBackupResponse {})
    }

    async fn restore(self: Arc<Self>, cx: Context, request: RestoreBackupRequest) -> Result<RestoreBackupResponse> {
        let who = &cx.caller()?.user.username;
        self.servers.begin_restore(&request.server_id, &request.name, !request.skip_safety_backup, who)?;
        Ok(RestoreBackupResponse {})
    }

    async fn delete_backup(self: Arc<Self>, _: Context, request: DeleteBackupRequest) -> Result<DeleteBackupResponse> {
        self.servers.delete_backup(&request.server_id, &request.name)?;
        Ok(DeleteBackupResponse {})
    }

    async fn download(
        self: Arc<Self>,
        _: Context,
        request: InitBackupDownloadRequest,
    ) -> Result<InitBackupDownloadResponse> {
        let size = self.servers.backup_size(&request.server_id, &request.name)?;
        let folder = self.servers.backups_of(&request.server_id);
        let session_id = self.transfers.offer_server_file(folder, &request.name, &request.name);
        Ok(InitBackupDownloadResponse { session_id, filename: request.name, total_size: size as i64 })
    }
}
