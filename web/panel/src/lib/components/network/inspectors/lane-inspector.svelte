<script lang="ts">
	import InspectorHeader from './inspector-header.svelte';
	import { Split } from '@lucide/svelte';

	let {
		port,
		label,
		routeCount,
		onBack
	}: {
		port: number;
		label: string;
		routeCount: number;
		onBack: () => void;
	} = $props();
</script>

<div class="flex h-full min-h-0 flex-col">
	<InspectorHeader title={label} mono subtitle="Dispatch lane on port {port}" {onBack}>
		{#snippet icon()}
			<Split class="size-4 shrink-0 text-primary" />
		{/snippet}
	</InspectorHeader>

	<div class="min-h-0 flex-1 space-y-2 overflow-y-auto p-4 text-sm">
		<div class="flex items-center justify-between gap-3">
			<span class="text-muted-foreground">Port</span>
			<span class="font-mono text-xs">:{port}</span>
		</div>
		<div class="flex items-center justify-between gap-3">
			<span class="text-muted-foreground">Protocol</span>
			<span class="font-mono text-xs">{label}</span>
		</div>
		<div class="flex items-center justify-between gap-3">
			<span class="text-muted-foreground">Services</span>
			<span class="tabular text-xs">{routeCount}</span>
		</div>
		<p class="pt-2 text-xs text-muted-foreground">Matches hostnames after protocol detection</p>
	</div>
</div>
