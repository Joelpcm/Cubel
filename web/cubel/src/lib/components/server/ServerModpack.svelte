<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { toast } from 'svelte-sonner';
	import { timestampDate } from '@bufbuild/protobuf/wkt';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Label } from '$lib/components/ui/label';
	import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select';
	import {
		Card,
		CardContent,
		CardDescription,
		CardHeader,
		CardTitle
	} from '$lib/components/ui/card';
	import { ExternalLink, Loader2 } from '@lucide/svelte';
	import KeptSettings from './KeptSettings.svelte';
	import { ServerStatus, type Server } from '$lib/proto/cubel/v1/common_pb';
	import type {
		GetServerModpackResponse,
		ModpackVersionOption,
		ServerOperation
	} from '$lib/proto/cubel/v1/server_pb';

	let {
		server,
		active,
		operation = $bindable()
	}: { server: Server; active?: boolean; operation?: ServerOperation } = $props();

	const FOLLOW_LATEST = 'latest';

	let pack = $state<GetServerModpackResponse | null>(null);
	let loading = $state(true);
	let choice = $state('');
	let makeBackup = $state(true);
	let submitting = $state(false);

	let busy = $derived(!!operation?.running || submitting);
	let installed = $derived(find(pack?.installedVersionId));
	let selected = $derived(find(pack?.selectedVersionId));
	let latest = $derived(find(pack?.latestVersionId));
	let current = $derived(pack?.followsLatest ? FOLLOW_LATEST : (pack?.selectedVersionId ?? ''));
	let target = $derived(choice === FOLLOW_LATEST ? latest : find(choice));
	let isOlder = $derived(
		!!target?.date &&
			!!installed?.date &&
			timestampDate(target.date) < timestampDate(installed.date)
	);
	let newMinecraft = $derived(
		target && target.gameVersions.length > 0 && !target.gameVersions.includes(server.mcVersion)
			? target.gameVersions.join(', ')
			: ''
	);
	// Selected but not in the files yet: the server has to start to install it
	let pending = $derived(
		!!pack?.canUpdate && !pack.followsLatest && !!selected && installed?.id !== selected.id
	);

	// Also reload when an operation ends
	$effect(() => {
		void operation?.running;
		if (active) load(server.id);
	});

	function find(id: string | undefined): ModpackVersionOption | undefined {
		return id ? pack?.versions.find((v) => v.id === id) : undefined;
	}

	function label(version: ModpackVersionOption): string {
		return version.versionNumber || version.name;
	}

	async function load(id: string) {
		try {
			const response = await rpcClient.server.getServerModpack({ id }, silentCallOptions);
			if (id !== server.id) return;
			pack = response;
			choice = response.followsLatest
				? FOLLOW_LATEST
				: response.updateAvailable
					? response.latestVersionId
					: response.selectedVersionId;
		} catch (error) {
			toast.error(error instanceof Error ? error.message : 'Failed to load the modpack');
		} finally {
			loading = false;
		}
	}

	async function change() {
		if (
			isOlder &&
			!confirm(
				'Worlds do not always survive going back to an older version. If you have a backup from that version, restoring it is safer. Continue?'
			)
		)
			return;
		submitting = true;
		try {
			const response = await rpcClient.server.updateServerModpack({
				id: server.id,
				versionId: choice === FOLLOW_LATEST ? '' : choice,
				followLatest: choice === FOLLOW_LATEST,
				skipBackup: !makeBackup
			});
			operation = response.operation;
		} catch {
			// The error is already shown by the API client
		} finally {
			submitting = false;
		}
	}
</script>

<Card class="border-border/50 shadow-sm">
	<CardHeader class="pb-4">
		<div class="flex items-center gap-4">
			{#if pack?.logoUrl}
				<img src={pack.logoUrl} alt="" class="h-12 w-12 shrink-0 rounded-lg" />
			{/if}
			<div class="min-w-0 space-y-1.5">
				<CardTitle class="flex flex-wrap items-center gap-2 text-xl">
					{pack?.name || 'Modpack'}
					{#if pack?.websiteUrl}
						<!-- eslint-disable svelte/no-navigation-without-resolve -- external site -->
						<a
							href={pack.websiteUrl}
							target="_blank"
							rel="external noopener noreferrer"
							aria-label="Open the page of the modpack"
							class="text-muted-foreground hover:text-foreground"
						>
							<ExternalLink class="h-4 w-4" />
						</a>
						<!-- eslint-enable svelte/no-navigation-without-resolve -->
					{/if}
				</CardTitle>
				<CardDescription>
					Everyone needs the same version of the modpack as the server to join.
				</CardDescription>
			</div>
		</div>
	</CardHeader>
	<CardContent class="space-y-6">
		{#if loading}
			<div class="flex justify-center py-8">
				<Loader2 class="h-6 w-6 animate-spin text-muted-foreground" />
			</div>
		{:else if !pack?.hasModpack}
			<p class="text-sm text-muted-foreground">This server does not use a modpack.</p>
		{:else}
			<dl class="grid gap-4 sm:grid-cols-2">
				<div>
					<dt class="text-xs text-muted-foreground">Installed</dt>
					<dd class="font-medium">
						{installed
							? label(installed)
							: pack.installedVersionId || 'Nothing yet: start the server to install it'}
					</dd>
					{#if pending && selected && installed}
						<dd class="text-xs text-muted-foreground">
							{label(selected)} will be installed the next time the server starts
						</dd>
					{/if}
				</div>
				{#if latest}
					<div>
						<dt class="text-xs text-muted-foreground">Newest for Minecraft {server.mcVersion}</dt>
						<dd class="flex flex-wrap items-center gap-2 font-medium">
							{label(latest)}
							{#if pack.updateAvailable}
								<Badge>Update available</Badge>
							{:else}
								<Badge variant="secondary">Up to date</Badge>
							{/if}
						</dd>
					</div>
				{/if}
			</dl>

			{#if pack.canUpdate}
				<div class="space-y-4 border-t border-border/50 pt-6">
					<div class="space-y-2">
						<Label for="modpack-target">Version for this server</Label>
						<Select type="single" bind:value={choice} disabled={busy}>
							<SelectTrigger id="modpack-target" class="w-full max-w-md">
								{choice === FOLLOW_LATEST
									? 'Always the newest'
									: target
										? label(target)
										: 'Choose a version'}
							</SelectTrigger>
							<SelectContent class="max-h-80">
								<SelectItem value={FOLLOW_LATEST}>Always the newest</SelectItem>
								{#each pack.versions as version (version.id)}
									<SelectItem value={version.id}>
										{label(version)}
										<span class="ml-2 text-xs text-muted-foreground">
											{[
												version.gameVersions.length === 1 && version.gameVersions[0],
												version.date && timestampDate(version.date).toLocaleDateString(),
												version.releaseType !== 'release' && version.releaseType,
												version.id === pack.installedVersionId && 'installed'
											]
												.filter(Boolean)
												.join(' · ')}
										</span>
									</SelectItem>
								{/each}
							</SelectContent>
						</Select>
						{#if choice === FOLLOW_LATEST}
							<p class="text-sm text-muted-foreground">
								The server updates itself every time it starts, without making a backup or putting
								back the settings you changed. Players who have not updated will not be able to
								join.
							</p>
						{/if}
					</div>

					{#if newMinecraft}
						<p class="text-sm font-medium">
							This version changes Minecraft from {server.mcVersion} to {newMinecraft}. The world is
							converted when the server starts, and that can only be undone by restoring the backup.
						</p>
					{/if}

					<div class="flex items-start gap-3">
						<Checkbox id="modpack-backup" bind:checked={makeBackup} disabled={busy} />
						<Label for="modpack-backup" class="leading-normal font-normal">
							Back up the whole server first, so that you can go back
						</Label>
					</div>

					<p class="text-sm text-muted-foreground">
						The new version replaces the settings of the mods, except the ones in the list below.
						{#if server.status !== ServerStatus.STOPPED}
							The server will restart, so players will be disconnected.
						{/if}
					</p>

					<Button onclick={change} disabled={busy || !choice || choice === current}>
						{#if busy}
							<Loader2 class="mr-2 h-4 w-4 animate-spin" />
						{/if}
						{choice === FOLLOW_LATEST || !target
							? 'Save'
							: isOlder
								? `Go back to ${label(target)}`
								: `Update to ${label(target)}`}
					</Button>
				</div>
			{:else if pack.unavailableReason}
				<p class="border-t border-border/50 pt-6 text-sm text-muted-foreground">
					Cubel cannot change the version: {pack.unavailableReason}.
				</p>
			{/if}
		{/if}
	</CardContent>
</Card>

{#if pack?.hasModpack}
	<KeptSettings {server} {active} busy={!!operation?.running} />
{/if}
