<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { notify } from '$lib/stores/activity.svelte';
	import { SectionCard } from '$lib/components/app';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Dialog from '$lib/components/ui/dialog';
	import { ChevronLeft, FileText, Loader2, Plus, Trash2 } from '@lucide/svelte';
	import type { Server } from '$lib/proto/cubel/v1/storage_pb';
	import type { FileSetting } from '$lib/proto/cubel/v1/properties_pb';

	let { server }: { server: Server } = $props();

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

	$effect(() => {
		load(server.id);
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
			const response = await rpcClient.properties.listKeptSettings(
				{ serverId: id },
				silentCallOptions
			);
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
			files = (await rpcClient.properties.listSettingsFiles({ serverId: server.id })).files;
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
			settings = (await rpcClient.properties.listFileSettings({ serverId: server.id, file: name }))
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
			await rpcClient.properties.keepSetting({
				serverId: server.id,
				setting: { file: chosen.file, key: chosen.key, value: raw }
			});
			notify.success('Setting added to the list');
			open = false;
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		}
	}

	async function forget(setting: FileSetting) {
		try {
			await rpcClient.properties.forgetSetting({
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

<SectionCard
	title="Settings that survive updates"
	description="What you change in the settings of the mods from the Files tab is added here by itself, and put back after changing the version of the modpack."
>
	{#snippet action()}
		<Button variant="outline" size="sm" onclick={openDialog}>
			<Plus class="size-4" />
			Add a setting
		</Button>
	{/snippet}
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
									onclick={() => forget(setting)}
								>
									<Trash2 class="size-4" />
								</Button>
							</li>
						{/each}
					</ul>
				</section>
			{/each}
		</div>
	{/if}
</SectionCard>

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
				<ChevronLeft class="size-4 shrink-0" />
				{file}
			</button>
		{/if}

		{#if loading}
			<div class="flex justify-center py-8"><Loader2 class="size-6 animate-spin" /></div>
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
								<FileText class="size-4 shrink-0 text-muted-foreground" />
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
