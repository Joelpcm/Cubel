<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import PathInput from './path-input.svelte';
	import type { RootsInput } from '$lib/components/files/picker-roots';
	import type { VolumeMount } from '$lib/proto/cubel/v1/storage_pb';
	import { Trash2 } from '@lucide/svelte';

	let {
		volumes = $bindable([]),
		disabled = false,
		sourcePlaceholder = '/srv/maps',
		sourceRoots
	}: {
		volumes?: VolumeMount[];
		disabled?: boolean;
		sourcePlaceholder?: string;
		sourceRoots?: RootsInput;
	} = $props();

	const uid = $props.id();

	function removeVolume(vol: VolumeMount) {
		volumes = volumes.filter((v) => v !== vol);
	}
</script>

<div class="space-y-3">
	{#each volumes as vol, i (vol)}
		<div class="space-y-3 rounded-lg border bg-card p-4">
			<div class="flex items-center justify-between">
				<span class="stat-label">Folder {i + 1}</span>
				{#if !disabled}
					<Button
						variant="ghost"
						size="icon"
						class="size-8 text-muted-foreground hover:text-destructive"
						onclick={() => removeVolume(vol)}
					>
						<Trash2 class="size-4" />
						<span class="sr-only">Remove folder</span>
					</Button>
				{/if}
			</div>

			<div class="grid gap-3 sm:grid-cols-2">
				<PathInput
					id="{uid}-{i}-source"
					label="In this machine"
					bind:value={vol.source}
					placeholder={sourcePlaceholder}
					{disabled}
					roots={sourceRoots}
					pickerTitle="Select a folder"
					pickerDescription="What the container will see"
				/>
				<PathInput
					id="{uid}-{i}-target"
					label="Inside the container"
					bind:value={vol.target}
					placeholder="/maps"
					{disabled}
				/>
			</div>

			<div class="flex flex-wrap items-center gap-x-6 gap-y-2">
				<label class="flex cursor-pointer items-center gap-2">
					<Checkbox
						checked={vol.readOnly}
						{disabled}
						onCheckedChange={(checked) => {
							vol.readOnly = !!checked;
							if (vol.readOnly) vol.createDir = false;
						}}
					/>
					<span class="text-sm">It can only read it</span>
				</label>
				<label class="flex cursor-pointer items-center gap-2">
					<Checkbox
						checked={vol.createDir}
						{disabled}
						onCheckedChange={(checked) => {
							vol.createDir = !!checked;
							if (vol.createDir) vol.readOnly = false;
						}}
					/>
					<span class="text-sm">Create it if it does not exist</span>
				</label>
			</div>
		</div>
	{/each}
</div>
