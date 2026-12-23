<script lang="ts">
	import { rpcClient, silentCallOptions } from '$lib/api/rpc-client';
	import { toast } from 'svelte-sonner';
	import { timestampDate } from '@bufbuild/protobuf/wkt';
	import { Button } from '$lib/components/ui/button';
	import { Badge } from '$lib/components/ui/badge';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as DropdownMenu from '$lib/components/ui/dropdown-menu';
	import {
		Card,
		CardContent,
		CardDescription,
		CardHeader,
		CardTitle
	} from '$lib/components/ui/card';
	import {
		Ban,
		Crown,
		Drumstick,
		Gamepad2,
		Heart,
		Loader2,
		LogOut,
		MapPin,
		MessageSquare,
		MoreVertical,
		Navigation,
		ShieldCheck,
		Signal,
		Skull,
		Sparkles
	} from '@lucide/svelte';
	import type { Server } from '$lib/proto/cubel/v1/common_pb';
	import { PlayerAction, type Player } from '$lib/proto/cubel/v1/player_pb';

	let { server, active }: { server: Server; active?: boolean } = $props();

	const REFRESH = 5000;
	const GAMEMODES = ['survival', 'creative', 'adventure', 'spectator'];

	// Actions that ask for something before running
	const QUESTIONS: Partial<
		Record<PlayerAction, { title: string; label?: string; required?: boolean; button: string }>
	> = {
		[PlayerAction.MESSAGE]: {
			title: 'Send a message to',
			label: 'Message',
			required: true,
			button: 'Send'
		},
		[PlayerAction.KICK]: { title: 'Kick', label: 'Reason (optional)', button: 'Kick' },
		[PlayerAction.BAN]: { title: 'Ban', label: 'Reason (optional)', button: 'Ban' },
		[PlayerAction.KILL]: { title: 'Kill', button: 'Kill' },
		[PlayerAction.OP]: { title: 'Give operator permissions to', button: 'Make operator' }
	};

	let players = $state<Player[]>([]);
	let running = $state(false);
	let loading = $state(true);
	let search = $state('');
	let asking = $state<{ player: Player; action: PlayerAction } | null>(null);
	let answer = $state('');
	let sending = $state(false);
	let now = $state(Date.now());

	let online = $derived(players.filter((p) => p.online));
	let offline = $derived(
		players.filter((p) => !p.online && p.name.toLowerCase().includes(search.trim().toLowerCase()))
	);
	let question = $derived(asking ? QUESTIONS[asking.action] : undefined);

	$effect(() => {
		if (!active) return;
		const id = server.id;
		load(id);
		const interval = setInterval(() => load(id), REFRESH);
		return () => clearInterval(interval);
	});

	async function load(id: string) {
		try {
			const response = await rpcClient.player.listPlayers({ serverId: id }, silentCallOptions);
			if (id !== server.id) return;
			players = response.players;
			running = response.running;
			now = Date.now();
		} catch {
			// Try again on the next refresh
		} finally {
			loading = false;
		}
	}

	function start(player: Player, action: PlayerAction, value = '') {
		if (QUESTIONS[action]) {
			answer = '';
			asking = { player, action };
		} else {
			run(player, action, value);
		}
	}

	async function run(player: Player, action: PlayerAction, value: string) {
		sending = true;
		try {
			const response = await rpcClient.player.runPlayerAction({
				serverId: server.id,
				name: player.name,
				uuid: player.uuid,
				action,
				value
			});
			if (response.success) {
				toast.success(response.output || 'Done');
			} else {
				toast.error(response.output || 'The server did not accept the command');
			}
			asking = null;
			await load(server.id);
		} catch {
			// The error is already shown by the API client
		} finally {
			sending = false;
		}
	}

	function face(player: Player): string {
		if (player.face.length === 0) return '';
		return `data:image/png;base64,${btoa(String.fromCharCode(...player.face))}`;
	}

	// Two points per heart
	function hearts(player: Player): ('full' | 'half' | 'empty')[] {
		const health = Math.ceil(player.stats?.health ?? 0);
		const total = Math.ceil((player.stats?.maxHealth || 20) / 2);
		return Array.from({ length: total }, (_, i) =>
			health >= (i + 1) * 2 ? 'full' : health === i * 2 + 1 ? 'half' : 'empty'
		);
	}

	function amount(points: number): string {
		return (Math.round(points * 5) / 10).toLocaleString();
	}

	function place(id: string): string {
		const name = (id.split(':')[1] ?? id).replace(/^the_/, '').replaceAll('_', ' ');
		return name.charAt(0).toUpperCase() + name.slice(1);
	}

	function duration(ms: number): string {
		const minutes = Math.max(0, Math.floor(ms / 60000));
		if (minutes < 60) return `${minutes} min`;
		const hours = Math.floor(minutes / 60);
		if (hours < 24) return `${hours} h ${minutes % 60} min`;
		return `${Math.floor(hours / 24)} d ${hours % 24} h`;
	}

	function pingColor(ms: number): string {
		if (ms < 80) return 'text-green-600 dark:text-green-400';
		if (ms < 180) return 'text-amber-600 dark:text-amber-400';
		return 'text-red-600 dark:text-red-400';
	}
</script>

{#snippet avatar(player: Player, size: string)}
	{#if player.face.length > 0}
		<img src={face(player)} alt="" class="{size} shrink-0 rounded [image-rendering:pixelated]" />
	{:else}
		<div
			class="{size} flex shrink-0 items-center justify-center rounded bg-muted font-semibold text-muted-foreground uppercase"
			aria-hidden="true"
		>
			{player.name.replace(/^[^A-Za-z0-9]+/, '').charAt(0)}
		</div>
	{/if}
{/snippet}

{#snippet badges(player: Player)}
	{#if player.bedrock}
		<Badge variant="outline">Bedrock</Badge>
	{/if}
	{#if player.operator}
		<Badge variant="secondary"><Crown class="mr-1 h-3 w-3" />Operator</Badge>
	{/if}
	{#if player.banned}
		<Badge variant="destructive">Banned</Badge>
	{/if}
{/snippet}

{#snippet menu(player: Player)}
	<DropdownMenu.Root>
		<DropdownMenu.Trigger>
			{#snippet child({ props })}
				<Button
					{...props}
					size="icon"
					variant="ghost"
					disabled={!running || sending}
					aria-label="Actions for {player.name}"
				>
					<MoreVertical class="h-4 w-4" />
				</Button>
			{/snippet}
		</DropdownMenu.Trigger>
		<DropdownMenu.Content align="end" class="w-56">
			{#if player.online}
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.MESSAGE)}>
					<MessageSquare class="mr-2 h-4 w-4" />Send a message
				</DropdownMenu.Item>
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.HEAL)}>
					<Heart class="mr-2 h-4 w-4" />Heal
				</DropdownMenu.Item>
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.FEED)}>
					<Drumstick class="mr-2 h-4 w-4" />Feed
				</DropdownMenu.Item>
				<DropdownMenu.Sub>
					<DropdownMenu.SubTrigger>
						<Gamepad2 class="mr-2 h-4 w-4" />Game mode
					</DropdownMenu.SubTrigger>
					<DropdownMenu.SubContent>
						{#each GAMEMODES as mode (mode)}
							<DropdownMenu.Item
								disabled={player.stats?.gamemode === mode}
								onclick={() => start(player, PlayerAction.GAMEMODE, mode)}
							>
								{place(mode)}
							</DropdownMenu.Item>
						{/each}
					</DropdownMenu.SubContent>
				</DropdownMenu.Sub>
				{#if online.length > 1}
					<DropdownMenu.Sub>
						<DropdownMenu.SubTrigger>
							<Navigation class="mr-2 h-4 w-4" />Teleport to
						</DropdownMenu.SubTrigger>
						<DropdownMenu.SubContent class="max-h-64 overflow-y-auto">
							{#each online.filter((p) => p.uuid !== player.uuid) as target (target.uuid)}
								<DropdownMenu.Item
									onclick={() => start(player, PlayerAction.TELEPORT, target.name)}
								>
									{target.name}
								</DropdownMenu.Item>
							{/each}
						</DropdownMenu.SubContent>
					</DropdownMenu.Sub>
				{/if}
				<DropdownMenu.Separator />
			{/if}
			<DropdownMenu.Item
				onclick={() => start(player, player.operator ? PlayerAction.DEOP : PlayerAction.OP)}
			>
				<Crown class="mr-2 h-4 w-4" />{player.operator ? 'Remove operator' : 'Make operator'}
			</DropdownMenu.Item>
			{#if player.bedrock}
				<!-- Floodgate keeps its own list, which the panel cannot read -->
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.WHITELIST_ADD)}>
					<ShieldCheck class="mr-2 h-4 w-4" />Add to the whitelist
				</DropdownMenu.Item>
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.WHITELIST_REMOVE)}>
					<ShieldCheck class="mr-2 h-4 w-4" />Remove from the whitelist
				</DropdownMenu.Item>
			{:else}
				<DropdownMenu.Item
					onclick={() =>
						start(
							player,
							player.whitelisted ? PlayerAction.WHITELIST_REMOVE : PlayerAction.WHITELIST_ADD
						)}
				>
					<ShieldCheck class="mr-2 h-4 w-4" />{player.whitelisted
						? 'Remove from the whitelist'
						: 'Add to the whitelist'}
				</DropdownMenu.Item>
			{/if}
			<DropdownMenu.Separator />
			{#if player.online}
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.KILL)}>
					<Skull class="mr-2 h-4 w-4" />Kill
				</DropdownMenu.Item>
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.KICK)}>
					<LogOut class="mr-2 h-4 w-4" />Kick
				</DropdownMenu.Item>
			{/if}
			{#if player.banned}
				<DropdownMenu.Item onclick={() => start(player, PlayerAction.PARDON)}>
					<Ban class="mr-2 h-4 w-4" />Lift the ban
				</DropdownMenu.Item>
			{:else}
				<DropdownMenu.Item class="text-destructive" onclick={() => start(player, PlayerAction.BAN)}>
					<Ban class="mr-2 h-4 w-4" />Ban
				</DropdownMenu.Item>
			{/if}
		</DropdownMenu.Content>
	</DropdownMenu.Root>
{/snippet}

<Card class="border-border/50 shadow-sm">
	<CardHeader class="pb-4">
		<CardTitle class="text-xl">Online ({online.length})</CardTitle>
		<CardDescription>
			{running ? 'Refreshed every few seconds.' : 'The server is not running.'}
		</CardDescription>
	</CardHeader>
	<CardContent>
		{#if loading}
			<div class="flex justify-center py-8">
				<Loader2 class="h-6 w-6 animate-spin text-muted-foreground" />
			</div>
		{:else if online.length === 0}
			<p class="text-sm text-muted-foreground">Nobody is playing right now.</p>
		{:else}
			<ul class="grid gap-3 lg:grid-cols-2">
				{#each online as player (player.uuid)}
					<li class="flex gap-4 rounded-lg border border-border/60 p-4">
						{@render avatar(player, 'h-14 w-14')}
						<div class="min-w-0 flex-1 space-y-2">
							<div class="flex flex-wrap items-center gap-2">
								<span class="font-semibold break-all">{player.name}</span>
								{@render badges(player)}
							</div>
							{#if player.stats}
								{@const row = hearts(player)}
								<div
									class="flex flex-wrap items-center gap-x-0.5 gap-y-1"
									role="img"
									aria-label="{amount(player.stats.health)} hearts of {row.length}"
									title="{amount(player.stats.health)} of {row.length} hearts"
								>
									{#if row.length <= 20}
										{#each row as heart, i (i)}
											<span class="relative h-4 w-4">
												<Heart class="absolute h-4 w-4 text-red-500/35" />
												{#if heart !== 'empty'}
													<span
														class="absolute inset-y-0 left-0 overflow-hidden {heart === 'half'
															? 'w-2'
															: 'w-4'}"
													>
														<Heart class="h-4 w-4 max-w-none fill-red-500 text-red-500" />
													</span>
												{/if}
											</span>
										{/each}
									{:else}
										<Heart class="h-4 w-4 fill-red-500 text-red-500" />
										<span class="text-sm">{amount(player.stats.health)} / {row.length}</span>
									{/if}
								</div>
								<div class="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
									<span class="flex items-center gap-1" title="Food">
										<Drumstick class="h-3.5 w-3.5" />{player.stats.food}/20
									</span>
									<span class="flex items-center gap-1" title="Experience level">
										<Sparkles class="h-3.5 w-3.5" />Level {player.stats.level}
									</span>
									{#if player.stats.gamemode}
										<span class="flex items-center gap-1" title="Game mode">
											<Gamepad2 class="h-3.5 w-3.5" />{place(player.stats.gamemode)}
										</span>
									{/if}
									{#if player.stats.dimension}
										<span class="flex items-center gap-1" title="Position">
											<MapPin class="h-3.5 w-3.5" />{place(player.stats.dimension)}
											{Math.floor(player.stats.x)}, {Math.floor(player.stats.y)}, {Math.floor(
												player.stats.z
											)}
										</span>
									{/if}
								</div>
							{/if}
							<div class="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
								{#if player.pingMs !== undefined}
									<span
										class="flex items-center gap-1 {pingColor(player.pingMs)}"
										title="Time the connection takes to go and come back"
									>
										<Signal class="h-3.5 w-3.5" />{Math.max(1, Math.round(player.pingMs))} ms
									</span>
								{/if}
								{#if player.connectedSince}
									<span>
										Connected for {duration(now - timestampDate(player.connectedSince).getTime())}
									</span>
								{/if}
							</div>
						</div>
						{@render menu(player)}
					</li>
				{/each}
			</ul>
		{/if}
	</CardContent>
</Card>

{#if players.length > online.length}
	<Card class="mt-4 border-border/50 shadow-sm">
		<CardHeader class="flex flex-col gap-4 pb-4 sm:flex-row sm:items-center sm:justify-between">
			<CardTitle class="text-xl">Offline ({players.length - online.length})</CardTitle>
			<Input bind:value={search} placeholder="Search" aria-label="Search" class="sm:max-w-56" />
		</CardHeader>
		<CardContent>
			<ul class="divide-y divide-border/50">
				{#each offline as player (player.uuid)}
					<li class="flex items-center gap-3 py-2">
						{@render avatar(player, 'h-8 w-8')}
						<div class="min-w-0 flex-1">
							<div class="flex flex-wrap items-center gap-2 text-sm">
								<span class="font-medium break-all">{player.name}</span>
								{@render badges(player)}
							</div>
							<p class="text-xs text-muted-foreground">
								{[
									player.lastSeen
										? `Last seen ${timestampDate(player.lastSeen).toLocaleString()}`
										: 'Has never joined',
									player.stats && `${amount(player.stats.health)} hearts`,
									player.stats && `level ${player.stats.level}`,
									player.banReason && `Reason of the ban: ${player.banReason}`
								]
									.filter(Boolean)
									.join(' · ')}
							</p>
						</div>
						{@render menu(player)}
					</li>
				{:else}
					<li class="py-4 text-center text-sm text-muted-foreground">Nobody found</li>
				{/each}
			</ul>
		</CardContent>
	</Card>
{/if}

<Dialog.Root
	open={asking !== null}
	onOpenChange={(open) => {
		if (!open) asking = null;
	}}
>
	<Dialog.Content>
		{#if asking && question}
			<form
				class="grid gap-4"
				onsubmit={(e) => {
					e.preventDefault();
					if (asking) run(asking.player, asking.action, answer);
				}}
			>
				<Dialog.Header>
					<Dialog.Title>{question.title} {asking.player.name}</Dialog.Title>
					{#if asking.action === PlayerAction.OP}
						<Dialog.Description>
							Operators can use every command of the game, including banning other players.
						</Dialog.Description>
					{:else if asking.action === PlayerAction.KILL}
						<Dialog.Description>
							They can lose what they are carrying, like in any other death.
						</Dialog.Description>
					{/if}
				</Dialog.Header>
				{#if question.label}
					<div class="space-y-2">
						<Label for="player-answer">{question.label}</Label>
						<Input id="player-answer" bind:value={answer} maxlength={200} autocomplete="off" />
					</div>
				{/if}
				<Dialog.Footer>
					<Button type="button" variant="outline" onclick={() => (asking = null)}>Cancel</Button>
					<Button type="submit" disabled={sending || (question.required && !answer.trim())}>
						{question.button}
					</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
