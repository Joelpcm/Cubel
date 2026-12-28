<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import {
		Dialog,
		DialogContent,
		DialogDescription,
		DialogHeader,
		DialogTitle
	} from '$lib/components/ui/dialog';
	import { EmptyState } from '$lib/components/app';
	import { Check, Download, ExternalLink, Loader2, Package, Search } from '@lucide/svelte';
	import { rpcClient } from '$lib/api/rpc-client';
	import { notify } from '$lib/stores/activity.svelte';
	import type { FoundMod } from '$lib/proto/cubel/v1/mod_pb';
	import type { Mod, Server } from '$lib/proto/cubel/v1/storage_pb';

	interface Props {
		open: boolean;
		server: Server;
		installed: Mod[];
		// "mods" or "plugins"
		kind: string;
		onInstalled: () => Promise<void>;
	}

	let { open = $bindable(), server, installed, kind, onInstalled }: Props = $props();

	let query = $state('');
	let found = $state<FoundMod[]>([]);
	let total = $state(0);
	let page = $state(1);
	let loading = $state(false);
	let failed = $state(false);
	let installing = $state<string | null>(null);
	let done = $state<string[]>([]);
	// Only the answer to the last question counts
	let asked = 0;

	const count = new Intl.NumberFormat('en', { notation: 'compact' });

	async function search(next: number) {
		const mine = ++asked;
		loading = true;
		failed = false;
		try {
			const response = await rpcClient.mod.searchMods({
				serverId: server.id,
				query: query.trim(),
				page: next
			});
			if (mine !== asked) return;
			found = next === 1 ? response.mods : [...found, ...response.mods];
			total = response.total;
			page = next;
		} catch {
			if (mine === asked) failed = true;
		} finally {
			if (mine === asked) loading = false;
		}
	}

	$effect(() => {
		if (!open) return;
		void query;
		const wait = setTimeout(() => void search(1), 300);
		return () => clearTimeout(wait);
	});

	function isInstalled(mod: FoundMod): boolean {
		return done.includes(mod.id) || installed.some((m) => m.modId === mod.slug);
	}

	async function install(mod: FoundMod) {
		installing = mod.id;
		try {
			const response = await rpcClient.mod.installMod({ serverId: server.id, modId: mod.id });
			done = [...done, mod.id];
			const notes = [];
			if (response.dependencies.length) notes.push(`Also: ${response.dependencies.join(', ')}`);
			if (response.superseded.length) notes.push(`Disabled ${response.superseded.join(', ')}`);
			notify.success(`${mod.name} installed`, { description: notes.join('. ') || undefined });
			await onInstalled();
		} catch {
			notify.error(`Could not install ${mod.name}`);
		} finally {
			installing = null;
		}
	}
</script>

<Dialog bind:open>
	<DialogContent class="flex h-[80vh] flex-col gap-3 sm:max-w-2xl">
		<DialogHeader>
			<DialogTitle>Add {kind}</DialogTitle>
			<DialogDescription>
				From Modrinth, only those that work with Minecraft {server.mcVersion} and this server. What each
				one needs is added too.
			</DialogDescription>
		</DialogHeader>
		<div class="relative">
			<Search class="absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
			<Input bind:value={query} placeholder="Search {kind}..." class="pl-9" autofocus />
			{#if loading}
				<Loader2
					class="absolute top-1/2 right-2.5 size-4 -translate-y-1/2 animate-spin text-muted-foreground"
				/>
			{/if}
		</div>
		<div class="min-h-0 flex-1 divide-y overflow-y-auto rounded-lg border">
			{#each found as mod (mod.id)}
				<div class="flex items-center gap-3 p-3">
					{#if mod.iconUrl}
						<img
							src={mod.iconUrl}
							alt=""
							loading="lazy"
							referrerpolicy="no-referrer"
							class="size-10 shrink-0 rounded-md border bg-muted object-cover"
						/>
					{:else}
						<span class="flex size-10 shrink-0 items-center justify-center rounded-md border">
							<Package class="size-5 text-muted-foreground" />
						</span>
					{/if}
					<div class="min-w-0 flex-1">
						<div class="flex items-center gap-2">
							<span class="truncate text-sm font-medium">{mod.name}</span>
							<span class="tabular flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
								<Download class="size-3" />
								{count.format(mod.downloads)}
							</span>
						</div>
						<p class="line-clamp-2 text-xs text-muted-foreground">{mod.description}</p>
					</div>
					{#if mod.websiteUrl}
						<Button
							href={mod.websiteUrl}
							target="_blank"
							rel="noopener noreferrer"
							variant="ghost"
							size="icon"
							class="size-8"
							title="See it in Modrinth"
						>
							<ExternalLink class="size-4" />
						</Button>
					{/if}
					{#if isInstalled(mod)}
						<Button size="sm" variant="outline" disabled>
							<Check class="size-4" />
							Installed
						</Button>
					{:else}
						<Button size="sm" onclick={() => install(mod)} disabled={installing !== null}>
							{#if installing === mod.id}
								<Loader2 class="size-4 animate-spin" />
							{/if}
							Install
						</Button>
					{/if}
				</div>
			{:else}
				{#if !loading}
					<EmptyState
						icon={Package}
						title={failed ? 'Modrinth did not answer' : 'Nothing found'}
						description={failed
							? 'Try again in a while.'
							: 'Nothing with that name works with the version and loader of this server.'}
					/>
				{/if}
			{/each}
			{#if found.length > 0 && found.length < total}
				<div class="p-3 text-center">
					<Button variant="ghost" size="sm" onclick={() => search(page + 1)} disabled={loading}>
						Show more
					</Button>
				</div>
			{/if}
		</div>
	</DialogContent>
</Dialog>
