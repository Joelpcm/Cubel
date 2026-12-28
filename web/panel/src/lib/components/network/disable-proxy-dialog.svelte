<script lang="ts">
	import { rpcClient, rpcErrorMessage } from '$lib/api/rpc-client';
	import { ConfirmDialog } from '$lib/components/app';
	import { notify } from '$lib/stores/activity.svelte';

	let {
		open = $bindable(false),
		hostnames,
		catchAll,
		onDisabled
	}: {
		open?: boolean;
		// Kept as they are, for when it is turned on again
		hostnames: string[];
		catchAll: boolean;
		onDisabled: () => Promise<void>;
	} = $props();

	async function disable() {
		try {
			await rpcClient.proxy.updateProxyConfig({ enabled: false, hostnames, catchAll });
			notify.success('Proxy off, each server answers on its own port');
			await onDisabled();
		} catch (error: unknown) {
			notify.error(rpcErrorMessage(error, 'Failed to turn the proxy off'));
		}
	}
</script>

<ConfirmDialog
	bind:open
	title="Turn off addresses by name?"
	description="Addresses by name stop working, and with them waking servers when somebody joins. Each server and page is then reached by its own port, once it is restarted. The names are kept for when you turn it on again."
	confirmLabel="Turn off"
	destructive
	onConfirm={disable}
/>
