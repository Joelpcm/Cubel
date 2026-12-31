<script lang="ts">
	import InspectorHeader from './inspector-header.svelte';
	import {
		NetworkOwnerKind,
		NetworkReservationKind,
		type GetNetworkTopologyResponse
	} from '$lib/proto/cubel/v1/proxy_pb';
	import { NetworkTransport } from '$lib/proto/cubel/v1/storage_pb';
	import { Router } from '@lucide/svelte';

	let {
		topology,
		onBack
	}: {
		topology: GetNetworkTopologyResponse;
		onBack: () => void;
	} = $props();

	const STATES = {
		open: { label: 'Lets through', dot: 'bg-status-ok' },
		closed: { label: 'Does not let through', dot: 'bg-status-danger' },
		unknown: { label: 'Not checked', dot: 'bg-status-idle' }
	};

	let ports = $derived.by(() => {
		const doors = topology.reservations.filter(
			(res) =>
				res.transport === NetworkTransport.TCP &&
				(res.kind === NetworkReservationKind.SOCKET ||
					(res.kind === NetworkReservationKind.EXCLUSIVE &&
						res.ownerKind === NetworkOwnerKind.SERVER))
		);
		const all = [...new Set([...doors.map((res) => res.port), ...topology.closedPorts])];
		return all
			.sort((a, b) => a - b)
			.map((port) => ({
				port,
				state: topology.openPorts.includes(port)
					? STATES.open
					: topology.closedPorts.includes(port)
						? STATES.closed
						: STATES.unknown
			}));
	});
	let host = $derived(topology.lanIp || 'this machine');
</script>

<div class="flex h-full min-h-0 flex-col">
	<InspectorHeader title="Router" subtitle="The edge of your network" {onBack}>
		{#snippet icon()}
			<Router class="size-4 shrink-0 text-primary" />
		{/snippet}
	</InspectorHeader>

	<div class="min-h-0 flex-1 space-y-2 overflow-y-auto p-4 text-sm">
		<div class="flex items-center justify-between gap-3">
			<span class="text-muted-foreground">Gateway address</span>
			<span class="font-mono text-xs">{topology.gatewayIp || 'Not detected'}</span>
		</div>
		{#each ports as { port, state } (port)}
			<div class="flex items-center justify-between gap-3">
				<span class="font-mono text-xs">:{port}/tcp</span>
				<span class="flex items-center gap-2 text-xs">
					<span class="size-2 rounded-full {state.dot}"></span>{state.label}
				</span>
			</div>
		{/each}
		{#if topology.closedPorts.length > 0}
			<p class="pt-2 text-xs">
				In the port forwarding of your router, send
				{topology.closedPorts.map((port) => `TCP ${port}`).join(', ')} to {host}, with the same
				number.
			</p>
		{/if}
		<p class="pt-2 text-xs text-muted-foreground">
			Cubel visits your public address to see which ports answer. It can only try the proxy and the
			servers that are on, and only the TCP that Java uses, not the UDP of Bedrock. Some routers do
			not allow the visit from inside: then it stays as not checked, although it may work from
			outside.
		</p>
	</div>
</div>
