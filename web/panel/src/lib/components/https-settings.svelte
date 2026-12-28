<script lang="ts">
	import { onMount } from 'svelte';
	import { Download, ShieldCheck, ShieldAlert } from '@lucide/svelte';
	import { Button } from '$lib/components/ui/button';
	import { CopyButton } from '$lib/components/app';
	import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select';
	import { Skeleton } from '$lib/components/ui/skeleton';

	interface Connection {
		mode: 'made' | 'given' | 'off';
		fingerprint: string;
		problem: boolean;
		proxied: boolean;
	}

	// What to do in each kind of device once the file is in it
	const DEVICES = {
		windows: {
			label: 'Windows',
			steps: [
				'Open the file and press Install Certificate.',
				'Choose Current User, and then Place all certificates in the following store.',
				'Press Browse, choose Trusted Root Certification Authorities and finish.',
				'Close the browser and open it again.'
			]
		},
		mac: {
			label: 'Mac',
			steps: [
				'Open the file: Keychain Access asks where to keep it. Choose login.',
				'Look for Cubel in the list and open it.',
				'In Trust, choose Always Trust.'
			]
		},
		ios: {
			label: 'iPhone or iPad',
			steps: [
				'Download it with Safari, and allow the profile.',
				'In Settings, open Profile Downloaded and install it.',
				'In Settings → General → About → Certificate Trust Settings, turn Cubel on.'
			]
		},
		android: {
			label: 'Android',
			steps: [
				'In Settings, look for CA certificate. It is usually in Security → Encryption and credentials → Install a certificate.',
				'Accept the warning and choose the file that you downloaded.'
			]
		},
		linux: {
			label: 'Linux',
			steps: [
				'In Chrome, open chrome://certificate-manager, and in Custom → Installed by you import it as a trusted certificate.',
				'For the whole system in Debian or Ubuntu, copy it to /usr/local/share/ca-certificates and run sudo update-ca-certificates.'
			]
		},
		firefox: {
			label: 'Firefox, in any computer',
			steps: [
				'In Settings → Privacy & Security, press View Certificates.',
				'In Authorities press Import, choose the file and mark Trust this CA to identify websites.'
			]
		}
	};
	type Device = keyof typeof DEVICES;

	function thisDevice(): Device {
		const agent = navigator.userAgent;
		if (/iPhone|iPad/.test(agent)) return 'ios';
		if (/Android/.test(agent)) return 'android';
		if (/Firefox/.test(agent)) return 'firefox';
		if (/Mac/.test(agent)) return 'mac';
		if (/Windows/.test(agent)) return 'windows';
		return 'linux';
	}

	let connection = $state.raw<Connection | null>(null);
	let failure = $state(false);
	let device = $state<Device>(thisDevice());
	let safe = $derived(location.protocol === 'https:');

	let says = $derived.by(() => {
		if (!connection) return '';
		if (connection.proxied) {
			return safe
				? 'The program in front of Cubel takes care of HTTPS, with its own certificate.'
				: 'There is a program in front of Cubel that does not use HTTPS. Turn it on there.';
		}
		if (connection.mode === 'off') {
			return 'It was turned off with CUBEL_SERVER_HTTPS. Passwords go through the network as they are written.';
		}
		if (connection.mode === 'given') return 'It uses the certificate that you gave to Cubel.';
		return 'It uses a certificate that Cubel made. Browsers do not know it, so each one warns the first time.';
	});
	let good = $derived(safe && !connection?.problem);

	async function load() {
		failure = false;
		try {
			const answer = await fetch('/api/v1/tls');
			if (!answer.ok) throw new Error(answer.statusText);
			connection = await answer.json();
		} catch {
			failure = true;
		}
	}
	onMount(load);
</script>

{#if !connection}
	{#if failure}
		<div class="rounded-xl border bg-card p-6 text-center">
			<p class="text-sm text-status-danger" role="alert">The panel does not answer</p>
			<Button variant="outline" size="sm" class="mt-3" onclick={load}>Retry</Button>
		</div>
	{:else}
		<Skeleton class="h-72 rounded-xl" />
	{/if}
{:else}
	<div class="space-y-4">
		<section class="flex items-start gap-3 rounded-xl border bg-card p-4">
			{#if good}
				<ShieldCheck class="text-status-ok size-5 shrink-0" />
			{:else}
				<ShieldAlert class="text-status-warn size-5 shrink-0" />
			{/if}
			<div class="min-w-0 text-sm">
				<h3 class="font-semibold">
					{safe ? 'This connection is encrypted' : 'This connection is not encrypted'}
				</h3>
				<p class="mt-0.5 text-muted-foreground">{says}</p>
				{#if connection.problem}
					<p class="mt-2 text-status-danger" role="alert">
						The files own.crt and own.key cannot be used. The log says why.
					</p>
				{/if}
			</div>
		</section>

		{#if connection.mode === 'made' && !connection.proxied}
			<section class="overflow-hidden rounded-xl border bg-card">
				<header
					class="flex flex-wrap items-center justify-between gap-3 border-b bg-muted/30 px-4 py-3"
				>
					<div class="min-w-0">
						<h3 class="text-sm font-semibold">Remove the warning</h3>
						<p class="mt-0.5 text-xs text-muted-foreground">
							Install this file once in each device of yours. It is only good for addresses at home,
							never for other pages
						</p>
					</div>
					<Button size="sm" href="/ca.crt" download="cubel-ca.crt">
						<Download class="size-4" />
						Download the certificate
					</Button>
				</header>
				<div class="space-y-3 p-4">
					<Select
						type="single"
						value={device}
						onValueChange={(value: string | undefined) => value && (device = value as Device)}
					>
						<SelectTrigger class="w-full sm:w-72" aria-label="Device">
							{DEVICES[device].label}
						</SelectTrigger>
						<SelectContent>
							{#each Object.entries(DEVICES) as [key, { label }] (key)}
								<SelectItem value={key}>{label}</SelectItem>
							{/each}
						</SelectContent>
					</Select>
					<ol class="list-decimal space-y-1.5 pl-5 text-sm">
						{#each DEVICES[device].steps as step (step)}
							<li>{step}</li>
						{/each}
					</ol>
					<div class="border-t pt-3">
						<p class="text-xs text-muted-foreground">
							Its fingerprint, SHA-256. If the device shows another one, somebody changed the file
						</p>
						<div class="mt-1 flex items-start gap-2">
							<code class="min-w-0 font-mono text-xs break-all">{connection.fingerprint}</code>
							<CopyButton text={connection.fingerprint} label="Copy the fingerprint" />
						</div>
					</div>
				</div>
			</section>
		{/if}

		{#if connection.mode !== 'off' && !connection.proxied}
			<section class="rounded-xl border bg-card p-4 text-sm">
				<h3 class="font-semibold">If you have a domain</h3>
				<p class="mt-1 text-muted-foreground">
					With a certificate of its own nobody sees a warning, friends included. Leave it in the
					<code class="font-mono text-xs">tls</code> folder of the data of Cubel, as
					<code class="font-mono text-xs">own.crt</code> and
					<code class="font-mono text-xs">own.key</code>. It is noticed within a minute, and again
					each time that it is renewed. A program in front, such as Caddy, also works.
				</p>
			</section>
		{/if}
	</div>
{/if}
