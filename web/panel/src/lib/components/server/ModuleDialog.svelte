<script lang="ts">
	import { untrack } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import { Label } from '$lib/components/ui/label';
	import { Switch } from '$lib/components/ui/switch';
	import { Dialog, DialogContent } from '$lib/components/ui/dialog';
	import * as AlertDialog from '$lib/components/ui/alert-dialog';
	import { Select, SelectContent, SelectItem, SelectTrigger } from '$lib/components/ui/select';
	import { Checkbox } from '$lib/components/ui/checkbox';
	import { Textarea } from '$lib/components/ui/textarea';
	import {
		CollectionSection,
		ConfirmDialog,
		CopyButton,
		EventHookRowsEditor,
		InitCommandFields,
		KeyValueRowsEditor,
		LabeledInput,
		NetworkPortRowsEditor,
		SectionedDialogLayout,
		VolumeMountRowsEditor
	} from '$lib/components/app';
	import AliasHelper from '$lib/components/ui/AliasHelper.svelte';
	import DynamicIcon from '$lib/components/ui/DynamicIcon.svelte';
	import ModuleTemplateMenu from './ModuleTemplateMenu.svelte';
	import { rpcClient, rpcErrorMessage, silentCallOptions } from '$lib/api/rpc-client';
	import { notify } from '$lib/stores/activity.svelte';
	import { cn } from '$lib/utils';
	import { TONE_BADGE } from '$lib/server-status';
	import { moduleStatusMeta } from '$lib/module-status';
	import type { Server } from '$lib/proto/cubel/v1/storage_pb';
	import type {
		ModuleTemplate,
		Module,
		ModuleConfigField,
		NetworkPort,
		ModuleDependency,
		ModuleEventHook,
		VolumeMount
	} from '$lib/proto/cubel/v1/storage_pb';
	import {
		ModuleConfigFieldType,
		ModuleTemplateType,
		NetworkPortSchema,
		ModuleDependencySchema,
		ModuleEventHookSchema,
		VolumeMountSchema
	} from '$lib/proto/cubel/v1/storage_pb';
	import { create, clone } from '@bufbuild/protobuf';
	import { volumeSourceRoots } from '$lib/components/files/picker-roots';
	import {
		dropEmptyPorts,
		kvToMap,
		mapToKv,
		newHook,
		newPort,
		trimVolumes
	} from '$lib/module-form';
	import type { KvRow } from '$lib/module-form';
	import { evaluateConfigField, groupedConfigFields } from '$lib/module-config';
	import {
		AlertTriangle,
		ArrowLeft,
		Check,
		HardDrive,
		Loader2,
		Network,
		Play,
		Save,
		Settings,
		SlidersHorizontal,
		Trash2,
		Variable,
		Wrench,
		X
	} from '@lucide/svelte';

	interface Props {
		open: boolean;
		mode: 'create' | 'edit';
		server?: Server;
		templates?: ModuleTemplate[];
		module?: Module;
		section?: ConfigSection;
		onSuccess: () => void;
		onTemplateDeleted?: () => void;
	}

	type ConfigSection =
		| 'general'
		| 'configuration'
		| 'ports'
		| 'environment'
		| 'volumes'
		| 'advanced';

	let {
		open = $bindable(),
		mode,
		server,
		templates,
		module,
		section,
		onSuccess,
		onTemplateDeleted
	}: Props = $props();

	let step = $state<'select' | 'configure'>('select');
	let selectedTemplate = $state<ModuleTemplate | null>(null);
	let editTemplate = $state<ModuleTemplate | null>(null);
	let submitting = $state(false);
	let activeSection = $state<ConfigSection>('general');
	let configValues = $state<Record<string, string>>({});

	let name = $state('');
	let autoStart = $state(true);
	let followServerLifecycle = $state(true);
	let detached = $state(false);
	let memory = $state(512);
	let cpuLimit = $state(1.0);
	let initCommand = $state('');
	let initCommandDelay = $state(0);
	let restartAfterInit = $state(false);
	let startImmediately = $state(true);
	let envVars = $state<KvRow[]>([]);
	let volumes = $state<VolumeMount[]>([]);
	let ports = $state<NetworkPort[]>([]);
	let dependencies = $state<ModuleDependency[]>([]);
	let eventHooks = $state<ModuleEventHook[]>([]);
	let serverModules = $state<Module[]>([]);

	let serverId = $derived(mode === 'create' ? server?.id : module?.serverId);
	let activeTemplate = $derived(mode === 'create' ? selectedTemplate : editTemplate);
	let configFields = $derived(activeTemplate?.configFields ?? []);
	// Those of Cubel know how to set themselves up, only their own settings change
	let builtIn = $derived(activeTemplate?.type === ModuleTemplateType.BUILTIN);

	let configIssues = $derived.by(() => {
		const issues: Record<string, string | null> = {};
		for (const field of configFields) {
			if (!field.env) continue;
			issues[field.env] = evaluateConfigField(field, configValues);
		}
		return issues;
	});
	let configIssueCount = $derived(Object.values(configIssues).filter(Boolean).length);

	let navItems = $derived.by(() => {
		const items: { id: ConfigSection; label: string; icon: typeof Settings }[] = [
			{ id: 'general', label: 'General', icon: Settings }
		];
		if (configFields.length > 0) {
			items.push({ id: 'configuration', label: 'Configuration', icon: SlidersHorizontal });
		}
		if (!builtIn || ports.length > 0) items.push({ id: 'ports', label: 'Ports', icon: Network });
		if (!builtIn) {
			items.push(
				{ id: 'environment', label: 'Environment', icon: Variable },
				{ id: 'volumes', label: 'Folders', icon: HardDrive }
			);
		}
		items.push({ id: 'advanced', label: 'Advanced', icon: Wrench });
		return items;
	});

	const sectionHeaders: Record<ConfigSection, { title: string; desc: string }> = {
		general: {
			title: 'General settings',
			desc: 'Configure basic module settings and lifecycle behavior'
		},
		configuration: {
			title: 'Configuration',
			desc: 'Settings this module needs to run'
		},
		ports: {
			title: 'Port configuration',
			desc: 'Define network ports for container communication'
		},
		environment: {
			title: 'Environment variables',
			desc: 'Settings that the program of the container reads when it starts'
		},
		volumes: {
			title: 'Folders',
			desc: 'Folders of this machine that the container can use'
		},
		advanced: {
			title: 'Advanced settings',
			desc: 'What it waits for, and what it does when something happens'
		}
	};

	// Config fields override manually added env rows
	function envPayload(): { [key: string]: string } {
		const map = builtIn ? {} : kvToMap(envVars);
		for (const field of configFields) {
			if (field.env) map[field.env] = configValues[field.env] ?? '';
		}
		return map;
	}

	function selectOptionLabel(field: ModuleConfigField, value: string | undefined): string {
		const opt = field.options.find((o) => o.value === (value ?? ''));
		if (opt) return opt.label || opt.value;
		return value || 'Select...';
	}

	function seedConfigValues(fields: ModuleConfigField[], overrides: { [key: string]: string }) {
		configValues = Object.fromEntries(
			fields.filter((f) => f.env).map((f) => [f.env, overrides[f.env] ?? f.defaultValue])
		);
	}

	const addEnvVar = () => (envVars = [...envVars, { key: '', value: '' }]);
	const addVolume = () => (volumes = [...volumes, create(VolumeMountSchema, {})]);
	const addPort = () => (ports = [...ports, newPort()]);
	const addEventHook = () => (eventHooks = [...eventHooks, newHook()]);

	function addDependency() {
		dependencies = [
			...dependencies,
			create(ModuleDependencySchema, { moduleId: '', waitForHealthy: true, timeoutSeconds: 60 })
		];
	}
	function removeDependency(i: number) {
		dependencies = dependencies.filter((_, idx) => idx !== i);
	}

	async function loadServerModules() {
		try {
			const response = await rpcClient.module.listModules(
				{ serverId: serverId || '' },
				silentCallOptions
			);
			serverModules =
				mode === 'edit' && module
					? response.modules.filter((m) => m.id !== module.id)
					: response.modules;
		} catch {
			serverModules = [];
		}
	}

	function resetForm() {
		name = '';
		autoStart = true;
		followServerLifecycle = true;
		detached = false;
		memory = 512;
		cpuLimit = 1.0;
		initCommand = '';
		initCommandDelay = 0;
		restartAfterInit = false;
		envVars = [];
		volumes = [];
		startImmediately = true;
		ports = [];
		dependencies = [];
		activeSection = 'general';
		eventHooks = [];
		serverModules = [];
		configValues = {};
		editTemplate = null;
	}

	function backToTemplates() {
		step = 'select';
		selectedTemplate = null;
	}

	async function selectTemplate(template: ModuleTemplate) {
		selectedTemplate = template;
		name = template.name;
		await loadServerModules();
		const fieldKeys = new Set(template.configFields.map((f) => f.env));
		envVars = mapToKv(template.defaultEnv).filter((e) => !fieldKeys.has(e.key));
		seedConfigValues(template.configFields, {});
		volumes = template.defaultVolumes.map((v) => clone(VolumeMountSchema, v));
		// Keep zero host ports for backend allocation
		ports = template.ports.map((p) => clone(NetworkPortSchema, p));
		memory = template.defaultMemory || 512;
		initCommand = template.defaultInitCommand;
		initCommandDelay = template.defaultInitCommandDelay;
		restartAfterInit = template.defaultRestartAfterInit;
		eventHooks = template.defaultHooks.map((h) => clone(ModuleEventHookSchema, h));
		step = 'configure';
	}

	let templateToDelete = $state<ModuleTemplate | null>(null);
	let deleteTemplateOpen = $state(false);

	function handleDeleteTemplate(template: ModuleTemplate) {
		templateToDelete = template;
		deleteTemplateOpen = true;
	}

	async function confirmDeleteTemplate() {
		const template = templateToDelete;
		if (!template) return;
		try {
			await rpcClient.module.deleteModuleTemplate({ id: template.id });
			notify.success(`Template "${template.name}" deleted`);
			onTemplateDeleted?.();
		} catch (error) {
			notify.error(`Failed to delete template: ${rpcErrorMessage(error, 'Unknown error')}`);
		}
	}

	let warnings = $state<string[]>([]);
	let warningResolve: ((proceed: boolean) => void) | null = null;

	function showWarnings(): Promise<boolean> {
		const w: string[] = [];

		if (ports.some((p) => p.hostPort === 0 && p.containerPort > 0)) {
			w.push('Ports without a host port will be auto-assigned a free one on save.');
		}

		if (memory < 64) {
			w.push(
				`Memory limit is set to ${memory}MB, which is very low and may cause the container to be killed.`
			);
		}

		if (w.length === 0) return Promise.resolve(true);

		warnings = w;
		return new Promise((resolve) => {
			warningResolve = resolve;
		});
	}

	function handleWarningProceed() {
		warnings = [];
		warningResolve?.(true);
		warningResolve = null;
	}

	function handleWarningCancel() {
		warnings = [];
		warningResolve?.(false);
		warningResolve = null;
	}

	// Snapshot module on open so polling never overwrites edits
	$effect(() => {
		if (open && mode === 'edit') {
			untrack(() => {
				if (!module) return;
				name = module.name;
				autoStart = module.autoStart;
				followServerLifecycle = module.followServerLifecycle;
				detached = module.detached;
				memory = module.memory;
				cpuLimit = module.cpuLimit;
				initCommand = module.initCommand;
				initCommandDelay = module.initCommandDelay;
				restartAfterInit = module.restartAfterInit;
				envVars = mapToKv(module.envOverrides);
				volumes = module.volumeOverrides.map((v) => clone(VolumeMountSchema, v));
				ports = module.ports.map((p) => clone(NetworkPortSchema, p));
				dependencies = module.dependencies.map((d) => clone(ModuleDependencySchema, d));
				eventHooks = module.eventHooks.map((h) => clone(ModuleEventHookSchema, h));
				activeSection = section ?? 'general';
				loadServerModules();
				loadEditTemplate(module);
			});
		}
	});

	// Split env rows into template config fields after loading
	async function loadEditTemplate(mod: Module) {
		editTemplate = null;
		try {
			const response = await rpcClient.module.getModuleTemplate(
				{ id: mod.templateId },
				silentCallOptions
			);
			const template = response.template ?? null;
			editTemplate = template;
			if (!template || template.configFields.length === 0) return;
			const fieldKeys = new Set(template.configFields.map((f) => f.env));
			seedConfigValues(template.configFields, mod.envOverrides);
			envVars = envVars.filter((e) => !fieldKeys.has(e.key));
		} catch {
			editTemplate = null;
		}
	}

	$effect(() => {
		if (!open) {
			step = 'select';
			selectedTemplate = null;
			deleteTemplateOpen = false;
			templateToDelete = null;
			resetForm();
		}
	});

	async function handleSubmit() {
		if (configIssueCount > 0) {
			activeSection = 'configuration';
			notify.error('Fix the highlighted configuration fields first');
			return;
		}
		const proceed = await showWarnings();
		if (!proceed) return;

		submitting = true;
		try {
			const portsPayload = dropEmptyPorts(ports);
			const depsPayload = dependencies.filter((d) => d.moduleId);
			const volumesPayload = builtIn ? [] : trimVolumes(volumes);

			if (mode === 'create' && selectedTemplate) {
				await rpcClient.module.createModule({
					name,
					serverId: serverId || '',
					templateId: selectedTemplate.id,
					envOverrides: envPayload(),
					volumeOverrides: volumesPayload,
					memory,
					cpuLimit,
					autoStart,
					followServerLifecycle,
					detached,
					startImmediately,
					ports: portsPayload,
					dependencies: depsPayload,
					eventHooks,
					initCommand,
					initCommandDelay,
					restartAfterInit
				});
				notify.success(`Module "${name}" created`);
			} else if (module) {
				await rpcClient.module.updateModule({
					id: module.id,
					name,
					envOverrides: envPayload(),
					volumeOverrides: volumesPayload,
					memory,
					cpuLimit,
					autoStart,
					followServerLifecycle,
					detached,
					ports: portsPayload,
					clearPorts: portsPayload.length === 0,
					dependencies: depsPayload,
					eventHooks,
					initCommand,
					initCommandDelay,
					restartAfterInit
				});
				notify.success(`Module "${name}" updated`);
			}
			open = false;
			onSuccess();
		} catch (error) {
			notify.error(`Failed: ${rpcErrorMessage(error, 'Unknown error')}`);
		} finally {
			submitting = false;
		}
	}
</script>

<Dialog bind:open>
	<DialogContent
		class="flex h-[85vh]! w-[95vw]! max-w-4xl! flex-col gap-0! overflow-hidden p-0!"
		showCloseButton={false}
	>
		{#if mode === 'create' && step === 'select'}
			<div class="flex h-full min-h-0 flex-col">
				<div class="flex items-start justify-between gap-4 border-b px-6 py-4">
					<div>
						<h2 class="text-lg font-semibold tracking-tight">Add module</h2>
						<p class="mt-0.5 text-sm text-muted-foreground">
							Select a module template to get started
						</p>
					</div>
					<Button variant="ghost" size="icon" class="size-8" onclick={() => (open = false)}>
						<X class="size-4" />
						<span class="sr-only">Close</span>
					</Button>
				</div>

				<div class="flex-1 overflow-y-auto p-6">
					<ModuleTemplateMenu
						{templates}
						onSelect={selectTemplate}
						onDelete={handleDeleteTemplate}
					/>
				</div>
			</div>
		{:else}
			<SectionedDialogLayout
				bind:activeSection
				{navItems}
				title={sectionHeaders[activeSection].title}
				description={sectionHeaders[activeSection].desc}
				onclose={() => (open = false)}
			>
				{#snippet sidebarHeader()}
					<div class="border-b p-4">
						{#if mode === 'create'}
							<button
								type="button"
								class="mb-3 flex items-center gap-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground"
								onclick={backToTemplates}
							>
								<ArrowLeft class="size-3.5" />
								Back to templates
							</button>
						{/if}
						<div class="flex items-center gap-3">
							<div
								class="flex size-10 shrink-0 items-center justify-center rounded-lg border bg-muted/40 text-muted-foreground"
							>
								<DynamicIcon
									name={mode === 'create' ? selectedTemplate?.icon : undefined}
									class="size-5"
									fallback="Package"
								/>
							</div>
							<div class="min-w-0 flex-1">
								<h3 class="truncate text-sm font-semibold">
									{mode === 'create' ? selectedTemplate?.name : module?.templateName}
								</h3>
								{#if module}
									{@const meta = moduleStatusMeta(module.status)}
									<span
										class={cn(
											'mt-1 inline-flex items-center rounded-full border px-2 py-0.5 text-xs font-medium',
											TONE_BADGE[meta.tone]
										)}
									>
										{meta.label}
									</span>
								{/if}
							</div>
						</div>
					</div>
				{/snippet}

				{#snippet navExtra(id)}
					{#if id === 'configuration' && configIssueCount > 0}
						<span
							class="ml-auto rounded-full bg-destructive/15 px-1.5 py-0.5 text-[10px] font-semibold text-destructive"
						>
							{configIssueCount}
						</span>
					{/if}
				{/snippet}

				{#snippet sidebarFooter()}
					<div class="space-y-3 border-t p-4">
						{#if module?.id}
							<div>
								<div class="stat-label mb-1.5">Module ID</div>
								<div class="flex items-center gap-1.5">
									<code
										class="min-w-0 flex-1 truncate rounded bg-muted px-2 py-1 font-mono text-xs"
									>
										{module.id}
									</code>
									<CopyButton text={module.id} label="Copy module ID" class="shrink-0" />
								</div>
							</div>
						{/if}
						<div class="rounded-lg border bg-muted/30 p-3">
							<p class="text-xs font-medium">Module aliases</p>
							<p class="mt-1 mb-2 text-xs text-muted-foreground">
								Words that Cubel replaces by their value when it starts.
							</p>
							<AliasHelper serverId={serverId || ''} moduleId={module?.id} showLabel />
						</div>
					</div>
				{/snippet}

				{#if activeSection === 'general'}
					<div class="space-y-6">
						<LabeledInput
							id="module-name"
							label="Module name"
							bind:value={name}
							placeholder="Enter module name"
							hint="A unique identifier for this module instance"
						/>

						<div class="space-y-3">
							<h3 class="text-sm font-semibold">Resource limits</h3>
							<div class="grid gap-4 sm:grid-cols-2">
								<LabeledInput
									id="module-memory"
									label="Memory (MB)"
									type="number"
									bind:value={memory}
									min={64}
									max={32768}
									hint="Minimum: 64 MB"
								/>
								<LabeledInput
									id="module-cpu"
									label="CPU limit (cores)"
									type="number"
									bind:value={cpuLimit}
									min={0.1}
									max={16}
									step={0.1}
									hint="Fraction of CPU cores"
								/>
							</div>
						</div>

						<div class="space-y-3">
							<h3 class="text-sm font-semibold">Lifecycle behavior</h3>
							<div class="divide-y rounded-lg border bg-card">
								<label class="flex cursor-pointer items-center justify-between gap-4 p-3">
									<div>
										<span class="text-sm font-medium">Auto-start</span>
										<p class="text-xs text-muted-foreground">
											{serverId
												? 'Start this module when the server starts'
												: 'Start this module when Cubel starts'}
										</p>
									</div>
									<Switch bind:checked={autoStart} />
								</label>
								<label class="flex cursor-pointer items-center justify-between gap-4 p-3">
									<div>
										<span class="text-sm font-medium">Follow server lifecycle</span>
										<p class="text-xs text-muted-foreground">
											Stop this module when the server stops
										</p>
									</div>
									<Switch bind:checked={followServerLifecycle} />
								</label>
								<label class="flex cursor-pointer items-center justify-between gap-4 p-3">
									<div>
										<span class="text-sm font-medium">Detached mode</span>
										<p class="text-xs text-muted-foreground">
											Run independently of the server lifecycle
										</p>
									</div>
									<Switch bind:checked={detached} />
								</label>
							</div>
						</div>

						{#if mode === 'create'}
							<label
								class="flex cursor-pointer items-center justify-between gap-4 rounded-lg border border-primary/30 bg-primary/5 p-3"
							>
								<div>
									<span class="flex items-center gap-1.5 text-sm font-medium">
										<Play class="size-3.5" />
										Start immediately
									</span>
									<p class="text-xs text-muted-foreground">
										Launch the module as soon as it's created
									</p>
								</div>
								<Switch bind:checked={startImmediately} />
							</label>
						{/if}
					</div>
				{:else if activeSection === 'configuration'}
					<div class="space-y-6">
						{#each groupedConfigFields(configFields) as [group, fields] (group)}
							<div class="space-y-4">
								{#if group}
									<h3 class="text-sm font-semibold">{group}</h3>
								{/if}
								{#each fields as field (field.env)}
									{@const issue = configIssues[field.env]}
									{@const issueBorder = issue ? 'border-destructive' : ''}
									<div class="space-y-1.5">
										{#if field.type === ModuleConfigFieldType.BOOL}
											<label
												class="flex cursor-pointer items-center justify-between gap-4 rounded-lg border bg-card p-3"
											>
												<div>
													<span class="text-sm font-medium">{field.label || field.env}</span>
													{#if field.description}
														<p class="text-xs text-muted-foreground">{field.description}</p>
													{/if}
												</div>
												<Switch
													checked={configValues[field.env] === 'true'}
													onCheckedChange={(v) => (configValues[field.env] = v ? 'true' : 'false')}
												/>
											</label>
										{:else}
											<Label for={`cfg-${field.env}`}>
												{field.label || field.env}
												{#if field.required}
													<span class="text-destructive">*</span>
												{/if}
											</Label>
											{#if field.type === ModuleConfigFieldType.SELECT}
												<Select
													type="single"
													value={configValues[field.env]}
													onValueChange={(v) => {
														if (v) configValues[field.env] = v;
													}}
												>
													<SelectTrigger id={`cfg-${field.env}`} class={cn('w-full', issueBorder)}>
														<span class="truncate">
															{selectOptionLabel(field, configValues[field.env])}
														</span>
													</SelectTrigger>
													<SelectContent>
														{#each field.options as opt (opt.value)}
															<SelectItem value={opt.value}>{opt.label || opt.value}</SelectItem>
														{/each}
													</SelectContent>
												</Select>
											{:else if field.type === ModuleConfigFieldType.MULTILINE}
												<Textarea
													id={`cfg-${field.env}`}
													bind:value={configValues[field.env]}
													placeholder={field.placeholder}
													class={cn('font-mono', issueBorder)}
												/>
											{:else}
												<Input
													id={`cfg-${field.env}`}
													type={field.type === ModuleConfigFieldType.PASSWORD
														? 'password'
														: field.type === ModuleConfigFieldType.INT
															? 'number'
															: 'text'}
													bind:value={configValues[field.env]}
													placeholder={field.placeholder}
													class={cn('font-mono', issueBorder)}
												/>
											{/if}
										{/if}
										{#if issue}
											<p class="text-xs text-destructive">{issue}</p>
										{:else if field.description && field.type !== ModuleConfigFieldType.BOOL}
											<p class="text-xs text-muted-foreground">{field.description}</p>
										{/if}
									</div>
								{/each}
							</div>
						{/each}
					</div>
				{:else if activeSection === 'ports'}
					<CollectionSection
						count={ports.length}
						countLabel="port"
						countSuffix="configured"
						addLabel="Add port"
						onAdd={addPort}
						locked={builtIn}
						emptyIcon={Network}
						emptyTitle="No ports configured"
						emptyDescription="Add ports to expose container services"
					>
						<NetworkPortRowsEditor bind:ports locked={builtIn} />
					</CollectionSection>
				{:else if activeSection === 'environment'}
					<CollectionSection
						count={envVars.length}
						countLabel="variable"
						countSuffix="defined"
						addLabel="Add variable"
						onAdd={addEnvVar}
						emptyIcon={Variable}
						emptyTitle="No environment variables"
						emptyDescription="Add variables to configure the container"
					>
						<KeyValueRowsEditor
							bind:rows={envVars}
							keyPlaceholder="VARIABLE_NAME"
							valuePlaceholder="value"
							entryLabel="variable"
						/>
					</CollectionSection>
				{:else if activeSection === 'volumes'}
					<CollectionSection
						count={volumes.length}
						countLabel="volume"
						countSuffix="mounted"
						addLabel="Add volume"
						onAdd={addVolume}
						emptyIcon={HardDrive}
						emptyTitle="No volumes mounted"
						emptyDescription="Without one, what it writes is lost when it is updated"
					>
						<VolumeMountRowsEditor
							bind:volumes
							sourceRoots={() => volumeSourceRoots({ serverId })}
						/>
					</CollectionSection>
				{:else if activeSection === 'advanced'}
					<div class="min-w-0 space-y-8">
						<CollectionSection
							count={dependencies.length}
							title="Dependencies"
							description="Modules that must be running before this one starts"
							addLabel="Add"
							addOutline
							onAdd={addDependency}
							addDisabled={serverModules.length === 0}
							emptyText={serverModules.length === 0
								? 'There are no other modules here'
								: 'No dependencies configured'}
						>
							<div class="space-y-2">
								{#each dependencies as dep, i (i)}
									<div class="flex flex-wrap items-center gap-3 rounded-lg border bg-card p-3">
										<Select
											type="single"
											value={dep.moduleId}
											onValueChange={(v) => {
												if (v) dep.moduleId = v;
											}}
										>
											<SelectTrigger class="w-56">
												<span class="truncate">
													{serverModules.find((m) => m.id === dep.moduleId)?.name ||
														'Select module...'}
												</span>
											</SelectTrigger>
											<SelectContent>
												{#each serverModules as mod (mod.id)}
													<SelectItem value={mod.id}>{mod.name}</SelectItem>
												{/each}
											</SelectContent>
										</Select>

										<label class="flex cursor-pointer items-center gap-2">
											<Checkbox bind:checked={dep.waitForHealthy} />
											<span class="text-sm">Wait until it answers</span>
										</label>

										<div class="flex items-center gap-2">
											<Label class="text-sm whitespace-nowrap">Timeout (s)</Label>
											<Input type="number" bind:value={dep.timeoutSeconds} class="w-24" />
										</div>

										<Button
											variant="ghost"
											size="icon"
											class="ml-auto size-8 text-muted-foreground hover:text-destructive"
											onclick={() => removeDependency(i)}
										>
											<Trash2 class="size-4" />
											<span class="sr-only">Remove dependency</span>
										</Button>
									</div>
								{/each}
							</div>
						</CollectionSection>

						{#if !builtIn}
							<section class="space-y-3">
								<div>
									<h3 class="text-sm font-semibold">Init command</h3>
									<p class="mt-0.5 text-xs text-muted-foreground">
										Runs once inside the container after it starts
									</p>
								</div>

								<InitCommandFields
									bind:command={initCommand}
									bind:delay={initCommandDelay}
									bind:restartAfterInit
								/>
							</section>
						{/if}

						<CollectionSection
							count={eventHooks.length}
							title="Event hooks"
							description="Actions to run when specific events occur"
							addLabel="Add hook"
							addOutline
							onAdd={addEventHook}
							emptyText="No event hooks configured"
						>
							<EventHookRowsEditor bind:hooks={eventHooks} />
						</CollectionSection>
					</div>
				{/if}

				{#snippet footer()}
					{#if mode === 'create'}
						<Button variant="outline" onclick={backToTemplates}>Back</Button>
					{:else}
						<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
					{/if}
					<Button
						onclick={handleSubmit}
						disabled={submitting || !name.trim() || configIssueCount > 0}
					>
						{#if submitting}
							<Loader2 class="size-4 animate-spin" />
							{mode === 'create' ? 'Creating...' : 'Saving...'}
						{:else if mode === 'create'}
							<Check class="size-4" />
							Create module
						{:else}
							<Save class="size-4" />
							Save changes
						{/if}
					</Button>
				{/snippet}
			</SectionedDialogLayout>
		{/if}
	</DialogContent>
</Dialog>

<ConfirmDialog
	bind:open={deleteTemplateOpen}
	title="Delete template?"
	description={templateToDelete
		? `"${templateToDelete.name}" will be removed permanently.\nThis cannot be undone.`
		: ''}
	confirmLabel="Delete template"
	destructive
	onConfirm={confirmDeleteTemplate}
/>

<AlertDialog.Root
	open={warnings.length > 0}
	onOpenChange={(o) => {
		if (!o) handleWarningCancel();
	}}
>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title class="flex items-center gap-2">
				<AlertTriangle class="size-5 text-status-warn" />
				Review warnings
			</AlertDialog.Title>
			<AlertDialog.Description>
				The following issues were detected. You can still proceed, but you may want to review them
				first.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<div class="space-y-2 py-2">
			{#each warnings as warning (warning)}
				<div
					class="flex items-start gap-2 rounded-md border border-status-warn/30 bg-status-warn/10 p-3 text-sm text-status-warn"
				>
					<AlertTriangle class="mt-0.5 size-4 shrink-0" />
					<span>{warning}</span>
				</div>
			{/each}
		</div>
		<AlertDialog.Footer>
			<AlertDialog.Cancel onclick={handleWarningCancel}>Go back</AlertDialog.Cancel>
			<AlertDialog.Action onclick={handleWarningProceed}>
				{mode === 'create' ? 'Create anyway' : 'Save anyway'}
			</AlertDialog.Action>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
