<script lang="ts">
	import { create, clone } from '@bufbuild/protobuf';
	import {
		CollectionSection,
		KeyValueRowsEditor,
		LabeledInput,
		VolumeMountRowsEditor
	} from '$lib/components/app';
	import type { RootsInput } from '$lib/components/files/picker-roots';
	import {
		DockerOverridesSchema,
		VolumeMountSchema,
		type DockerOverrides,
		type VolumeMount
	} from '$lib/proto/cubel/v1/storage_pb';
	import { kvToMap, mapToKv, type KvRow } from '$lib/module-form';

	let {
		overrides,
		disabled = false,
		sourceRoots,
		onchange
	}: {
		overrides?: DockerOverrides;
		disabled?: boolean;
		sourceRoots?: RootsInput;
		onchange: (overrides: DockerOverrides | undefined) => void;
	} = $props();

	let environment = $state<KvRow[]>([]);
	let volumes = $state<VolumeMount[]>([]);
	let cpuLimit = $state(0);

	// Half written rows stay here, so what comes back is not what they show
	let sent: DockerOverrides | undefined | null = null;

	$effect(() => {
		if (overrides === sent) return;
		sent = overrides;
		environment = mapToKv(overrides?.environment);
		volumes = (overrides?.volumes ?? []).map((v) => clone(VolumeMountSchema, v));
		cpuLimit = overrides?.cpuLimit ?? 0;
	});

	function current(): DockerOverrides | undefined {
		const env = kvToMap($state.snapshot(environment));
		const mounts = $state
			.snapshot(volumes)
			.filter((v) => v.source.trim() || v.target.trim())
			.map((v) => create(VolumeMountSchema, { ...v, type: v.type || 'bind' }));
		const cpu = Number(cpuLimit) || 0;
		if (Object.keys(env).length === 0 && mounts.length === 0 && cpu === 0) return undefined;
		return create(DockerOverridesSchema, { environment: env, volumes: mounts, cpuLimit: cpu });
	}

	function text(value: DockerOverrides | undefined): string {
		return JSON.stringify(value ?? null);
	}

	$effect(() => {
		const next = current();
		if (text(next) === text(sent ?? undefined)) return;
		sent = next;
		onchange(next);
	});
</script>

<div class="space-y-8">
	<LabeledInput
		id="container-cpu"
		label="Processor limit (cores)"
		type="number"
		min={0}
		step={0.5}
		bind:value={cpuLimit}
		{disabled}
		hint="1.5 is one core and a half. 0 lets it use the whole processor"
	/>

	<CollectionSection
		count={environment.length}
		title="Environment variables"
		description="Settings that the program reads when it starts"
		addLabel="Add"
		addOutline
		addDisabled={disabled}
		onAdd={() => (environment = [...environment, { key: '', value: '' }])}
		emptyText="None"
	>
		<KeyValueRowsEditor
			bind:rows={environment}
			keyPlaceholder="NAME"
			valuePlaceholder="value"
			entryLabel="variable"
			{disabled}
		/>
	</CollectionSection>

	<CollectionSection
		count={volumes.length}
		title="More folders"
		description="Folders of this machine that the server can use, such as a shared one with maps"
		addLabel="Add"
		addOutline
		addDisabled={disabled}
		onAdd={() => (volumes = [...volumes, create(VolumeMountSchema, { type: 'bind' })])}
		emptyText="None"
	>
		<VolumeMountRowsEditor bind:volumes {disabled} {sourceRoots} />
	</CollectionSection>
</div>
