<script lang="ts">
	import { prefersReducedMotion } from 'svelte/motion';
	import { slide } from 'svelte/transition';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import {
		readPanelPersistedState,
		writePanelPersistedState
	} from '../../../dockview/panel-persistence';
	import type { UiPresetCaptureMode } from '../../../generated/rust_protocol/UiPresetCaptureMode';
	import { appState } from '../../../store/workbench.svelte';
	import viewIcon from '../../../style/icons/preset/preview.svg';
	import membersIcon from '../../../style/icons/node/manager.svg';
	import type { UiNodeDto } from '../../../types';
	import ManagerListPanel from '../manager/ManagerListPanel.svelte';
	import PresetCaptureSelection from './PresetCaptureSelection.svelte';
	import PresetMemberList from './PresetMemberList.svelte';
	import PresetNavigation from './PresetNavigation.svelte';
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
	import { presetSave } from './preset-save.svelte';

	let { panelId, panelApi, params }: PanelProps = $props();
	const memberPaneId = $props.id();
	const minMemberWidth = 20;
	const maxMemberWidth = 80;
	const clampMemberWidth = (width: number) =>
		Math.min(maxMemberWidth, Math.max(minMemberWidth, Math.round(width)));
	function readMemberWidth(params: PanelState['params']) {
		const { memberWidth } = readPanelPersistedState<{ memberWidth?: number }>(params);
		return typeof memberWidth === 'number' && Number.isFinite(memberWidth)
			? clampMemberWidth(memberWidth)
			: 45;
	}

	let showMembers = $derived(params.showMembers === true);
	let memberWidth = $derived(readMemberWidth(params));
	let visible = $state(false);
	let collections = $state<HTMLDivElement>();
	let resize = $state.raw<{ pointer: number; x: number; width: number; start: number; rtl: boolean }>();
	export function setPanelState(next: PanelState): void {
		showMembers = next.params.showMembers === true;
		if (!resize) memberWidth = readMemberWidth(next.params);
	}

	function startResize(event: PointerEvent & { currentTarget: HTMLDivElement }) {
		if (event.button !== 0 || resize || !collections) return;
		const width = collections.getBoundingClientRect().width;
		if (!width) return;
		event.preventDefault();
		resize = {
			pointer: event.pointerId,
			x: event.clientX,
			width,
			start: memberWidth,
			rtl: getComputedStyle(collections).direction === 'rtl'
		};
		event.currentTarget.focus();
		event.currentTarget.setPointerCapture(event.pointerId);
	}

	function moveResize(event: PointerEvent) {
		if (resize?.pointer !== event.pointerId) return;
		const delta = ((resize.x - event.clientX) / resize.width) * 100;
		memberWidth = clampMemberWidth(resize.start + (resize.rtl ? -delta : delta));
	}

	function finishResize(event: PointerEvent, save: boolean) {
		if (resize?.pointer !== event.pointerId) return;
		const start = resize.start;
		resize = undefined;
		if (save) writePanelPersistedState(panelApi, { memberWidth });
		else memberWidth = start;
	}

	function resizeKey(event: KeyboardEvent & { currentTarget: HTMLDivElement }) {
		const direction = getComputedStyle(event.currentTarget).direction === 'rtl' ? -1 : 1;
		let next: number;
		switch (event.key) {
			case 'ArrowLeft':
				next = memberWidth + direction * 5;
				break;
			case 'ArrowRight':
				next = memberWidth - direction * 5;
				break;
			case 'Home':
				next = minMemberWidth;
				break;
			case 'End':
				next = maxMemberWidth;
				break;
			default:
				return;
		}
		event.preventDefault();
		memberWidth = clampMemberWidth(next);
		writePanelPersistedState(panelApi, { memberWidth });
	}
	$effect(() =>
		panelApi.observeVisibility((value) => {
			visible = value;
		})
	);
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const manager = $derived(presetManagerNode(graph));
	const selected = $derived(session?.getFirstSelectedNode());
	const selectedGroup = $derived(presetAncestor(graph, selected, PRESET_GROUP_TYPE));
	const selectedSubject = $derived(
		selectedGroup ? (presetAncestor(graph, selected, PRESET_TYPE) ?? selectedGroup) : undefined
	);
	let lastSubject = $state.raw<{
		owner: NonNullable<typeof session>;
		generation: number | null;
		uuid: string;
	}>();
	$effect(() => {
		if (session && selectedSubject) {
			lastSubject = { owner: session, generation: session.projectGeneration, uuid: selectedSubject.uuid };
		} else if (lastSubject?.owner !== session || lastSubject?.generation !== session?.projectGeneration) {
			lastSubject = undefined;
		}
	});
	const subject = $derived(
		selectedSubject ??
			(lastSubject && lastSubject.owner === session && lastSubject.generation === session?.projectGeneration
				? graph?.nodesById.getByUuid(lastSubject.uuid)
				: undefined)
	);
	const group = $derived(presetAncestor(graph, subject, PRESET_GROUP_TYPE));
	const preset = $derived(subject?.node_type === PRESET_TYPE ? subject : null);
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

<section class="preset-manager" aria-label="Presets" data-panel-id={panelId}>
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
			<PresetNavigation {manager} />
		</div>
		<div class="collections" bind:this={collections}>
			<div class="tree">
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
			</div>
			{#if showMembers && visible}
				<div
					class="member-pane"
					style:inline-size={`${memberWidth}%`}
					transition:slide={{ axis: 'x', duration: prefersReducedMotion.current ? 0 : 160 }}>
					<!-- The splitter is a focusable range separator with arrow-key support. -->
					<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
					<div
						class="member-sash"
						class:resizing={!!resize}
						role="separator"
						tabindex="0"
						aria-label="Resize Members pane"
						aria-controls={memberPaneId}
						aria-orientation="vertical"
						aria-valuemin={minMemberWidth}
						aria-valuemax={maxMemberWidth}
						aria-valuenow={memberWidth}
						aria-valuetext={`${memberWidth}% for members`}
						onpointerdown={startResize}
						onpointermove={moveResize}
						onpointerup={(event) => {
							moveResize(event);
							finishResize(event, true);
						}}
						onpointercancel={(event) => finishResize(event, false)}
						onlostpointercapture={(event) => finishResize(event, true)}
						onkeydown={resizeKey}></div>
					<aside class="members" aria-label="Members" id={memberPaneId}>
						{#if memberRoot && group}
							{@const heading = preset ? `${group.meta.label} / ${preset.meta.label}` : group.meta.label}
							<h2 class="members-heading" title={heading}>{heading}</h2>
							{#key group.uuid}
								<PresetMemberList
									root={memberRoot}
									{group}
									{preset}
									mode={preset ? 'preset' : 'group'} />
							{/key}
						{/if}
					</aside>
				</div>
			{/if}
		</div>
	{:else}
		<p>This project does not have a Presets node.</p>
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
	.toolbar {
		align-items: center;
		flex-wrap: wrap;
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
		flex: 1 1 0;
	}
	.member-pane {
		display: flex;
		flex: 0 0 auto;
		min-inline-size: 0;
	}
	.member-sash {
		display: grid;
		place-items: center;
		flex: 0 0 0.45rem;
		touch-action: none;
		cursor: col-resize;
	}
	.member-sash::before {
		content: '';
		block-size: 100%;
		inline-size: 1px;
		background: color-mix(in srgb, currentColor 18%, transparent);
	}
	.member-sash:hover::before,
	.member-sash:focus-visible::before,
	.member-sash.resizing::before {
		inline-size: 2px;
		background: var(--gc-color-focus);
	}
	.members {
		flex: 1 1 0;
		min-inline-size: 0;
		overflow: auto;
		background: color-mix(in srgb, currentColor 3%, transparent);
	}
	.members-heading {
		position: sticky;
		inset-block-start: 0;
		z-index: 1;
		margin: 0;
		padding: 0.4rem 0.6rem;
		background: var(--gc-color-header);
		font-size: 0.8rem;
		font-weight: 600;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	dialog {
		background: var(--gc-color-background, #20232a);
		color: var(--gc-color-text);
		border: 1px solid var(--gc-color-divider);
		max-width: min(36rem, 95vw);
	}
</style>
