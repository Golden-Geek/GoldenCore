<script lang="ts">
	import { prefersReducedMotion } from 'svelte/motion';
	import { slide } from 'svelte/transition';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import type { UiPresetCaptureMode } from '../../../generated/rust_protocol/UiPresetCaptureMode';
	import { appState } from '../../../store/workbench.svelte';
	import viewIcon from '../../../style/icons/preset/preview.svg';
	import membersIcon from '../../../style/icons/node/manager.svg';
	import type { UiNodeDto } from '../../../types';
	import ManagerListPanel from '../manager/ManagerListPanel.svelte';
	import PresetCaptureSelection from './PresetCaptureSelection.svelte';
	import PresetMemberList from './PresetMemberList.svelte';
	import PresetRowPreview from './PresetRowPreview.svelte';
	import {
		isPresetMember,
		isPresetNode,
		presetAncestor,
		presetChildren,
		presetManagerNode,
		presetMemberRows,
		PRESET_GROUP_TYPE,
		PRESET_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';
	import { presetLoadProgress } from './preset-load-progress.svelte';
	import { presetSave } from './preset-save.svelte';

	let { panelId, panelApi, params }: PanelProps = $props();
	let showMembers = $derived(params.showMembers === true);
	let visible = $state(false);
	export function setPanelState(next: PanelState): void {
		showMembers = next.params.showMembers === true;
	}
	$effect(() =>
		panelApi.observeVisibility((value) => {
			visible = value;
		})
	);
	const session = $derived(appState.session);
	$effect(() => (visible && session ? presetLoadProgress(session).observe() : undefined));
	const graph = $derived(session?.graph.state ?? null);
	const manager = $derived(presetManagerNode(graph));
	const selected = $derived(session?.getFirstSelectedNode());
	const group = $derived(presetAncestor(graph, selected, PRESET_GROUP_TYPE));
	const preset = $derived(presetAncestor(graph, selected, PRESET_TYPE));
	const memberRoot = $derived(
		presetChildren(graph, group).find((child) => child.decl_id === 'members')
	);
	const request = $derived(presetSave.request);
	const savePreset = $derived(request ? graph?.nodesById.getByUuid(request.preset) : null);
	const saveGroup = $derived(presetAncestor(graph, savePreset, PRESET_GROUP_TYPE));
	const saveRoot = $derived(
		presetChildren(graph, saveGroup).find((child) => child.decl_id === 'members')
	);
	const saveMembers = $derived(
		presetMemberRows(graph, saveRoot)
			.map(({ node }) => node)
			.filter(isPresetMember)
	);
	let dialog = $state<HTMLDialogElement>();
	let localCount = $state<number | null>(null);
	let manual = $state(false);
	let pending = $state(false);
	let issue = $state('');
	const treeNode = (node: UiNodeDto | null): node is UiNodeDto =>
		node?.node_type === PRESET_GROUP_TYPE || isPresetNode(node);
	const childrenVisible = (node: UiNodeDto) => node.decl_id === 'presets' || treeNode(node);

	$effect(() => {
		const value = request;
		localCount = null;
		manual = false;
		pending = false;
		issue = '';
		if (
			!value ||
			!session ||
			!currentPresetProject(value.session, value.generation) ||
			!savePreset
		) {
			dialog?.close();
			return;
		}
		if (dialog && !dialog.open) dialog.showModal();
		void inspectPreset(value.session, {
			kind: 'preset',
			preset: value.preset,
			after: null,
			limit: 1
		})
			.then((result) => {
				if (presetSave.request === value) localCount = result.localCount;
			})
			.catch((error) => {
				if (presetSave.request === value) issue = String(error);
			});
	});

	async function save(mode: UiPresetCaptureMode) {
		const value = request;
		if (!value || pending || !currentPresetProject(value.session, value.generation)) return;
		pending = true;
		issue = '';
		try {
			const result = await editPreset(value.session, {
				kind: 'capture',
				preset: value.preset,
				mode
			});
			if (!currentPresetProject(value.session, value.generation) || presetSave.request !== value)
				return;
			if (result.kind === 'captured')
				for (const warning of result.warnings)
					value.session.appendUiLogRecord('warning', 'preset', warning);
			presetSave.request = null;
		} catch (error) {
			if (presetSave.request === value) issue = String(error);
		} finally {
			if (presetSave.request === value) pending = false;
		}
	}
</script>

<section class="preset-manager" aria-label="Preset Manager" data-panel-id={panelId}>
	{#if manager}
		<div class="toolbar">
			<button
				type="button"
				aria-label="Show members"
				title="Show members"
				aria-pressed={showMembers}
				onclick={() => {
					showMembers = !showMembers;
					panelApi.updateParams({ ...panelApi.getParams(), showMembers });
				}}><img src={membersIcon} alt="" /></button>
			{#if session}
				<button
					type="button"
					aria-label="Preview on hover"
					title="Preview on hover"
					aria-pressed={session.presetPreview.enabled}
					onclick={() => session?.presetPreview.setEnabled(!session.presetPreview.enabled)}>
					<img src={viewIcon} alt="" />
				</button>
			{/if}
		</div>
		<div class="collections">
			<section class="tree" aria-label="Presets">
				<ManagerListPanel
					managerNode={manager}
					isTreeNode={treeNode}
					canRenderNodeChildren={childrenVisible}
					rowSupplementComponent={PresetRowPreview}
					addItems={manager.creatable_user_items?.filter(
						(item) => item.node_type === PRESET_GROUP_TYPE
					)}
					addButtonTitle="Add preset group"
					searchPlaceholder="Search presets"
					emptyMessage="Add a preset group to get started." />
			</section>
			{#if showMembers && visible}
				<aside
					class="members"
					aria-label="Members"
					transition:slide={{ axis: 'x', duration: prefersReducedMotion.current ? 0 : 160 }}>
					{#if memberRoot && group}
						{#key group.uuid}
							<PresetMemberList
								root={memberRoot}
								{group}
								{preset}
								mode={preset ? 'preset' : 'group'} />
						{/key}
					{/if}
				</aside>
			{/if}
		</div>
	{:else}
		<p>This project does not have a Preset Manager.</p>
	{/if}
</section>

<dialog
	bind:this={dialog}
	aria-label="Save preset"
	oncancel={(event) => {
		event.preventDefault();
		presetSave.request = null;
	}}>
	{#if request && savePreset}
		<h3>Save to {savePreset.meta.label}</h3>
		{#if localCount === 0}<p>This preset is empty.</p>{/if}
		<div class="actions">
			<button type="button" disabled={pending} onclick={() => save({ kind: 'includeAll' })}
				>Include All</button>
			<button type="button" disabled={pending} onclick={() => save({ kind: 'changedOnly' })}
				>Changed Only</button>
			<button
				type="button"
				disabled={pending}
				onclick={() => {
					manual = !manual;
				}}>Manual Selection</button>
			<button
				type="button"
				onclick={() => {
					presetSave.request = null;
				}}>Cancel</button>
		</div>
		{#if manual}
			<PresetCaptureSelection
				session={request.session}
				preset={request.preset}
				members={saveMembers}
				disabled={pending}
				onCapture={save}
				onClose={() => {
					manual = false;
				}} />
		{/if}
		{#if issue}<p role="alert">{issue}</p>{/if}
	{/if}
</dialog>

<style>
	.preset-manager,
	.tree {
		display: flex;
		flex-direction: column;
		min-block-size: 0;
		min-inline-size: 0;
	}
	.preset-manager {
		block-size: 100%;
	}
	.toolbar,
	.actions {
		display: flex;
		gap: 0.3rem;
		padding: 0.3rem;
	}
	.toolbar button {
		display: grid;
		place-items: center;
		padding: 0.25rem;
	}
	img {
		width: 1rem;
		height: 1rem;
	}
	button[aria-pressed='true'] {
		background: var(--gc-color-control-bg, #343c4a);
	}
	.toolbar button {
		border: 0;
		border-radius: 0.45rem;
		filter: saturate(0.25);
	}
	.toolbar button[aria-pressed='false'] {
		background: transparent;
		opacity: 0.8;
	}
	.collections {
		display: flex;
		flex: 1;
		min-height: 0;
	}
	.tree {
		flex: 1 1 55%;
	}
	.members {
		inline-size: 45%;
		min-inline-size: 0;
		overflow: auto;
		border-inline-start: 1px solid color-mix(in srgb, currentColor 14%, transparent);
		background: color-mix(in srgb, currentColor 3%, transparent);
		margin-inline-start: 0.2rem;
	}
	dialog {
		background: var(--gc-color-background, #20232a);
		color: var(--gc-color-text);
		border: 1px solid var(--gc-color-divider);
		max-width: min(36rem, 95vw);
	}
</style>
