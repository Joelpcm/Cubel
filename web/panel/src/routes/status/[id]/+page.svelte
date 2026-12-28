<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { ServerAvatar } from '$lib/components/app';
	import { Button } from '$lib/components/ui/button';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { playerAddress } from '$lib/hostname';
	import { TONE_BADGE, type StatusTone } from '$lib/server-status';
	import { cn } from '$lib/utils';
	import { Check, Copy, Loader2 } from '@lucide/svelte';

	interface Status {
		name: string;
		description: string;
		state: 'online' | 'asleep' | 'starting' | 'offline';
		players: { online: number; max: number; some: string[] };
		motd: string;
		version: string;
		icon: string;
		host: string;
		port: number;
	}

	const STATES: Record<Status['state'], { label: string; tone: StatusTone }> = {
		online: { label: 'Online', tone: 'ok' },
		asleep: { label: 'Asleep, it wakes when somebody joins', tone: 'sleep' },
		starting: { label: 'Starting', tone: 'busy' },
		offline: { label: 'Offline', tone: 'idle' }
	};

	let status = $state<Status | null>(null);
	let failure = $state('');
	let copied = $state(false);

	// Without a name of its own, they join by the address of this page
	let address = $derived(
		status ? playerAddress(status.host || page.url.hostname, status.port) : ''
	);

	async function load() {
		try {
			const answer = await fetch(`/api/v1/status/${encodeURIComponent(page.params.id ?? '')}`);
			if (answer.status === 404) {
				status = null;
				failure = 'There is no server here, or its page is not public.';
				return;
			}
			if (!answer.ok) throw new Error();
			status = await answer.json();
			failure = '';
		} catch {
			// What was known is still worth showing
			if (!status) failure = 'The panel does not answer. It is tried again on its own.';
		}
	}

	onMount(() => {
		load();
		const timer = setInterval(() => {
			if (document.visibilityState === 'visible') load();
		}, 15000);
		return () => clearInterval(timer);
	});

	async function copy() {
		copied = await copyToClipboard(address);
		setTimeout(() => (copied = false), 2000);
	}
</script>

<svelte:head>
	<title>{status ? status.name : 'Server'} · Cubel</title>
</svelte:head>

<main class="flex min-h-screen items-start justify-center px-4 py-10 sm:items-center">
	{#if status}
		<div class="w-full max-w-lg overflow-hidden rounded-xl border bg-card">
			<div class="flex items-start gap-4 p-5">
				<ServerAvatar name={status.name} favicon={status.icon} size="xl" />
				<div class="min-w-0 flex-1">
					<h1 class="text-xl font-semibold break-words">{status.name}</h1>
					{#if status.description}
						<p class="mt-1 text-sm break-words text-muted-foreground">{status.description}</p>
					{/if}
					<span
						class={cn(
							'mt-3 inline-block rounded-full border px-2.5 py-0.5 text-xs font-medium',
							TONE_BADGE[STATES[status.state].tone]
						)}
					>
						{STATES[status.state].label}
					</span>
				</div>
			</div>
			<dl class="grid grid-cols-2 border-t text-sm">
				<div class="px-5 py-3">
					<dt class="text-xs text-muted-foreground">Players</dt>
					<dd class="tabular mt-0.5 font-semibold">
						{status.players.online} of {status.players.max}
					</dd>
				</div>
				<div class="border-l px-5 py-3">
					<dt class="text-xs text-muted-foreground">Minecraft</dt>
					<dd class="mt-0.5 font-semibold">{status.version || 'Unknown'}</dd>
				</div>
			</dl>
			{#if status.players.some.length > 0}
				<p class="border-t px-5 py-3 text-sm text-muted-foreground">
					{status.players.some.join(', ')}
				</p>
			{/if}
			<div class="flex items-center gap-3 border-t bg-muted/30 px-5 py-3">
				<div class="min-w-0 flex-1">
					<p class="text-xs text-muted-foreground">Address to join</p>
					<p class="truncate font-mono text-sm font-medium">{address}</p>
				</div>
				<Button variant="outline" size="sm" onclick={copy}>
					{#if copied}<Check class="size-4" />Copied{:else}<Copy class="size-4" />Copy{/if}
				</Button>
			</div>
		</div>
	{:else if failure}
		<p class="text-sm text-muted-foreground" role="alert">{failure}</p>
	{:else}
		<Loader2 class="size-6 animate-spin text-muted-foreground" />
	{/if}
</main>
