<script lang="ts">
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import type { UiPresetCaptureMode } from '../../../generated/rust_protocol/UiPresetCaptureMode';
	import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
	import type { UiPresetQueryResult } from '../../../generated/rust_protocol/UiPresetQueryResult';
	import type { UiPresetRecallMode } from '../../../generated/rust_protocol/UiPresetRecallMode';
	import { appState } from '../../../store/workbench.svelte';
	import NodeAddButton from '../../common/NodeAddButton.svelte';
	import ManagerListPanel from '../manager/ManagerListPanel.svelte';
	import PresetCaptureSelection from './PresetCaptureSelection.svelte';
	import PresetRowPreview from './PresetRowPreview.svelte';
	import {
		isPresetMember,
		isPresetNode,
		presetAncestor,
		presetChildren,
		presetManagerNode,
		PRESET_GROUP_TYPE,
		PRESET_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	type PresetInspection = Extract<UiPresetQueryResult, { kind: 'preset' }>;
	let { panelId, panelApi }: PanelProps = $props();
	export function setPanelState(_next: PanelState): void {}

	let visible = $state(false);
	$effect(() =>
		panelApi.observeVisibility((value) => {
			visible = value;
		})
	);
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const manager = $derived(presetManagerNode(graph));
	const groups = $derived(
		presetChildren(graph, manager).filter((node) => node.node_type === PRESET_GROUP_TYPE)
	);
	const selected = $derived(session?.getFirstSelectedNode());
	const selectedGroup = $derived(presetAncestor(graph, selected, PRESET_GROUP_TYPE));
	const selectionPreset = $derived(presetAncestor(graph, selected, PRESET_TYPE));
	let lastGroup = $state<string | null>(null);
	let lastPreset = $state<string | null>(null);
	const group = $derived(
		groups.find((node) => node.uuid === (selectedGroup?.uuid ?? lastGroup)) ?? groups[0] ?? null
	);
	const groupChildren = $derived(presetChildren(graph, group));
	const presetFolder = $derived(groupChildren.find((node) => node.decl_id === 'presets') ?? null);
	const memberFolder = $derived(groupChildren.find((node) => node.decl_id === 'members') ?? null);
	const members = $derived(presetChildren(graph, memberFolder).filter(isPresetMember));
	const candidatePreset = $derived(
		selectionPreset ?? (lastPreset ? graph?.nodesById.getByUuid(lastPreset) : null)
	);
	const preset = $derived(
		candidatePreset &&
			presetAncestor(graph, candidatePreset, PRESET_GROUP_TYPE)?.uuid === group?.uuid
			? candidatePreset
			: null
	);
	const presetUuid = $derived(preset?.uuid ?? null);
	const ready = $derived(session?.status === 'connected' && !session.loading.visible);
	const history = $derived(session?.currentHistoryStateId);

	let manualPreset = $state<string | null>(null);
	let action = $state<symbol | null>(null);
	let feedback = $state('');
	let warnings = $state<string[]>([]);
	let issue = $state('');
	let inspectionIssue = $state('');
	let inspection = $state.raw<PresetInspection | null>(null);
	let progress = $state<number | null>(null);
	let loadingPage = $state(false);
	let showDetails = $state(false);

	$effect(() => {
		void session?.projectGeneration;
		lastGroup = null;
		lastPreset = null;
		action = null;
	});
	$effect(() => {
		if (selectedGroup) lastGroup = selectedGroup.uuid;
		if (selectionPreset) lastPreset = selectionPreset.uuid;
	});
	$effect(() => {
		void presetUuid;
		void session?.projectGeneration;
		manualPreset = null;
		feedback = '';
		warnings = [];
		issue = '';
		showDetails = false;
	});

	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const id = presetUuid;
		void history;
		void owner?.snapshotGeneration;
		let cancelled = false;
		inspection = null;
		inspectionIssue = '';
		loadingPage = false;
		if (visible && ready && owner && id) {
			void inspectPreset<'preset'>(owner, {
				kind: 'preset',
				preset: id,
				after: null,
				limit: 32
			}).then(
				(result) => {
					if (!cancelled && currentPresetProject(owner, generation)) inspection = result;
				},
				(error) => {
					if (!cancelled && currentPresetProject(owner, generation))
						inspectionIssue = message(error);
				}
			);
		}
		return () => {
			cancelled = true;
		};
	});

	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const id = presetUuid;
		void history;
		void action;
		let cancelled = false;
		let timer: ReturnType<typeof setTimeout> | undefined;
		progress = null;
		if (visible && ready && owner && id) {
			const poll = async () => {
				try {
					const update = await inspectPreset<'progress'>(owner, { kind: 'progress', preset: id });
					if (cancelled || !currentPresetProject(owner, generation)) return;
					progress = update.elapsedFraction;
					if (progress !== null) timer = setTimeout(poll, 120);
				} catch {
					if (!cancelled) progress = null;
				}
			};
			void poll();
		}
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	function message(error: unknown): string {
		return error instanceof Error ? error.message : String(error);
	}

	function inspectGroup(uuid: string) {
		const next = groups.find((candidate) => candidate.uuid === uuid);
		if (!next) return;
		lastGroup = next.uuid;
		session?.selectNode(next.node_id, 'REPLACE');
	}

	async function moreTargets() {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const prior = inspection;
		if (!owner || !prior?.next || loadingPage) return;
		loadingPage = true;
		inspectionIssue = '';
		try {
			const page = await inspectPreset<'preset'>(owner, {
				kind: 'preset',
				preset: prior.preset,
				after: prior.next,
				limit: 32
			});
			if (inspection === prior && currentPresetProject(owner, generation)) {
				loadingPage = false;
				inspection = { ...page, rows: [...prior.rows, ...page.rows] };
			}
		} catch (error) {
			if (inspection === prior && currentPresetProject(owner, generation)) {
				loadingPage = false;
				inspectionIssue = message(error);
			}
		}
	}

	async function run(edit: UiPresetEdit) {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const id = presetUuid;
		if (!owner || !ready || !id || action) return;
		const token = Symbol();
		action = token;
		issue = '';
		feedback = '';
		warnings = [];
		try {
			const result = await editPreset(owner, edit);
			if (!currentPresetProject(owner, generation) || presetUuid !== id) return;
			if (result.kind === 'captured') {
				manualPreset = null;
				warnings = result.warnings;
				feedback = `${result.written} captured${result.inherited ? ` · ${result.inherited} inherited` : ''}`;
			} else if (result.kind === 'recalled') {
				warnings = result.warnings;
				feedback = `${result.parameters} parameters recalled`;
			}
		} catch (error) {
			if (currentPresetProject(owner, generation) && presetUuid === id) issue = message(error);
		} finally {
			if (action === token) action = null;
		}
	}

	function capture(mode: UiPresetCaptureMode) {
		if (presetUuid) void run({ kind: 'capture', preset: presetUuid, mode });
	}

	function recall(mode: UiPresetRecallMode) {
		if (presetUuid) void run({ kind: 'recall', preset: presetUuid, mode, scope: { kind: 'all' } });
	}
</script>

<section class="preset-manager" aria-label="Preset Manager" data-panel-id={panelId}>
	{#if manager}
		<div class="group-controls">
			<label for={`${panelId}-preset-group`}>Group</label>
			<select
				id={`${panelId}-preset-group`}
				value={group?.uuid ?? ''}
				disabled={!ready || !groups.length}
				onchange={(event) => inspectGroup(event.currentTarget.value)}>
				{#each groups as option (option.uuid)}
					<option value={option.uuid}>{option.meta.label}</option>
				{:else}
					<option value="">No groups</option>
				{/each}
			</select>
			<div title="Add to Preset Manager"><NodeAddButton node={manager} disabled={!ready} /></div>
			{#if group}
				<button type="button" onclick={() => group && inspectGroup(group.uuid)}
					>Group settings</button>
			{/if}
			{#if session}
				<button
					type="button"
					aria-pressed={session.presetPreview.enabled}
					onclick={() => session?.presetPreview.setEnabled(!session.presetPreview.enabled)}
					>Preview on hover</button>
			{/if}
		</div>
		{#if presetFolder && memberFolder}
			<div class="collections">
				<section class="collection" aria-label="Presets">
					<h3>Presets</h3>
					<ManagerListPanel
						managerNode={presetFolder}
						isTreeNode={isPresetNode}
						canRenderNodeChildren={isPresetNode}
						rowSupplementComponent={PresetRowPreview}
						createDisabled={!ready}
						searchPlaceholder="Search presets"
						addButtonTitle="Add preset"
						emptyMessage="Add a preset to capture this group." />
				</section>
				<section class="collection" aria-label="Members">
					<h3>Members</h3>
					<ManagerListPanel
						managerNode={memberFolder}
						isTreeNode={isPresetMember}
						createDisabled={!ready}
						searchPlaceholder="Search members"
						addButtonTitle="Add member"
						emptyMessage="Add a member and assign its Source in the Inspector." />
				</section>
			</div>
		{/if}
		{#if preset && session}
			<div class="preset-controls">
				<div class="preset-heading">
					<strong>{preset.meta.label}</strong>
					{#if inspection}
						<span
							>{inspection.localCount === 0
								? 'No local state captured'
								: `${inspection.localCount} local entries`}</span>
						{#if inspection.conflictCount || inspection.unresolvedCount}
							<span class="warning" role="status"
								>{inspection.conflictCount} conflicts · {inspection.unresolvedCount} unavailable slots</span>
						{/if}
					{/if}
				</div>
				<div class="actions" aria-label="Capture">
					<button
						type="button"
						disabled={!ready || !!action}
						onclick={() => capture({ kind: 'includeAll' })}>Include All</button>
					<button
						type="button"
						disabled={!ready || !!action}
						onclick={() => capture({ kind: 'changedOnly' })}>Changed Only</button>
					<button
						type="button"
						disabled={!ready || !!action}
						aria-expanded={manualPreset === presetUuid}
						onclick={() => {
							manualPreset = manualPreset === presetUuid ? null : presetUuid;
						}}>Manual Selection</button>
					<button
						type="button"
						disabled={!ready || !!action || !inspection?.localCount}
						onclick={() => capture({ kind: 'update' })}>Update</button>
				</div>
				{#if manualPreset !== null && manualPreset === presetUuid}
					{#key manualPreset}
						<PresetCaptureSelection
							{session}
							preset={manualPreset}
							{members}
							disabled={!ready || !!action}
							onCapture={capture}
							onClose={() => {
								manualPreset = null;
							}} />
					{/key}
				{/if}
				<div class="actions" aria-label="Recall">
					<button type="button" disabled={!ready || !!action} onclick={() => recall('immediate')}
						>Recall Now</button>
					<button type="button" disabled={!ready || !!action} onclick={() => recall('timed')}
						>Timed Recall</button>
					{#if inspection}<span>{inspection.durationSeconds} s</span>{/if}
					{#if progress !== null}<progress max="1" value={progress} aria-label="Transition progress"
						></progress
						>{/if}
				</div>
				{#if feedback}<p role="status">{feedback}</p>{/if}
				{#if issue || inspectionIssue}<p class="warning" role="alert">
						{issue || inspectionIssue}
					</p>{/if}
				{#if warnings.length}
					<ul class="warning" aria-label="Preset warnings">
						{#each warnings as warning}<li>{warning}</li>{/each}
					</ul>
				{/if}
				{#if inspection?.rows.length}
					<details
						open={showDetails}
						ontoggle={(event) => {
							showDetails = event.currentTarget.open;
						}}>
						<summary>Resolved targets</summary>
						<ul class="target-list">
							{#each inspection.rows as row (`${row.target.node}/${row.target.aspect ?? ''}`)}
								<li>
									<span>{row.label}</span>
									<span
										>{row.origin.preset !== preset.uuid
											? `Inherited · ${row.state}`
											: row.state}</span>
									{#if row.missingTarget}<span class="warning">Missing target</span>{/if}
									{#if row.conflicts.length}
										<span class="warning"
											>{row.origin.memberLabel} wins over {row.conflicts
												.map((origin) => origin.memberLabel)
												.join(', ')}</span>
									{/if}
								</li>
							{/each}
						</ul>
						{#if inspection.next}<button type="button" disabled={loadingPage} onclick={moreTargets}
								>More targets</button
							>{/if}
					</details>
				{/if}
			</div>
		{/if}
	{:else}
		<p class="empty">This project does not have a Preset Manager.</p>
	{/if}
</section>

<style>
	.preset-manager {
		display: flex;
		flex-direction: column;
		block-size: 100%;
		min-inline-size: 0;
		min-block-size: 0;
		font-size: 0.8rem;
	}
	.group-controls,
	.actions,
	.preset-heading {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}
	.group-controls,
	.preset-controls {
		padding: 0.5rem;
		border-block-end: 1px solid var(--gc-color-divider, #555);
	}
	.group-controls select {
		flex: 1 1 8rem;
		min-inline-size: 0;
	}
	.collections {
		flex: 1;
		min-block-size: 6rem;
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
	}
	.collection {
		min-block-size: 0;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
	}
	.collection + .collection {
		border-inline-start: 1px solid var(--gc-color-divider, #555);
	}
	.collection h3 {
		margin: 0.45rem 0.5rem 0;
		font-size: inherit;
	}
	.preset-controls {
		display: grid;
		gap: 0.45rem;
		border-block-start: 1px solid var(--gc-color-divider, #555);
		max-block-size: 65%;
		overflow: auto;
	}
	.preset-heading span {
		opacity: 0.82;
	}
	button,
	select {
		font: inherit;
		color: inherit;
		background: var(--gc-color-control-bg, #303541);
		border: 1px solid var(--gc-color-divider, #555);
		border-radius: 0.25rem;
		padding: 0.18rem 0.4rem;
	}
	button:not(:disabled),
	select:not(:disabled),
	summary {
		cursor: pointer;
	}
	button:disabled,
	select:disabled {
		opacity: 0.55;
	}
	button[aria-pressed='true'] {
		border-color: var(--gc-preset-preview-local, #65d6e1);
	}
	progress {
		inline-size: min(7rem, 100%);
	}
	p,
	ul {
		margin: 0;
	}
	ul {
		padding-inline-start: 1.2rem;
	}
	.target-list {
		max-block-size: 12rem;
		overflow: auto;
	}
	.target-list li {
		padding-block: 0.15rem;
		overflow-wrap: anywhere;
	}
	.target-list li span + span::before {
		content: ' · ';
	}
	.warning {
		color: var(--gc-color-warning, #f7bd63);
	}
	.empty {
		padding: 0.6rem;
	}
</style>
