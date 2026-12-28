<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { create } from '@bufbuild/protobuf';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Switch } from '$lib/components/ui/switch';
	import { Skeleton } from '$lib/components/ui/skeleton';
	import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select';
	import SettingRow from '$lib/components/app/setting-row.svelte';
	import { rpcClient, rpcErrorMessage, silentCallOptions } from '$lib/api/rpc-client';
	import { canUpdateSettings } from '$lib/stores/auth';
	import { serversStore } from '$lib/stores/servers';
	import { notify } from '$lib/stores/activity.svelte';
	import { TONE_BG, type StatusTone } from '$lib/server-status';
	import { cn } from '$lib/utils';
	import { HIDDEN } from '$lib/module-config';
	import { ExternalLink, Loader2, Save } from '@lucide/svelte';
	import {
		DiscordChannelSchema,
		DiscordState,
		type DiscordPlace,
		type DiscordSettings
	} from '$lib/proto/cubel/v1/discord_pb';

	const STATES: Record<DiscordState, { label: string; tone: StatusTone }> = {
		[DiscordState.UNSPECIFIED]: { label: 'Turned off', tone: 'idle' },
		[DiscordState.OFF]: { label: 'Turned off', tone: 'idle' },
		[DiscordState.CONNECTING]: { label: 'Connecting', tone: 'busy' },
		[DiscordState.CONNECTED]: { label: 'Connected', tone: 'ok' },
		[DiscordState.FAILED]: { label: 'It could not connect', tone: 'danger' }
	};

	type Flag =
		| 'chat'
		| 'control'
		| 'joins'
		| 'deaths'
		| 'advancements'
		| 'states'
		| 'presence'
		| 'faces';

	const FLAGS: { key: Flag; label: string; description: string }[] = [
		{
			key: 'chat',
			label: 'Join the chats',
			description: 'What is written in the channel is read in the game, and the other way round'
		},
		{
			key: 'control',
			label: 'Commands',
			description:
				'Whoever administers the Discord can start, stop and send commands to the servers from it'
		},
		{ key: 'joins', label: 'Players', description: 'Tell when somebody enters or leaves' },
		{ key: 'deaths', label: 'Deaths', description: 'Tell how each player dies' },
		{ key: 'advancements', label: 'Advancements', description: 'Tell what each player achieves' },
		{
			key: 'states',
			label: 'Servers',
			description: 'Tell when a server starts, stops or fails'
		},
		{
			key: 'presence',
			label: 'Players next to the name',
			description: 'The bot shows how many are playing under its name'
		},
		{
			key: 'faces',
			label: 'Faces of the players',
			description:
				'Next to what they say. Discord asks mc-heads.net for them, which learns their names'
		}
	];

	const MADE = 'made';
	const OFF = 'off';

	let settings = $state<DiscordSettings | null>(null);
	let botState = $state<DiscordState>(DiscordState.UNSPECIFIED);
	let problem = $state('');
	let botName = $state('');
	let inviteUrl = $state('');
	let hasToken = $state(false);
	let guilds = $state<DiscordPlace[]>([]);
	let channels = $state<DiscordPlace[]>([]);
	let looking = $state(false);
	let saving = $state(false);
	let failure = $state('');
	let timer: ReturnType<typeof setTimeout> | null = null;

	let canEdit = $derived($canUpdateSettings);
	let servers = $derived($serversStore);
	let shown = $derived(STATES[botState]);

	onMount(async () => {
		void serversStore.fetchServers(true).catch(() => {});
		await load();
		if (hasToken && canEdit) await look();
	});

	onDestroy(() => {
		if (timer) clearTimeout(timer);
	});

	async function load() {
		try {
			const res = await rpcClient.discord.getDiscord({}, silentCallOptions);
			if (!settings && res.settings) {
				hasToken = res.settings.token !== '';
				settings = { ...res.settings, token: '' };
			}
			botState = res.state;
			problem = res.problem;
			botName = res.botName;
			inviteUrl = res.inviteUrl;
			failure = '';
			// It takes a few seconds to connect
			if (botState === DiscordState.CONNECTING) timer = setTimeout(load, 2000);
		} catch (error) {
			failure = rpcErrorMessage(error, 'The settings of the bot could not be loaded');
		}
	}

	async function look() {
		if (!settings) return;
		looking = true;
		try {
			const res = await rpcClient.discord.listDiscordPlaces(
				{ token: settings.token.trim(), guildId: settings.guildId },
				silentCallOptions
			);
			guilds = res.guilds;
			channels = res.channels;
			botName = res.botName;
			inviteUrl = res.inviteUrl;
			problem = '';
			if (!settings.guildId && guilds.length === 1) {
				settings.guildId = guilds[0].id;
				await look();
			}
		} catch (error) {
			guilds = [];
			channels = [];
			problem = rpcErrorMessage(error, 'Discord does not answer');
		} finally {
			looking = false;
		}
	}

	function choice(server: string): string {
		const own = settings?.channels.find((channel) => channel.serverId === server);
		if (own?.off) return OFF;
		return own?.channelId || MADE;
	}

	function choose(server: string, value: string) {
		if (!settings) return;
		const others = settings.channels.filter((channel) => channel.serverId !== server);
		settings.channels = [
			...others,
			create(DiscordChannelSchema, {
				serverId: server,
				channelId: value === OFF || value === MADE ? '' : value,
				off: value === OFF
			})
		];
	}

	function channelLabel(value: string): string {
		if (value === OFF) return 'None';
		if (value === MADE) {
			return settings?.makeChannels ? 'One that the bot makes' : 'Not chosen';
		}
		const found = channels.find((channel) => channel.id === value);
		return found ? `#${found.name}` : 'A channel that is not there any more';
	}

	async function save() {
		if (!settings) return;
		saving = true;
		try {
			const res = await rpcClient.discord.updateDiscord(
				// An empty one would delete the one that is kept
				{ settings: { ...settings, token: settings.token.trim() || (hasToken ? HIDDEN : '') } },
				silentCallOptions
			);
			if (res.settings) {
				hasToken = res.settings.token !== '';
				settings = { ...res.settings, token: '' };
			}
			notify.success('Discord settings saved');
			if (timer) clearTimeout(timer);
			timer = setTimeout(load, 1000);
		} catch (error) {
			notify.error('The Discord settings were not saved', {
				description: rpcErrorMessage(error, 'Unknown error occurred')
			});
		} finally {
			saving = false;
		}
	}
</script>

{#if !settings}
	{#if failure}
		<div class="rounded-xl border bg-card p-6 text-center">
			<p class="text-sm text-status-danger" role="alert">{failure}</p>
			<Button variant="outline" size="sm" class="mt-3" onclick={load}>Retry</Button>
		</div>
	{:else}
		<Skeleton class="h-72 rounded-xl" />
	{/if}
{:else}
	<div class="space-y-4">
		<section class="overflow-hidden rounded-xl border bg-card">
			<header
				class="flex flex-wrap items-center justify-between gap-3 border-b bg-muted/30 px-4 py-3"
			>
				<div class="min-w-0">
					<h3 class="text-sm font-semibold">Discord bot</h3>
					<p class="mt-0.5 flex items-center gap-2 text-xs text-muted-foreground">
						<span class={cn('size-2 rounded-full', TONE_BG[shown.tone])}></span>
						{shown.label}{botName && botState === DiscordState.CONNECTED ? ` as ${botName}` : ''}
					</p>
				</div>
				<Button size="sm" onclick={save} disabled={!canEdit || saving}>
					{#if saving}
						<Loader2 class="size-4 animate-spin" />
					{:else}
						<Save class="size-4" />
					{/if}
					Save
				</Button>
			</header>
			{#if problem}
				<p class="border-b bg-status-danger/5 px-4 py-2.5 text-xs text-status-danger" role="alert">
					{problem}
				</p>
			{/if}

			<div class="divide-y">
				<SettingRow
					id="discord-enabled"
					controlId="discord-on"
					label="Use the bot"
					description="A bot of yours that tells in Discord what happens in the servers"
				>
					<div class="flex h-9 items-center sm:justify-end">
						<Switch id="discord-on" bind:checked={settings.enabled} disabled={!canEdit} />
					</div>
				</SettingRow>

				<SettingRow
					id="discord-token"
					controlId="discord-token-input"
					label="Token"
					description="The password of your bot. At discord.com/developers create an application, and in Bot press Reset Token. In the same page turn on Message Content Intent, or it cannot read the chat"
				>
					<div class="flex gap-2">
						<Input
							id="discord-token-input"
							type="password"
							autocomplete="off"
							placeholder={hasToken ? 'Kept. Write another to change it' : 'Paste it here'}
							bind:value={settings.token}
							disabled={!canEdit}
						/>
						<Button
							variant="outline"
							onclick={look}
							disabled={!canEdit || looking || (!hasToken && !settings.token.trim())}
						>
							{#if looking}<Loader2 class="size-4 animate-spin" />{/if}
							Check
						</Button>
					</div>
				</SettingRow>

				<SettingRow
					id="discord-guild"
					label="Your Discord"
					description="Where the bot speaks. Invite it first, and press Check if it is not in the list"
				>
					<div class="space-y-2">
						<Select
							type="single"
							value={settings.guildId}
							onValueChange={(value: string | undefined) => {
								if (!settings || !value || value === settings.guildId) return;
								settings.guildId = value;
								settings.boardChannel = '';
								settings.channels = settings.channels.filter((channel) => channel.off);
								look();
							}}
							disabled={!canEdit || guilds.length === 0}
						>
							<SelectTrigger class="w-full" aria-label="Your Discord">
								<span class="truncate">
									{guilds.find((guild) => guild.id === settings?.guildId)?.name ??
										(guilds.length > 0 ? 'Choose one' : 'The bot is in none yet')}
								</span>
							</SelectTrigger>
							<SelectContent>
								{#each guilds as guild (guild.id)}
									<SelectItem value={guild.id}>{guild.name}</SelectItem>
								{/each}
							</SelectContent>
						</Select>
						{#if inviteUrl}
							<!-- eslint-disable svelte/no-navigation-without-resolve -- external address -->
							<a
								href={inviteUrl}
								target="_blank"
								rel="noopener noreferrer"
								class="inline-flex items-center gap-1 text-xs text-primary hover:underline"
							>
								Invite the bot to a Discord
								<ExternalLink class="size-3" />
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						{/if}
					</div>
				</SettingRow>
			</div>
		</section>

		<section class="overflow-hidden rounded-xl border bg-card">
			<header class="border-b bg-muted/30 px-4 py-3">
				<h3 class="text-sm font-semibold">Channels</h3>
				<p class="mt-0.5 text-xs text-muted-foreground">Where each server speaks</p>
			</header>
			<div class="divide-y">
				<SettingRow
					id="discord-make"
					controlId="discord-make-switch"
					label="Make the channels"
					description="The bot makes one for each server that has none"
				>
					<div class="flex h-9 items-center sm:justify-end">
						<Switch
							id="discord-make-switch"
							bind:checked={settings.makeChannels}
							disabled={!canEdit}
						/>
					</div>
				</SettingRow>
				{#if settings.makeChannels}
					<SettingRow
						id="discord-category"
						controlId="discord-category-input"
						label="Category"
						description="The group of channels where the bot puts them"
					>
						<Input
							id="discord-category-input"
							placeholder="Minecraft"
							bind:value={settings.category}
							disabled={!canEdit}
						/>
					</SettingRow>
					<SettingRow
						id="discord-delete"
						controlId="discord-delete-switch"
						label="Delete them with the server"
						description="Only those that the bot made. Everything written in them is lost"
					>
						<div class="flex h-9 items-center sm:justify-end">
							<Switch
								id="discord-delete-switch"
								bind:checked={settings.deleteChannels}
								disabled={!canEdit}
							/>
						</div>
					</SettingRow>
				{/if}
				{#each servers as server (server.id)}
					<SettingRow id="discord-server-{server.id}" label={server.name}>
						<Select
							type="single"
							value={choice(server.id)}
							onValueChange={(value: string | undefined) => value && choose(server.id, value)}
							disabled={!canEdit}
						>
							<SelectTrigger class="w-full" aria-label="Channel of {server.name}">
								<span class="truncate">{channelLabel(choice(server.id))}</span>
							</SelectTrigger>
							<SelectContent>
								<SelectItem value={MADE}>{channelLabel(MADE)}</SelectItem>
								<SelectItem value={OFF}>None</SelectItem>
								{#each channels as channel (channel.id)}
									<SelectItem value={channel.id}>#{channel.name}</SelectItem>
								{/each}
							</SelectContent>
						</Select>
					</SettingRow>
				{/each}
				<SettingRow
					id="discord-board"
					label="Board"
					description="A message that always says how all the servers are. Better in a channel only for it"
				>
					<Select
						type="single"
						value={settings.boardChannel || OFF}
						onValueChange={(value: string | undefined) => {
							if (settings) settings.boardChannel = !value || value === OFF ? '' : value;
						}}
						disabled={!canEdit}
					>
						<SelectTrigger class="w-full" aria-label="Channel of the board">
							<span class="truncate">{channelLabel(settings.boardChannel || OFF)}</span>
						</SelectTrigger>
						<SelectContent>
							<SelectItem value={OFF}>None</SelectItem>
							{#each channels as channel (channel.id)}
								<SelectItem value={channel.id}>#{channel.name}</SelectItem>
							{/each}
						</SelectContent>
					</Select>
				</SettingRow>
			</div>
		</section>

		<section class="overflow-hidden rounded-xl border bg-card">
			<header class="border-b bg-muted/30 px-4 py-3">
				<h3 class="text-sm font-semibold">What it does</h3>
			</header>
			<div class="divide-y">
				{#each FLAGS as flag (flag.key)}
					<SettingRow
						id="discord-{flag.key}"
						controlId="discord-{flag.key}-switch"
						label={flag.label}
						description={flag.description}
					>
						<div class="flex h-9 items-center sm:justify-end">
							<Switch
								id="discord-{flag.key}-switch"
								bind:checked={settings[flag.key]}
								disabled={!canEdit}
							/>
						</div>
					</SettingRow>
				{/each}
			</div>
		</section>
	</div>
{/if}
