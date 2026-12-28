<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import { EmptyState, ConfirmDialog, AddressSelect } from '$lib/components/app';
	import { rpcClient, rpcErrorMessage, silentCallOptions } from '$lib/api/rpc-client';
	import { notify } from '$lib/stores/activity.svelte';
	import type { Module, ModuleTemplate } from '$lib/proto/cubel/v1/storage_pb';
	import { ModuleStatus } from '$lib/proto/cubel/v1/storage_pb';
	import { TONE_BADGE, TONE_BG } from '$lib/server-status';
	import { moduleStatusMeta } from '$lib/module-status';
	import { cn } from '$lib/utils';
	import {
		Loader2,
		Play,
		Square,
		RotateCw,
		Settings,
		Trash2,
		Terminal,
		Cpu,
		Server,
		Package,
		Globe,
		AlertCircle,
		RefreshCw
	} from '@lucide/svelte';
	import ModuleDialog from '$lib/components/server/ModuleDialog.svelte';
	import ModuleLogsDialog from '$lib/components/server/ModuleLogsDialog.svelte';
	import { onMount } from 'svelte';
	import { registerRefresh } from '$lib/stores/refresh';

	// Asked for by the button of the page
	let { addOpen = $bindable(false) }: { addOpen?: boolean } = $props();

	let modules = $state<Module[]>([]);
	// Those that can run without belonging to a server
	let freeTemplates = $state<ModuleTemplate[]>([]);
	let loading = $state(true);
	let actionLoading = $state<string | null>(null);

	let editDialogOpen = $state(false);
	let logsDialogOpen = $state(false);
	let selectedModule = $state<Module | null>(null);
	let deleteTarget = $state<Module | null>(null);
	let deleteOpen = $state(false);

	// Keep logs dialog synced with polled module status
	let liveSelectedModule = $derived(
		modules.find((m) => m.id === selectedModule?.id) ?? selectedModule
	);

	// Sort global modules before server-attached modules
	let sortedModules = $derived(
		[...modules].sort((a, b) => Number(Boolean(a.serverId)) - Number(Boolean(b.serverId)))
	);

	let pageVisible = $state(true);

	onMount(() => {
		pageVisible = document.visibilityState === 'visible';
		loadModules();
		loadTemplates();
		return registerRefresh(() => loadModules(true));
	});

	$effect(() => {
		if (!pageVisible) return;
		const interval = setInterval(() => loadModules(true), 5000);
		return () => clearInterval(interval);
	});

	function handleVisibilityChange() {
		pageVisible = document.visibilityState === 'visible';
		if (pageVisible) loadModules(true);
	}

	async function loadModules(silent = false) {
		try {
			if (!silent) loading = true;
			// Omitting serverId fetches modules across all servers
			const response = await rpcClient.module.listModules(
				{ fullStats: true },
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
			const res = await rpcClient.module.listModuleTemplates({});
			freeTemplates = res.templates.filter((template) => !template.requiresServer);
		} catch {
			notify.error('Failed to load module templates');
		}
	}

	async function handleStartModule(module: Module) {
		actionLoading = module.id;
		try {
			await rpcClient.module.startModule({ id: module.id });
			notify.success(`Starting ${module.name}...`);
			await loadModules(true);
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
			await loadModules(true);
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
			await loadModules(true);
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
			await loadModules(true);
		} catch (error) {
			notify.error(rpcErrorMessage(error, 'Failed to delete module'));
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
</script>

<svelte:document onvisibilitychange={handleVisibilityChange} />

<div class="space-y-4">
	{#if loading && modules.length === 0}
		<div class="grid gap-3 md:grid-cols-2 lg:grid-cols-3">
			{#each Array(3) as _, i (i)}
				<Skeleton class="h-32 rounded-lg" />
			{/each}
		</div>
	{:else if modules.length === 0}
		<div class="rounded-lg border bg-card">
			<EmptyState
				icon={Package}
				title="No active modules"
				description="You don't have any modules running on any of your servers right now."
			/>
		</div>
	{:else}
		<div class="grid gap-3 md:grid-cols-2 lg:grid-cols-3">
			{#each sortedModules as module (module.id)}
				{@const busy = actionLoading === module.id}
				{@const meta = moduleStatusMeta(module.status)}
				<div
					class={cn(
						'group flex flex-col rounded-lg border bg-card p-4 transition-colors hover:border-primary/20'
					)}
				>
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
							<div class="mt-0.5 flex items-center gap-1.5 text-xs text-muted-foreground">
								<span class="flex min-w-0 items-center gap-1">
									{#if !module.serverId}
										<Globe class="size-3 shrink-0" />
										<span class="truncate">Without a server</span>
									{:else}
										<Server class="size-3 shrink-0" />
										<span class="truncate">{module.serverName || module.serverId}</span>
									{/if}
								</span>
								<span>·</span>
								<span class="truncate">{module.templateName}</span>
							</div>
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

					<div class="mt-3 flex h-4 items-center gap-3 text-xs text-muted-foreground">
						{#if module.status === ModuleStatus.RUNNING && module.memoryUsage > 0}
							<span class="flex items-center gap-1">
								<Cpu class="size-3" />
								<span class="tabular">{module.memoryUsage.toFixed(0)} MB</span>
							</span>
							<span class="tabular">CPU: {module.cpuPercent.toFixed(1)}%</span>
						{/if}
					</div>

					{#if module.problem}
						<p class="mt-2 flex items-start gap-1.5 text-xs text-status-danger">
							<AlertCircle class="mt-0.5 size-3.5 shrink-0" />
							{module.problem}
						</p>
					{/if}
					{#if module.doing}
						<p class="mt-2 flex items-start gap-1.5 text-xs text-muted-foreground">
							<Loader2 class="mt-0.5 size-3.5 shrink-0 animate-spin" />
							{module.doing}
						</p>
					{/if}
					{#if module.restartNeeded}
						<button
							class="mt-2 flex items-center gap-1.5 text-xs text-status-warn hover:underline"
							onclick={() => handleRestartModule(module)}
							disabled={busy}
						>
							<RefreshCw class="size-3.5 shrink-0" />
							Restart it to use the new settings
						</button>
					{/if}
					{#if module.addresses.length > 0}
						<div class="mt-3">
							<AddressSelect addresses={module.addresses} label="URL" link />
						</div>
					{/if}

					<div class="mt-3 flex items-center justify-between gap-2 border-t pt-2.5">
						<div class="flex min-w-0 items-center gap-1">
							{#if module.autoStart}
								<Badge variant="secondary">Auto-start</Badge>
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
		<p class="tabular text-xs text-muted-foreground">
			{modules.length}
			{modules.length === 1 ? 'instance' : 'instances'}
		</p>
	{/if}
</div>

<ConfirmDialog
	bind:open={deleteOpen}
	title="Delete {deleteTarget?.name ?? 'module'}?"
	description="This will stop and remove the container and all module data."
	confirmLabel="Delete module"
	destructive
	onConfirm={confirmDelete}
/>

{#if selectedModule}
	<ModuleDialog
		bind:open={editDialogOpen}
		mode="edit"
		module={selectedModule}
		onSuccess={() => loadModules(true)}
	/>

	<ModuleLogsDialog bind:open={logsDialogOpen} module={liveSelectedModule ?? selectedModule} />
{/if}

<ModuleDialog
	bind:open={addOpen}
	mode="create"
	templates={freeTemplates}
	onSuccess={() => loadModules(true)}
	onTemplateDeleted={loadTemplates}
/>
