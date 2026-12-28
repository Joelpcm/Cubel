<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import { SectionCard, EmptyState, ConfirmDialog, AddressSelect } from '$lib/components/app';
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { registerRefresh } from '$lib/stores/refresh';
	import { notify } from '$lib/stores/activity.svelte';
	import type { Server, Module, ModuleTemplate } from '$lib/proto/cubel/v1/storage_pb';
	import {
		ModuleStatus,
		ModuleProtocol,
		ModuleProtocolSchema
	} from '$lib/proto/cubel/v1/storage_pb';
	import { enumLabel } from '$lib/proto-meta';
	import { TONE_BADGE, TONE_BG } from '$lib/server-status';
	import { moduleStatusMeta } from '$lib/module-status';
	import { getEventTypeLabel } from '$lib/utils/events';
	import { cn } from '$lib/utils';
	import {
		Loader2,
		Plus,
		Play,
		Square,
		RotateCw,
		Settings,
		Trash2,
		Terminal,
		Cpu,
		Package,
		Puzzle,
		Link,
		Zap,
		AlertCircle,
		RefreshCw
	} from '@lucide/svelte';
	import ModuleDialog from './ModuleDialog.svelte';
	import ModuleLogsDialog from './ModuleLogsDialog.svelte';
	import ModuleTemplateCreateDialog from './ModuleTemplateCreateDialog.svelte';

	interface Props {
		server: Server;
		active?: boolean;
	}

	let { server, active = false }: Props = $props();

	let modules = $state<Module[]>([]);
	let templates = $state<ModuleTemplate[]>([]);
	let loading = $state(true);
	let actionLoading = $state<string | null>(null);

	let createDialogOpen = $state(false);
	let editDialogOpen = $state(false);
	let logsDialogOpen = $state(false);
	let templateCreateDialogOpen = $state(false);
	let selectedModule = $state<Module | null>(null);
	let deleteTarget = $state<Module | null>(null);
	let deleteOpen = $state(false);

	// Normalize per-core Docker CPU usage by host core count
	function hostCpuShare(percent: number): number {
		return server.cpuCores > 0 ? percent / server.cpuCores : percent;
	}

	// Keep logs dialog module synced with polled list
	let liveSelectedModule = $derived(
		modules.find((m) => m.id === selectedModule?.id) ?? selectedModule
	);

	let hasLoaded = $state(false);
	// svelte-ignore state_referenced_locally
	let previousServerId = $state(server.id);

	// Reset module state when server changes
	$effect(() => {
		if (server.id !== previousServerId) {
			previousServerId = server.id;
			modules = [];
			templates = [];
			loading = true;
			hasLoaded = false;
		}
	});

	// Load modules when tab first opens
	$effect(() => {
		if (active && !hasLoaded) {
			hasLoaded = true;
			loadModules();
			loadTemplates();
		}
	});

	// Poll modules while tab is active
	$effect(() => {
		if (!active || !hasLoaded) return;
		const interval = setInterval(() => loadModules(true), 5000);
		return () => clearInterval(interval);
	});

	$effect(() => {
		if (!active) return;
		return registerRefresh(() => Promise.all([loadModules(true), loadTemplates()]));
	});

	async function loadModules(silent = false) {
		try {
			if (!silent) loading = true;
			const response = await rpcClient.module.listModules(
				{ serverId: server.id, fullStats: true },
				silent ? silentCallOptions : undefined
			);
			modules = response.modules;
		} catch {
			if (!silent) notify.error('Failed to load modules');
		} finally {
			if (!silent) loading = false;
		}
	}

	async function loadTemplates() {
		try {
			const response = await rpcClient.module.listModuleTemplates({});
			templates = response.templates;
		} catch {
			notify.error('Failed to load module templates');
		}
	}

	async function handleStartModule(module: Module) {
		actionLoading = module.id;
		try {
			await rpcClient.module.startModule({ id: module.id });
			notify.success(`Starting ${module.name}...`);
			await loadModules();
		} catch (error) {
			notify.error(
				`Failed to start module: ${error instanceof Error ? error.message : 'Unknown error'}`
			);
		} finally {
			actionLoading = null;
		}
	}

	async function handleStopModule(module: Module) {
		actionLoading = module.id;
		try {
			await rpcClient.module.stopModule({ id: module.id });
			notify.success(`Stopping ${module.name}...`);
			await loadModules();
		} catch (error) {
			notify.error(
				`Failed to stop module: ${error instanceof Error ? error.message : 'Unknown error'}`
			);
		} finally {
			actionLoading = null;
		}
	}

	async function handleRestartModule(module: Module) {
		actionLoading = module.id;
		try {
			await rpcClient.module.restartModule({ id: module.id });
			notify.success(`Restarting ${module.name}...`);
			await loadModules();
		} catch (error) {
			notify.error(
				`Failed to restart module: ${error instanceof Error ? error.message : 'Unknown error'}`
			);
		} finally {
			actionLoading = null;
		}
	}

	function requestDelete(module: Module) {
		deleteTarget = module;
		deleteOpen = true;
	}

	async function confirmDelete() {
		if (!deleteTarget) return;
		const module = deleteTarget;
		actionLoading = module.id;
		try {
			await rpcClient.module.deleteModule({ id: module.id });
			notify.success(`Module "${module.name}" deleted`);
			await loadModules();
		} catch (error) {
			notify.error(
				`Failed to delete module: ${error instanceof Error ? error.message : 'Unknown error'}`
			);
		} finally {
			actionLoading = null;
		}
	}

	function openEditDialog(module: Module) {
		selectedModule = module;
		editDialogOpen = true;
	}

	function openLogsDialog(module: Module) {
		selectedModule = module;
		logsDialogOpen = true;
	}

	function getDependencyName(moduleId: string): string {
		const dep = modules.find((m) => m.id === moduleId);
		return dep?.name || moduleId.slice(0, 8);
	}

	function hasAdvancedConfig(module: Module): boolean {
		return (module.dependencies?.length ?? 0) > 0 || (module.eventHooks?.length ?? 0) > 0;
	}

	function handleModuleCreated() {
		loadModules();
		// Schedule follow-up refreshes for fast status changes
		setTimeout(() => loadModules(true), 1000);
		setTimeout(() => loadModules(true), 3000);
	}

	function handleModuleUpdated() {
		loadModules();
	}

	function handleTemplateCreated() {
		loadTemplates();
	}
</script>

<SectionCard title="Server modules" description="Companion services attached to this server">
	{#snippet action()}
		<Button variant="outline" size="sm" onclick={() => (templateCreateDialogOpen = true)}>
			<Puzzle class="size-4" />
			Create template
		</Button>
		<Button size="sm" onclick={() => (createDialogOpen = true)} disabled={templates.length === 0}>
			<Plus class="size-4" />
			Add module
		</Button>
	{/snippet}

	{#if loading}
		<div class="grid gap-3 lg:grid-cols-2">
			{#each Array(2) as _, i (i)}
				<Skeleton class="h-44 rounded-lg" />
			{/each}
		</div>
	{:else if modules.length === 0}
		<EmptyState
			icon={Package}
			title="No modules attached"
			description="Add a module to extend this server with companion services."
		>
			{#if templates.length > 0}
				<Button size="sm" onclick={() => (createDialogOpen = true)}>
					<Plus class="size-4" />
					Add module
				</Button>
			{:else}
				<p class="text-xs text-muted-foreground">No module templates available</p>
			{/if}
		</EmptyState>
	{:else}
		<div class="grid gap-3 lg:grid-cols-2">
			{#each modules as module (module.id)}
				{@const busy = actionLoading === module.id}
				{@const meta = moduleStatusMeta(module.status)}
				<div
					class="group flex flex-col rounded-lg border bg-card p-4 transition-colors hover:border-primary/20"
				>
					<div class="flex-1">
						<div class="flex items-start justify-between gap-2">
							<div class="min-w-0 flex-1">
								<div class="flex items-center gap-2">
									<h3 class="truncate text-sm font-medium">{module.name}</h3>
									<span
										class={cn(
											'inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-xs font-medium',
											TONE_BADGE[meta.tone]
										)}
									>
										<span
											class={cn(
												'size-1.5 rounded-full',
												TONE_BG[meta.tone],
												meta.transitional && 'animate-pulse'
											)}
										></span>
										{meta.label}
									</span>
								</div>
								<p class="mt-0.5 truncate text-xs text-muted-foreground">
									{module.templateName}{#if module.createdByUsername}<span
											class="text-muted-foreground/70"
										>
											· by {module.createdByUsername}</span
										>{/if}
								</p>
							</div>
							<div class="flex shrink-0 items-center gap-1">
								{#if module.status === ModuleStatus.STOPPED || module.status === ModuleStatus.ERROR}
									<Button
										size="icon"
										variant="ghost"
										class="size-8 text-status-ok hover:bg-status-ok/10 hover:text-status-ok"
										onclick={() => handleStartModule(module)}
										disabled={busy}
										title="Start module"
									>
										{#if busy}
											<Loader2 class="size-4 animate-spin" />
										{:else}
											<Play class="size-4" />
										{/if}
									</Button>
								{:else if module.status === ModuleStatus.RUNNING}
									<Button
										size="icon"
										variant="ghost"
										class="size-8 text-status-danger hover:bg-status-danger/10 hover:text-status-danger"
										onclick={() => handleStopModule(module)}
										disabled={busy}
										title="Stop module"
									>
										{#if busy}
											<Loader2 class="size-4 animate-spin" />
										{:else}
											<Square class="size-4" />
										{/if}
									</Button>
									<Button
										size="icon"
										variant="ghost"
										class="size-8"
										onclick={() => handleRestartModule(module)}
										disabled={busy}
										title="Restart module"
									>
										<RotateCw class="size-4" />
									</Button>
								{:else if meta.transitional}
									<Button size="icon" variant="ghost" class="size-8" disabled>
										<Loader2 class="size-4 animate-spin" />
									</Button>
								{/if}
							</div>
						</div>

						{#if module.problem}
							<p class="mt-3 flex items-start gap-1.5 text-xs text-status-danger">
								<AlertCircle class="mt-0.5 size-3.5 shrink-0" />
								{module.problem}
							</p>
						{/if}
						{#if module.doing}
							<p class="mt-3 flex items-start gap-1.5 text-xs text-muted-foreground">
								<Loader2 class="mt-0.5 size-3.5 shrink-0 animate-spin" />
								{module.doing}
							</p>
						{/if}
						{#if module.restartNeeded}
							<button
								class="mt-3 flex items-center gap-1.5 text-xs text-status-warn hover:underline"
								onclick={() => handleRestartModule(module)}
								disabled={busy}
							>
								<RefreshCw class="size-3.5 shrink-0" />
								Restart it to use the new settings
							</button>
						{/if}

						<div class="mt-3 space-y-2 text-xs">
							{#if module.ports.length}
								<div class="flex flex-wrap gap-1.5">
									{#each module.ports as port, i (i)}
										<Badge variant="outline" class="font-mono">
											{port.name || 'Port'}: {port.hostPort || '?'}:{port.containerPort}/{enumLabel(
												ModuleProtocolSchema,
												port.protocol || ModuleProtocol.TCP
											)}
										</Badge>
									{/each}
								</div>
							{:else}
								<span class="text-muted-foreground">No ports</span>
							{/if}
							{#if module.status === ModuleStatus.RUNNING && module.memoryUsage > 0}
								<div class="flex items-center gap-3 text-muted-foreground">
									<span class="flex items-center gap-1">
										<Cpu class="size-3" />
										<span class="tabular">{module.memoryUsage.toFixed(0)} MB</span>
									</span>
									<span
										class="tabular"
										title={server.cpuCores > 0
											? `${module.cpuPercent.toFixed(0)}% total across ${server.cpuCores} cores`
											: undefined}
									>
										CPU: {hostCpuShare(module.cpuPercent).toFixed(1)}%
									</span>
								</div>
							{/if}
						</div>

						{#if module.addresses.length > 0}
							<div class="mt-3">
								<AddressSelect addresses={module.addresses} label="URL" link />
							</div>
						{/if}

						{#if hasAdvancedConfig(module)}
							<div class="mt-3 space-y-1.5 text-xs">
								{#if module.dependencies && module.dependencies.length > 0}
									<div class="flex items-center gap-1.5 text-muted-foreground">
										<Link class="size-3 shrink-0" />
										<span>Depends on:</span>
										<span class="truncate text-foreground">
											{module.dependencies.map((d) => getDependencyName(d.moduleId)).join(', ')}
										</span>
									</div>
								{/if}
								{#if module.eventHooks && module.eventHooks.length > 0}
									<div class="flex items-center gap-1.5 text-muted-foreground">
										<Zap class="size-3 shrink-0" />
										<span
											>{module.eventHooks.length} hook{module.eventHooks.length > 1
												? 's'
												: ''}</span
										>
										<span class="truncate text-muted-foreground/70">
											({module.eventHooks.map((h) => getEventTypeLabel(h.event)).join(', ')})
										</span>
									</div>
								{/if}
							</div>
						{/if}
					</div>

					<div class="mt-3 flex items-center justify-between gap-2 border-t pt-2.5">
						<div class="flex min-w-0 flex-wrap items-center gap-1">
							{#if module.autoStart}
								<Badge variant="secondary">Auto-start</Badge>
							{/if}
							{#if module.followServerLifecycle}
								<Badge variant="secondary">Follows server</Badge>
							{/if}
							{#if module.detached}
								<Badge variant="secondary">Stays on</Badge>
							{/if}
						</div>
						<div
							class="flex shrink-0 items-center gap-1 opacity-60 transition-opacity group-hover:opacity-100"
						>
							<Button
								size="icon"
								variant="ghost"
								class="size-7"
								onclick={() => openLogsDialog(module)}
								title="View logs"
							>
								<Terminal class="size-3.5" />
							</Button>
							<Button
								size="icon"
								variant="ghost"
								class="size-7"
								onclick={() => openEditDialog(module)}
								title="Edit module"
							>
								<Settings class="size-3.5" />
							</Button>
							<Button
								size="icon"
								variant="ghost"
								class="size-7 text-status-danger hover:bg-status-danger/10 hover:text-status-danger"
								onclick={() => requestDelete(module)}
								disabled={busy}
								title="Delete module"
							>
								<Trash2 class="size-3.5" />
							</Button>
						</div>
					</div>
				</div>
			{/each}
		</div>
	{/if}
</SectionCard>

<ConfirmDialog
	bind:open={deleteOpen}
	title="Delete {deleteTarget?.name ?? 'module'}?"
	description="This will stop and remove the container and all module data."
	confirmLabel="Delete module"
	destructive
	onConfirm={confirmDelete}
/>

<ModuleDialog
	bind:open={createDialogOpen}
	mode="create"
	{server}
	{templates}
	onSuccess={handleModuleCreated}
	onTemplateDeleted={loadTemplates}
/>

{#if selectedModule}
	<ModuleDialog
		bind:open={editDialogOpen}
		mode="edit"
		module={selectedModule}
		onSuccess={handleModuleUpdated}
	/>

	<ModuleLogsDialog bind:open={logsDialogOpen} module={liveSelectedModule ?? selectedModule} />
{/if}

<ModuleTemplateCreateDialog
	bind:open={templateCreateDialogOpen}
	onSuccess={handleTemplateCreated}
/>
