<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { authStore } from '$lib/stores/auth';
	import { toast } from 'svelte-sonner';
	import { timestampDate } from '@bufbuild/protobuf/wkt';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Label } from '$lib/components/ui/label';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		Card,
		CardContent,
		CardDescription,
		CardHeader,
		CardTitle
	} from '$lib/components/ui/card';
	import { Archive, Download, Globe, Loader2, RotateCcw, Trash2 } from '@lucide/svelte';
	import { formatBytes } from '$lib/utils';
	import { ServerStatus, type Server } from '$lib/proto/cubel/v1/common_pb';
	import type { ServerOperation } from '$lib/proto/cubel/v1/server_pb';
	import { BackupScope, type Backup } from '$lib/proto/cubel/v1/backup_pb';

	let {
		server,
		active,
		operation = $bindable()
	}: { server: Server; active?: boolean; operation?: ServerOperation } = $props();

	let backups = $state<Backup[]>([]);
	let loading = $state(true);
	let restoring = $state<Backup | null>(null);
	let safetyBackup = $state(true);
	let submitting = $state(false);
	let busy = $derived(!!operation?.running || submitting);

	const scopes: Record<number, string> = {
		[BackupScope.WORLD]: 'World',
		[BackupScope.FULL]: 'Whole server',
		[BackupScope.CUSTOM]: 'Some files'
	};
	const reasons: Record<string, string> = {
		manual: 'Made by hand',
		scheduled: 'Scheduled task',
		'before-update': 'Before changing the modpack',
		'before-restore': 'Before restoring a backup'
	};

	// Also reload when an operation ends, as it may have made or removed backups
	$effect(() => {
		void operation?.running;
		if (active) load(server.id);
	});

	async function load(id: string) {
		try {
			const response = await rpcClient.backup.listBackups({ serverId: id }, silentCallOptions);
			if (id === server.id) backups = response.backups;
		} catch (error) {
			toast.error(error instanceof Error ? error.message : 'Failed to load the backups');
		} finally {
			loading = false;
		}
	}

	async function createBackup(scope: BackupScope) {
		submitting = true;
		try {
			operation = (await rpcClient.backup.createBackup({ serverId: server.id, scope })).operation;
		} catch {
			// The error is already shown by the API client
		} finally {
			submitting = false;
		}
	}

	async function restore() {
		if (!restoring) return;
		submitting = true;
		try {
			const response = await rpcClient.backup.restoreBackup({
				serverId: server.id,
				name: restoring.name,
				skipSafetyBackup: !safetyBackup
			});
			operation = response.operation;
			restoring = null;
		} catch {
			// The error is already shown by the API client
		} finally {
			submitting = false;
		}
	}

	async function remove(backup: Backup) {
		if (!confirm(`Delete the backup "${backup.name}"? This cannot be undone.`)) return;
		try {
			await rpcClient.backup.deleteBackup({ serverId: server.id, name: backup.name });
			toast.success('Backup deleted');
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		}
	}

	async function download(backup: Backup) {
		try {
			const response = await rpcClient.backup.initBackupDownload({
				serverId: server.id,
				name: backup.name
			});
			const token = authStore.getToken();
			const a = document.createElement('a');
			a.href = `/api/v1/download/${response.sessionId}${token ? `?token=${encodeURIComponent(token)}` : ''}`;
			a.download = response.filename;
			a.click();
		} catch {
			// The error is already shown by the API client
		}
	}
</script>

<Card class="border-border/50 shadow-sm">
	<CardHeader class="flex flex-col gap-4 pb-4 lg:flex-row lg:items-start lg:justify-between">
		<div class="space-y-1.5">
			<CardTitle class="text-xl">Backups</CardTitle>
			<CardDescription>
				The world is enough to undo a bad day in the game. Back up the whole server to also keep its
				mods and settings. For automatic backups, create a task in Tasks.
			</CardDescription>
		</div>
		<div class="flex shrink-0 flex-wrap gap-2">
			<Button variant="outline" onclick={() => createBackup(BackupScope.WORLD)} disabled={busy}>
				<Globe class="mr-2 h-4 w-4" />
				Back up world
			</Button>
			<Button onclick={() => createBackup(BackupScope.FULL)} disabled={busy}>
				<Archive class="mr-2 h-4 w-4" />
				Back up whole server
			</Button>
		</div>
	</CardHeader>
	<CardContent>
		{#if loading}
			<div class="flex justify-center py-8">
				<Loader2 class="h-6 w-6 animate-spin text-muted-foreground" />
			</div>
		{:else if backups.length === 0}
			<p class="py-8 text-center text-sm text-muted-foreground">This server has no backups yet.</p>
		{:else}
			<ul class="divide-y divide-border/50">
				{#each backups as backup (backup.name)}
					<li class="flex flex-col gap-3 py-3 sm:flex-row sm:items-center sm:justify-between">
						<div class="min-w-0 space-y-1">
							<div class="flex flex-wrap items-center gap-2">
								<span class="font-medium">
									{backup.createdAt ? timestampDate(backup.createdAt).toLocaleString() : ''}
								</span>
								{#if scopes[backup.scope]}
									<Badge variant="secondary">{scopes[backup.scope]}</Badge>
								{/if}
								{#if backup.modpackVersion}
									<Badge variant="outline">Modpack {backup.modpackVersion}</Badge>
								{/if}
							</div>
							<p class="text-xs break-all text-muted-foreground">
								{[
									reasons[backup.reason],
									backup.mcVersion && `Minecraft ${backup.mcVersion}`,
									formatBytes(Number(backup.size)),
									backup.name
								]
									.filter(Boolean)
									.join(' · ')}
							</p>
						</div>
						<div class="flex shrink-0 items-center gap-1">
							<Button
								size="sm"
								variant="outline"
								disabled={busy}
								onclick={() => {
									safetyBackup = true;
									restoring = backup;
								}}
							>
								<RotateCcw class="mr-2 h-4 w-4" />
								Restore
							</Button>
							<Button
								size="icon"
								variant="ghost"
								aria-label="Download"
								title="Download"
								onclick={() => download(backup)}
							>
								<Download class="h-4 w-4" />
							</Button>
							<Button
								size="icon"
								variant="ghost"
								aria-label="Delete"
								title="Delete"
								disabled={busy}
								onclick={() => remove(backup)}
							>
								<Trash2 class="h-4 w-4 text-destructive" />
							</Button>
						</div>
					</li>
				{/each}
			</ul>
		{/if}
	</CardContent>
</Card>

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
				{#if server.status !== ServerStatus.STOPPED}
					The server will be stopped, so players will be disconnected, and started again afterwards.
				{/if}
			</Dialog.Description>
		</Dialog.Header>
		<div class="flex items-start gap-3">
			<Checkbox id="safety-backup" bind:checked={safetyBackup} />
			<Label for="safety-backup" class="leading-normal font-normal">
				Back up the current state first, so that you can come back to it
			</Label>
		</div>
		<Dialog.Footer>
			<Button variant="outline" onclick={() => (restoring = null)}>Cancel</Button>
			<Button onclick={restore} disabled={busy}>Restore</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
