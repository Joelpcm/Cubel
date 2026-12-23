<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { toast } from 'svelte-sonner';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		Card,
		CardContent,
		CardDescription,
		CardHeader,
		CardTitle
	} from '$lib/components/ui/card';
	import { ChevronLeft, FileText, Loader2, Plus, Trash2 } from '@lucide/svelte';
	import type { Server } from '$lib/proto/cubel/v1/common_pb';
	import type { FileSetting } from '$lib/proto/cubel/v1/file_pb';

	let { server, active, busy }: { server: Server; active?: boolean; busy: boolean } = $props();

	const SHOWN = 100;

	let kept = $state<FileSetting[]>([]);
	let open = $state(false);
	let loading = $state(false);
	let search = $state('');
	let files = $state<string[]>([]);
	let file = $state('');
	let settings = $state<FileSetting[]>([]);
	let chosen = $state<FileSetting | null>(null);
	let value = $state('');

	let groups = $derived(
		[...new Set(kept.map((s) => s.file))].map((name) => ({
			name,
			settings: kept.filter((s) => s.file === name)
		}))
	);
	let words = $derived(search.toLowerCase().split(/\s+/).filter(Boolean));
	let foundFiles = $derived(files.filter((f) => matches(f)));
	let foundSettings = $derived(settings.filter((s) => matches(`${s.key} ${s.value}`)));

	// Editing a file in Files adds to the list: read it again when coming back
	$effect(() => {
		if (active && !busy) load(server.id);
	});

	function matches(text: string): boolean {
		const lower = text.toLowerCase();
		return words.every((word) => lower.includes(word));
	}

	// Text is stored quoted
	function readable(raw: string): string {
		if (raw.length < 2 || !raw.startsWith('"') || !raw.endsWith('"')) return raw;
		try {
			return JSON.parse(raw);
		} catch {
			return raw.slice(1, -1);
		}
	}

	async function load(id: string) {
		try {
			const response = await rpcClient.file.listKeptSettings({ serverId: id }, silentCallOptions);
			if (id === server.id) kept = response.settings;
		} catch {
			kept = [];
		}
	}

	async function openDialog() {
		open = true;
		chooseFile('');
		loading = true;
		try {
			files = (await rpcClient.file.listSettingsFiles({ serverId: server.id })).files;
		} catch {
			open = false;
		} finally {
			loading = false;
		}
	}

	async function chooseFile(name: string) {
		file = name;
		search = '';
		settings = [];
		chosen = null;
		if (!name) return;
		loading = true;
		try {
			settings = (await rpcClient.file.listFileSettings({ serverId: server.id, file: name }))
				.settings;
		} catch {
			file = '';
		} finally {
			loading = false;
		}
	}

	async function keep() {
		if (!chosen) return;
		// Keep the type of the setting: text goes quoted
		const raw = chosen.value.startsWith('"') ? JSON.stringify(value) : value.trim();
		try {
			await rpcClient.file.keepSetting({
				serverId: server.id,
				setting: { file: chosen.file, key: chosen.key, value: raw }
			});
			toast.success('Setting added to the list');
			open = false;
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		}
	}

	async function forget(setting: FileSetting) {
		try {
			await rpcClient.file.forgetSetting({
				serverId: server.id,
				file: setting.file,
				key: setting.key
			});
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		}
	}
</script>

<Card class="mt-4 border-border/50 shadow-sm">
	<CardHeader class="flex flex-col gap-4 pb-4 sm:flex-row sm:items-start sm:justify-between">
		<div class="space-y-1.5">
			<CardTitle class="text-xl">Settings that survive updates</CardTitle>
			<CardDescription>
				What you change in the settings of the mods from the Files tab is added here by itself, and
				put back after changing the version of the modpack.
			</CardDescription>
		</div>
		<Button variant="outline" onclick={openDialog} disabled={busy} class="shrink-0">
			<Plus class="mr-2 h-4 w-4" />
			Add a setting
		</Button>
	</CardHeader>
	<CardContent>
		{#if kept.length === 0}
			<p class="text-sm text-muted-foreground">You have not changed any settings yet.</p>
		{:else}
			<div class="space-y-4">
				{#each groups as group (group.name)}
					<section>
						<h4 class="mb-1 font-mono text-xs break-all text-muted-foreground">{group.name}</h4>
						<ul class="divide-y divide-border/50">
							{#each group.settings as setting (setting.key)}
								<li class="flex items-center justify-between gap-3 py-1.5 text-sm">
									<span class="min-w-0 break-all">
										<span class="font-medium">{setting.key}</span>
										<span class="text-muted-foreground">= {readable(setting.value)}</span>
									</span>
									<Button
										size="icon"
										variant="ghost"
										aria-label="Stop keeping {setting.key}"
										title="Stop keeping"
										disabled={busy}
										onclick={() => forget(setting)}
									>
										<Trash2 class="h-4 w-4" />
									</Button>
								</li>
							{/each}
						</ul>
					</section>
				{/each}
			</div>
		{/if}
	</CardContent>
</Card>

<Dialog.Root bind:open>
	<Dialog.Content class="sm:max-w-xl">
		<Dialog.Header>
			<Dialog.Title>Add a setting</Dialog.Title>
			<Dialog.Description>
				{#if chosen}
					This value is put in the file after each change of version. The file does not change now.
				{:else if file}
					Choose the setting to keep.
				{:else}
					Choose the file where the setting is.
				{/if}
			</Dialog.Description>
		</Dialog.Header>

		{#if file}
			<button
				type="button"
				class="flex items-center gap-1 text-left font-mono text-xs break-all text-muted-foreground hover:text-foreground"
				onclick={() => (chosen ? (chosen = null) : chooseFile(''))}
			>
				<ChevronLeft class="h-4 w-4 shrink-0" />
				{file}
			</button>
		{/if}

		{#if loading}
			<div class="flex justify-center py-8"><Loader2 class="h-6 w-6 animate-spin" /></div>
		{:else if chosen}
			<div class="space-y-2">
				<Label for="kept-value" class="break-all">{chosen.key}</Label>
				{#if chosen.value === 'true' || chosen.value === 'false'}
					<div id="kept-value" class="flex gap-2">
						{#each ['true', 'false'] as option (option)}
							<Button
								variant={value === option ? 'default' : 'outline'}
								onclick={() => (value = option)}>{option}</Button
							>
						{/each}
					</div>
				{:else}
					<Input id="kept-value" bind:value />
				{/if}
			</div>
			<Dialog.Footer>
				<Button onclick={keep}>Keep this value</Button>
			</Dialog.Footer>
		{:else}
			<Input bind:value={search} placeholder="Search" aria-label="Search" />
			<ul class="max-h-80 overflow-y-auto rounded-md border border-border/50">
				{#if file}
					{#each foundSettings.slice(0, SHOWN) as setting (setting.key)}
						<li>
							<button
								type="button"
								class="w-full px-3 py-2 text-left text-sm break-all hover:bg-muted"
								onclick={() => {
									chosen = setting;
									value = readable(setting.value);
								}}
							>
								{setting.key}
								<span class="text-muted-foreground">= {readable(setting.value)}</span>
							</button>
						</li>
					{/each}
				{:else}
					{#each foundFiles.slice(0, SHOWN) as name (name)}
						<li>
							<button
								type="button"
								class="flex w-full items-center gap-2 px-3 py-2 text-left text-sm break-all hover:bg-muted"
								onclick={() => chooseFile(name)}
							>
								<FileText class="h-4 w-4 shrink-0 text-muted-foreground" />
								{name}
							</button>
						</li>
					{/each}
				{/if}
				{#if (file ? foundSettings : foundFiles).length === 0}
					<li class="px-3 py-6 text-center text-sm text-muted-foreground">Nothing found</li>
				{:else if (file ? foundSettings : foundFiles).length > SHOWN}
					<li class="px-3 py-2 text-xs text-muted-foreground">
						There are more: search to see them
					</li>
				{/if}
			</ul>
		{/if}
	</Dialog.Content>
</Dialog.Root>
