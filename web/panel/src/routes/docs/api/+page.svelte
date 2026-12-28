<script lang="ts">
	import { mode } from 'mode-watcher';
	import { Loader2 } from '@lucide/svelte';
	import { PageHeader } from '$lib/components/app';

	let loading = $state(true);
	const theme = $derived(mode.current === 'light' ? 'light' : 'dark');
</script>

<svelte:head>
	<title>API reference · Cubel</title>
</svelte:head>

<div class="flex min-h-0 w-full flex-1 flex-col">
	<div class="shrink-0 border-b bg-card/40">
		<div class="mx-auto w-full px-4 pt-5 sm:px-6">
			<PageHeader
				title="API reference"
				description="Everything the panel does can also be done from a program of yours"
				class="pb-4"
			/>
		</div>
	</div>

	<div class="relative min-h-0 flex-1">
		{#if loading}
			<div class="absolute inset-0 z-10 flex items-center justify-center bg-background">
				<Loader2 class="size-6 animate-spin text-muted-foreground" />
			</div>
		{/if}
		{#key theme}
			<iframe
				title="API reference"
				class="h-full w-full border-0"
				src="/api-reference.html?theme={theme}"
				onload={() => (loading = false)}
			></iframe>
		{/key}
	</div>
</div>
