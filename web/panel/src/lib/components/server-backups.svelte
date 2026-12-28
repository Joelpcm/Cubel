<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { notify } from '$lib/stores/activity.svelte';
	import { registerRefresh } from '$lib/stores/refresh';
	import { timestampDate } from '@bufbuild/protobuf/wkt';
	import { ConfirmDialog, EmptyState, SectionCard } from '$lib/components/app';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Progress } from '$lib/components/ui/progress';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		AlertCircle,
		Archive,
		Download,
		Globe,
		Loader2,
		Package,
		RotateCcw,
		Trash2
	} from '@lucide/svelte';
	import { formatBytes } from '$lib/utils';
	import { enumLabel } from '$lib/proto-meta';
	import { ServerStatus, type Server } from '$lib/proto/cubel/v1/storage_pb';
	import {
		BackupReasonSchema,
		BackupScope,
		BackupScopeSchema,
		type Backup,
		type BackupOperation
	} from '$lib/proto/cubel/v1/backup_pb';

	let { server }: { server: Server } = $props();

	let backups = $state<Backup[]>([]);
	let operation = $state<BackupOperation | undefined>(undefined);
	let loading = $state(true);
	let restoring = $state<Backup | null>(null);
	let deleting = $state<Backup | null>(null);
	let deleteOpen = $state(false);
	let safetyBackup = $state(true);
	let submitting = $state(false);

	let busy = $derived(!!operation?.running || submitting);
	let stopped = $derived(
		server.status === ServerStatus.STOPPED || server.status === ServerStatus.ERROR
	);
	let percent = $derived(
		operation && operation.bytesTotal > 0n
			? Math.min(100, Number((operation.bytesDone * 100n) / operation.bytesTotal))
			: 0
	);

	// More often while something is going on
	$effect(() => {
		const id = server.id;
		load(id);
		const timer = setInterval(() => load(id), operation?.running ? 1000 : 10000);
		return () => clearInterval(timer);
	});

	$effect(() => registerRefresh(() => load(server.id)));

	async function load(id: string) {
		try {
			const response = await rpcClient.backup.listBackups({ serverId: id }, silentCallOptions);
			if (id !== server.id) return;
			if (operation?.running && response.operation && !response.operation.running) {
				const did = response.operation.restoring ? 'Backup restored' : 'Backup ready';
				if (!response.operation.error) notify.success(did);
			}
			backups = response.backups;
			operation = response.operation;
		} catch {
			// Try again on the next refresh
		} finally {
			loading = false;
		}
	}

	async function run(job: () => Promise<unknown>) {
		submitting = true;
		try {
			await job();
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		} finally {
			submitting = false;
		}
	}

	const createBackup = (scope: BackupScope) =>
		run(() => rpcClient.backup.createBackup({ serverId: server.id, scope }));

	const restore = () =>
		run(async () => {
			if (!restoring) return;
			await rpcClient.backup.restoreBackup({
				serverId: server.id,
				name: restoring.name,
				skipSafetyBackup: !safetyBackup
			});
			restoring = null;
		});

	const remove = () =>
		run(async () => {
			if (!deleting) return;
			await rpcClient.backup.deleteBackup({ serverId: server.id, name: deleting.name });
			notify.success('Backup deleted');
		});

	const download = (backup: Backup) =>
		run(async () => {
			const response = await rpcClient.backup.initBackupDownload({
				serverId: server.id,
				name: backup.name
			});
			const a = document.createElement('a');
			a.href = `/api/v1/download/${response.sessionId}`;
			a.download = response.filename;
			a.click();
		});
</script>

<SectionCard
	title="Backups"
	description="The world is enough to undo a bad day in the game. The whole server also keeps its mods and settings. To make them by themselves, create a task in Tasks."
>
	{#snippet action()}
		<Button
			variant="outline"
			size="sm"
			onclick={() => createBackup(BackupScope.WORLD)}
			disabled={busy}
		>
			<Globe class="size-4" />
			Back up the world
		</Button>
		<Button size="sm" onclick={() => createBackup(BackupScope.FULL)} disabled={busy}>
			<Package class="size-4" />
			Back up everything
		</Button>
	{/snippet}

	{#if operation?.running}
		<div class="mb-4 space-y-2 rounded-lg border bg-muted/30 p-3" role="status">
			<p class="flex items-center gap-2 text-sm">
				<Loader2 class="size-4 animate-spin text-primary" />
				{operation.restoring ? 'Restoring' : 'Copying'}
				<span class="tabular text-xs text-muted-foreground">
					{formatBytes(Number(operation.bytesDone))}
					{#if operation.bytesTotal > 0n}of {formatBytes(Number(operation.bytesTotal))}{/if}
				</span>
			</p>
			<Progress value={percent} />
		</div>
	{:else if operation?.error}
		<p class="mb-4 flex items-start gap-2 text-sm text-status-danger" role="alert">
			<AlertCircle class="mt-0.5 size-4 shrink-0" />
			{operation.error}
		</p>
	{/if}

	{#if loading}
		<div class="flex justify-center py-8">
			<Loader2 class="size-6 animate-spin text-muted-foreground" />
		</div>
	{:else if backups.length === 0}
		<EmptyState
			icon={Archive}
			title="No backups yet"
			description="Make one before changing something big, or create a task that makes them every night."
		/>
	{:else}
		{#if !stopped}
			<p class="mb-2 text-xs text-muted-foreground">Stop the server to restore a backup.</p>
		{/if}
		<ul class="divide-y">
			{#each backups as backup (backup.name)}
				<li class="flex flex-col gap-3 py-3 sm:flex-row sm:items-center sm:justify-between">
					<div class="min-w-0 space-y-1">
						<div class="flex flex-wrap items-center gap-2 text-sm">
							<span class="font-medium">
								{backup.createdAt ? timestampDate(backup.createdAt).toLocaleString() : backup.name}
							</span>
							<Badge variant="secondary">{enumLabel(BackupScopeSchema, backup.scope)}</Badge>
						</div>
						<p class="text-xs break-all text-muted-foreground">
							{[
								enumLabel(BackupReasonSchema, backup.reason),
								backup.mcVersion && `Minecraft ${backup.mcVersion}`,
								formatBytes(Number(backup.size)),
								backup.scope === BackupScope.PATHS && backup.paths.join(', ')
							]
								.filter(Boolean)
								.join(' · ')}
						</p>
					</div>
					<div class="flex shrink-0 items-center gap-1">
						<Button
							size="sm"
							variant="outline"
							disabled={busy || !stopped}
							onclick={() => {
								safetyBackup = true;
								restoring = backup;
							}}
						>
							<RotateCcw class="size-4" />
							Restore
						</Button>
						<Button
							size="icon"
							variant="ghost"
							class="size-8"
							title="Download"
							aria-label="Download"
							onclick={() => download(backup)}
						>
							<Download class="size-4" />
						</Button>
						<Button
							size="icon"
							variant="ghost"
							class="size-8 text-muted-foreground hover:text-destructive"
							title="Delete"
							aria-label="Delete"
							disabled={busy}
							onclick={() => {
								deleting = backup;
								deleteOpen = true;
							}}
						>
							<Trash2 class="size-4" />
						</Button>
					</div>
				</li>
			{/each}
		</ul>
	{/if}
</SectionCard>

<ConfirmDialog
	bind:open={deleteOpen}
	title="Delete this backup?"
	description="{deleting?.name ?? ''}\nThis cannot be undone."
	confirmLabel="Delete backup"
	destructive
	onConfirm={remove}
/>

<Dialog.Root
	open={restoring !== null}
	onOpenChange={(open) => {
		if (!open) restoring = null;
	}}
>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>Restore this backup?</Dialog.Title>
			<Dialog.Description>
				{#if restoring?.scope === BackupScope.FULL}
					The whole server goes back to how it was, including its mods, settings and modpack
					version. Only the logs are kept.
				{:else if restoring?.scope === BackupScope.WORLD}
					The world goes back to how it was. Mods and settings stay as they are now.
				{:else}
					The files in the backup replace the current ones. Everything else stays as it is.
				{/if}
			</Dialog.Description>
		</Dialog.Header>
		<label class="flex cursor-pointer items-start gap-3 text-sm">
			<Checkbox bind:checked={safetyBackup} class="mt-0.5" />
			Copy first what there is now, to be able to come back
		</label>
		<Dialog.Footer>
			<Button variant="outline" onclick={() => (restoring = null)}>Cancel</Button>
			<Button onclick={restore} disabled={busy}>Restore</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
