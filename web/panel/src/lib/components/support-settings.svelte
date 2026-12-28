<script lang="ts">
	import { onMount } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { Alert, AlertDescription } from '$lib/components/ui/alert';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import {
		Download,
		CheckCircle2,
		Loader2,
		FileArchive,
		ScrollText,
		Stethoscope,
		ChevronDown,
		ChevronUp
	} from '@lucide/svelte';
	import { notify } from '$lib/stores/activity.svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { ConnectError, Code } from '@connectrpc/connect';
	import { rpcClient, rpcErrorMessage, silentCallOptions } from '$lib/api/rpc-client';
	import { serversStore } from '$lib/stores/servers';
	import DiagnosticsPanel from '$lib/components/diagnostics-panel.svelte';
	import type { Server as ServerType } from '$lib/proto/cubel/v1/storage_pb';
	import {
		SupportBundleState,
		type DiagnosticReport,
		type GetSupportBundleResponse
	} from '$lib/proto/cubel/v1/support_pb';

	let generating = $state(false);
	// Pass generated diagnostic report to diagnostics panel
	let diagReport = $state<DiagnosticReport | null>(null);
	let bundlePath = $state<string | null>(null);
	let servers = $state<ServerType[]>([]);
	let selectedServerIds = new SvelteSet<string>();
	let serverSectionExpanded = $state(false);
	let loadingServers = $state(true);

	const BUNDLE_CONTENTS = [
		{ icon: ScrollText, label: 'Log of the panel, and the last one of each server' },
		{ icon: FileArchive, label: 'Last crash and settings of each server' },
		{ icon: Stethoscope, label: 'Results of the diagnostics' }
	];

	onMount(async () => {
		try {
			servers = await serversStore.fetchServers(true);
		} catch (error) {
			console.error('Failed to load servers:', error);
		} finally {
			loadingServers = false;
		}
	});

	function toggleServer(serverId: string) {
		if (selectedServerIds.has(serverId)) {
			selectedServerIds.delete(serverId);
		} else {
			selectedServerIds.add(serverId);
		}
	}

	function selectAllServers() {
		selectedServerIds.clear();
		for (const s of servers) {
			selectedServerIds.add(s.id);
		}
	}

	function clearServerSelection() {
		selectedServerIds.clear();
	}

	// Poll bundle job until completion or failure
	async function waitForBundle(bundleId: string): Promise<GetSupportBundleResponse> {
		let failures = 0;
		for (;;) {
			try {
				const res = await rpcClient.support.getSupportBundle({ bundleId }, silentCallOptions);
				failures = 0;
				if (res.state !== SupportBundleState.RUNNING) return res;
			} catch (error) {
				if (error instanceof ConnectError && error.code === Code.NotFound) throw error;
				// Tolerate up to 5 transient poll failures
				if (++failures >= 5) throw error;
			}
			await new Promise((resolve) => setTimeout(resolve, 2000));
		}
	}

	async function generateBundle() {
		generating = true;
		bundlePath = null;
		try {
			const { bundleId } = await rpcClient.support.generateSupportBundle(
				{ serverIds: Array.from(selectedServerIds) },
				silentCallOptions
			);
			const result = await waitForBundle(bundleId);
			if (result.diagnostics) diagReport = result.diagnostics;
			if (result.state === SupportBundleState.FAILED) {
				notify.error('Failed to generate support bundle', { description: result.message });
				return;
			}
			bundlePath = bundleId;
			notify.success('Support bundle ready', {
				description: 'Click download to save the archive.'
			});
		} catch (error) {
			notify.error('Failed to generate support bundle', {
				description: rpcErrorMessage(error, 'Unknown error occurred')
			});
		} finally {
			generating = false;
		}
	}

	async function downloadBundle() {
		if (!bundlePath) return;

		try {
			const response = await rpcClient.support.downloadSupportBundle(
				{ bundleId: bundlePath },
				silentCallOptions
			);
			// Trigger browser download via session endpoint
			const a = document.createElement('a');
			a.href = `/api/v1/download/${response.sessionId}`;
			a.download = response.filename;
			a.click();
			bundlePath = null;
			notify.success('Support bundle download started');
		} catch (error) {
			const message = rpcErrorMessage(error, 'Unknown error occurred');
			notify.error('Failed to download support bundle', {
				description: message
			});
		}
	}
</script>

<div class="space-y-4">
	<section class="overflow-hidden rounded-xl border bg-card">
		<header class="border-b bg-muted/30 px-4 py-3">
			<h3 class="text-sm font-semibold">Support bundle</h3>
			<p class="mt-0.5 text-xs text-muted-foreground">
				One file with what somebody needs to help you. It stays here: you download it and decide who
				gets it
			</p>
		</header>

		<div
			class="flex flex-wrap items-center gap-x-5 gap-y-1.5 border-b px-4 py-2.5 text-xs text-muted-foreground"
		>
			{#each BUNDLE_CONTENTS as item (item.label)}
				{@const Icon = item.icon}
				<span class="inline-flex items-center gap-1.5">
					<Icon class="size-3.5" />
					{item.label}
				</span>
			{/each}
		</div>

		<div class="border-b">
			<button
				type="button"
				class="flex w-full cursor-pointer items-center justify-between gap-3 px-4 py-3 text-left transition-colors hover:bg-accent/30"
				onclick={() => (serverSectionExpanded = !serverSectionExpanded)}
			>
				<div class="min-w-0">
					<p class="text-sm font-medium">Servers</p>
					<p class="mt-0.5 text-xs text-muted-foreground">
						{#if selectedServerIds.size === 0}
							All servers included
						{:else}
							{selectedServerIds.size} of {servers.length} selected
						{/if}
					</p>
				</div>
				{#if serverSectionExpanded}
					<ChevronUp class="size-4 shrink-0 text-muted-foreground" />
				{:else}
					<ChevronDown class="size-4 shrink-0 text-muted-foreground" />
				{/if}
			</button>

			{#if serverSectionExpanded}
				<div class="border-t bg-muted/10 px-4 py-4">
					{#if loadingServers}
						<div class="flex items-center justify-center py-4">
							<Loader2 class="size-5 animate-spin text-muted-foreground" />
							<span class="ml-2 text-sm text-muted-foreground">Loading servers...</span>
						</div>
					{:else if servers.length === 0}
						<p class="py-4 text-center text-sm text-muted-foreground">
							No servers found. The log of the panel is still included.
						</p>
					{:else}
						<div class="space-y-3">
							<div class="flex items-center justify-between gap-3">
								<p class="text-xs text-muted-foreground">Pick servers to include only theirs</p>
								<div class="flex gap-2">
									<Button variant="ghost" size="sm" class="h-7 text-xs" onclick={selectAllServers}>
										Select all
									</Button>
									<Button
										variant="ghost"
										size="sm"
										class="h-7 text-xs"
										onclick={clearServerSelection}
										disabled={selectedServerIds.size === 0}
									>
										Clear
									</Button>
								</div>
							</div>
							<div class="grid grid-cols-1 gap-2 sm:grid-cols-2 md:grid-cols-3">
								{#each servers as server (server.id)}
									<button
										type="button"
										class="flex cursor-pointer items-center gap-3 rounded-lg border p-3 text-left transition-colors hover:bg-muted/50 {selectedServerIds.has(
											server.id
										)
											? 'border-primary/50 bg-primary/5'
											: ''}"
										onclick={() => toggleServer(server.id)}
									>
										<Checkbox
											checked={selectedServerIds.has(server.id)}
											class="pointer-events-none"
										/>
										<div class="min-w-0 flex-1">
											<p class="truncate text-sm font-medium">{server.name}</p>
											<p class="truncate text-xs text-muted-foreground">
												{server.mcVersion || 'Unknown version'}
											</p>
										</div>
									</button>
								{/each}
							</div>
						</div>
					{/if}
				</div>
			{/if}
		</div>

		<div class="flex flex-wrap items-center justify-between gap-3 bg-muted/20 px-4 py-3">
			<p class="text-xs text-muted-foreground">
				Passwords are left out, but the logs have the names of the players, their addresses and the
				chat. Read it before you share it
			</p>
			<div class="flex flex-wrap gap-2">
				<Button onclick={generateBundle} disabled={generating} variant="outline" size="sm">
					{#if generating}
						<Loader2 class="size-4 animate-spin" />
						Generating...
					{:else}
						<Download class="size-4" />
						Generate
					{/if}
				</Button>
			</div>
		</div>
	</section>

	{#if bundlePath}
		<Alert class="border-status-ok/30 bg-status-ok/5">
			<CheckCircle2 class="size-4 text-status-ok" />
			<div class="flex items-center justify-between gap-3">
				<div>
					<AlertDescription class="font-medium text-foreground">
						Support bundle ready for download
					</AlertDescription>
					<AlertDescription class="mt-1 text-xs text-muted-foreground">
						The archive is deleted from the panel once downloaded
					</AlertDescription>
				</div>
				<Button onclick={downloadBundle} size="sm" variant="outline" class="shrink-0">
					<Download class="size-4" />
					Download now
				</Button>
			</div>
		</Alert>
	{/if}

	<DiagnosticsPanel bind:report={diagReport} />
</div>
