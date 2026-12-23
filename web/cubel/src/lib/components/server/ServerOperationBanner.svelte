<script lang="ts">
	import { onMount } from 'svelte';
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { toast } from 'svelte-sonner';
	import { Button } from '$lib/components/ui/button';
	import { AlertCircle, Loader2, X } from '@lucide/svelte';
	import type { Server } from '$lib/proto/cubel/v1/common_pb';
	import type { ServerOperation } from '$lib/proto/cubel/v1/server_pb';

	let {
		server,
		operation = $bindable(),
		onFinished
	}: { server: Server; operation?: ServerOperation; onFinished?: () => void } = $props();

	const titles: Record<string, string> = {
		backup: 'Backup',
		restore: 'Restore',
		'modpack-update': 'Modpack change',
		'modpack-repair': 'Modpack repair'
	};

	let dismissed = $state('');
	let undoing = $state(false);
	let title = $derived(operation ? (titles[operation.kind] ?? 'Operation') : '');
	// The server may be half updated: offer the way back
	let canUndo = $derived(
		!!operation &&
			!operation.running &&
			!!operation.error &&
			!!operation.backupName &&
			operation.kind !== 'backup'
	);

	onMount(() => {
		refresh();
		const interval = setInterval(refresh, 2000);
		return () => clearInterval(interval);
	});

	async function refresh() {
		try {
			const response = await rpcClient.server.getServerOperation(
				{ id: server.id },
				silentCallOptions
			);
			const previous = operation;
			operation = response.operation;
			if (previous?.running && operation?.id === previous.id && !operation.running) {
				if (!operation.error) toast.success(`${title} finished`);
				onFinished?.();
			}
		} catch {
			// Try again on the next tick
		}
	}

	async function undo() {
		if (!operation) return;
		if (!confirm('Put the server back as it was before this operation?')) return;
		undoing = true;
		try {
			const response = await rpcClient.backup.restoreBackup({
				serverId: server.id,
				name: operation.backupName,
				skipSafetyBackup: true
			});
			operation = response.operation;
		} catch {
			// The error is already shown by the API client
		} finally {
			undoing = false;
		}
	}
</script>

{#if operation?.running}
	<div
		class="mb-4 flex shrink-0 items-center gap-3 rounded-lg border border-primary/30 bg-primary/5 p-3 text-sm"
		role="status"
	>
		<Loader2 class="h-4 w-4 shrink-0 animate-spin text-primary" />
		<div class="min-w-0">
			<span class="font-medium">{title} in progress</span>
			<span class="text-muted-foreground">{operation.stage || 'Starting'}</span>
		</div>
	</div>
{:else if operation?.error && operation.id !== dismissed}
	<div
		class="mb-4 flex shrink-0 flex-col gap-3 rounded-lg border border-destructive/40 bg-destructive/5 p-3 text-sm sm:flex-row sm:items-center"
		role="alert"
	>
		<AlertCircle class="hidden h-4 w-4 shrink-0 text-destructive sm:block" />
		<div class="min-w-0 flex-1 break-words">
			<span class="font-medium">{title} failed:</span>
			{operation.error}
		</div>
		<div class="flex shrink-0 items-center gap-2">
			{#if canUndo}
				<Button size="sm" variant="outline" onclick={undo} disabled={undoing}>
					Restore the previous state
				</Button>
			{/if}
			<Button
				size="icon"
				variant="ghost"
				aria-label="Dismiss"
				onclick={() => (dismissed = operation?.id ?? '')}
			>
				<X class="h-4 w-4" />
			</Button>
		</div>
	</div>
{:else if operation?.notes && operation.id !== dismissed}
	<div
		class="mb-4 flex shrink-0 items-center gap-3 rounded-lg border border-border bg-muted/40 p-3 text-sm"
		role="status"
	>
		<div class="min-w-0 flex-1 break-words">
			<span class="font-medium">{title} finished.</span>
			{operation.notes}
		</div>
		<Button
			size="icon"
			variant="ghost"
			aria-label="Dismiss"
			onclick={() => (dismissed = operation?.id ?? '')}
		>
			<X class="h-4 w-4" />
		</Button>
	</div>
{/if}
