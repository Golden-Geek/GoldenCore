<script lang="ts">
	import Arrow from '../../common/Arrow.svelte';
	import NodeWarningBadge from '../../common/NodeWarningBadge.svelte';
	import plusIcon from '../../../style/icons/preset/plus.svg';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { fromRustParamValue, toRustParamValue } from '../../../transport/codecs/values';
	import type { UiNodeDto } from '../../../types';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import type { UiPresetSlotChoice } from '../../../generated/rust_protocol/UiPresetSlotChoice';
	import { formatParamValue } from '../dashboard/dashboard-model';
	import PresetValueControl from './PresetValueControl.svelte';
	import PresetLoadMode from './PresetLoadMode.svelte';
	import ParameterInspector from '../inspector/ParameterInspector.svelte';
	import {
		presetAncestor,
		presetChildren,
		presetMemberSetting,
		presetMemberInterpolates,
		presetMemberState,
		presetValueControl,
		PRESET_GROUP_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';
	import { untrack } from 'svelte';

	let {
		member,
		preset = null,
		mode,
		cell,
		addToPreset,
		addDisabled = false,
		oncontextmenu,
		hasLocalOptions = false
	}: {
		member: UiNodeDto;
		preset?: UiNodeDto | null;
		mode: 'group' | 'preset' | 'preview';
		cell?: UiPresetMatrixCell;
		addToPreset?: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
		addDisabled?: boolean;
		oncontextmenu?: (event: MouseEvent) => void;
		hasLocalOptions?: boolean;
	} = $props();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const source = $derived(
		presetChildren(graph, member).find((child) => child.decl_id === 'source')
	);
	const warnings = $derived(source ? session?.getNodeVisibleWarnings(source.node_id) : null);
	const sourceParam = $derived.by(() => {
		const reference = source?.data.kind === 'parameter' ? source.data.param.value : null;
		const target =
			reference?.kind === 'reference' ? graph?.nodesById.getByUuid(reference.uuid) : null;
		return target?.data.kind === 'parameter' ? target : null;
	});
	const origin = $derived(
		cell?.origin?.preset ? graph?.nodesById.getByUuid(cell.origin.preset) : null
	);
	const inherited = $derived(!!origin && !cell?.local);
	const local = $derived(!!cell?.local || (hasLocalOptions && !inherited));
	const groupOnly = $derived(!!preset && !!cell && !cell.state && !hasLocalOptions);
	const localState = $derived(presetMemberState(graph, preset, member.uuid));
	const timing = $derived(presetMemberSetting(graph, preset, member, 'recall_mode'));
	const percentage = $derived(presetMemberSetting(graph, preset, member, 'recall_percentage'));
	const percentMode = $derived(
		timing?.node.data.kind === 'parameter' &&
			timing.node.data.param.value.kind === 'enum' &&
			timing.node.data.param.value.value === 'percentage'
	);
	const groupOptions = $derived(
		presetChildren(
			graph,
			presetChildren(graph, member).find((child) => child.decl_id === 'options')
		)
	);
	const options = $derived(
		groupOptions.flatMap((option) => {
			const setting = presetMemberSetting(graph, preset, member, option.decl_id, 'options');
			return setting ? [setting] : [];
		})
	);
	const captureFilters = $derived(
		mode === 'group'
			? presetChildren(
					graph,
					presetChildren(graph, member).find((child) => child.decl_id === 'capture_filters')
				)
			: []
	);
	const valueNode = $derived(
		cell?.target && origin ? presetValueControl(graph, origin, member.uuid, cell.target) : null
	);
	const value = $derived(mode === 'preview' ? (cell?.resolvedValue ?? cell?.value) : cell?.value);
	const visibleValue = $derived(value ? formatParamValue(fromRustParamValue(value)) : '');
	const valueCount = $derived(cell?.valueSlots ?? cell?.destinations ?? 0);
	let issue = $state('');
	let expanded = $state(false);
	let showOptions = $state(false);
	let showCaptureFilters = $state(false);
	let slots = $state.raw<UiPresetSlotChoice[]>([]);
	let slotCells = $state.raw<UiPresetMatrixCell[]>([]);
	let offset = $state(0);
	let total = $state(0);
	const groupUuid = $derived(presetAncestor(graph, member, PRESET_GROUP_TYPE)?.uuid);

	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const selected = preset?.uuid;
		const id = member.uuid;
		const group = groupUuid;
		const start = offset;
		void owner?.currentHistoryStateId;
		if (
			!expanded ||
			!owner ||
			!selected ||
			!group ||
			!untrack(() => currentPresetProject(owner, generation))
		)
			return;
		let disposed = false;
		void (async () => {
			const choices = await inspectPreset(owner, {
				kind: 'matrixSlots',
				preset: selected,
				member: id,
				offset: start,
				limit: 32
			});
			if (disposed || !currentPresetProject(owner, generation)) return;
			if (start > 0 && start >= choices.total) {
				offset = Math.max(0, Math.floor((choices.total - 1) / 32) * 32);
				return;
			}
			const values = await inspectPreset(owner, {
				kind: 'matrixCells',
				group,
				presets: [selected],
				rows: choices.rows.map((choice) => ({ member: id, target: choice.target }))
			});
			if (disposed || !currentPresetProject(owner, generation)) return;
			slots = choices.rows;
			slotCells = values.columns[0];
			total = choices.total;
		})().catch((error) => {
			if (!disposed) issue = String(error);
		});
		return () => {
			disposed = true;
		};
	});

	async function edit(operation: Parameters<typeof editPreset>[1]) {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		if (!owner || !currentPresetProject(owner, generation)) return;
		try {
			await editPreset(owner, operation);
		} catch (error) {
			if (currentPresetProject(owner, generation)) issue = String(error);
		}
	}
	function overrideValue() {
		if (!preset || !cell) return;
		if (cell.target && cell.value) {
			void edit({
				kind: 'setCell',
				preset: preset.uuid,
				slot: { member: member.uuid, target: cell.target },
				change: { kind: 'pin' }
			});
		} else {
			void edit({
				kind: 'capture',
				preset: preset.uuid,
				mode: { kind: 'manualSelection', members: [member.uuid], slots: [] }
			});
		}
	}
	function selectLoadMode(value: string) {
		return edit({
			kind: 'setMemberOption',
			preset: preset?.uuid ?? null,
			member: member.uuid,
			option: { kind: 'recallMode' },
			value: value === 'automatic' ? null : { Enum: value }
		});
	}
	function overridePercentage() {
		if (!preset || percentage?.node.data.kind !== 'parameter') return;
		void edit({
			kind: 'setMemberOption',
			preset: preset.uuid,
			member: member.uuid,
			option: { kind: 'recallPercentage' },
			value: toRustParamValue(percentage.node.data.param.value)
		});
	}
	function overrideOption(option: UiNodeDto) {
		if (!preset || option.data.kind !== 'parameter') return;
		void edit({
			kind: 'setMemberOption',
			preset: preset.uuid,
			member: member.uuid,
			option: { kind: 'provider', name: option.decl_id },
			value: toRustParamValue(option.data.param.value)
		});
	}

	function rowMenu(event: MouseEvent) {
		const node = localState ?? member;
		event.preventDefault();
		event.stopPropagation();
		openNodeContextMenu(node.node_id, event.clientX, event.clientY);
	}
</script>

<div
	class="row"
	role="group"
	data-local-context-menu={oncontextmenu ? '' : undefined}
	{oncontextmenu}
	class:inherited
	class:local
	class:group-only={groupOnly}
	title={groupOnly
		? 'Group member with no saved preset value'
		: inherited
			? 'Inherited from ' + origin?.meta.label
			: cell?.missing
				? 'Missing target'
				: local
					? 'Saved in this preset'
					: undefined}>
	{#if valueNode && mode !== 'group' && cell?.state !== 'excluded'}
		<ParameterInspector
			node={valueNode}
			level={1}
			order="solo"
			density="compact"
			labelOverride={member.meta.label}
			valueReadOnly={mode === 'preview' || inherited}
			showControlMode={false}
			{actions} />
	{:else if mode === 'group' && sourceParam}
		<ParameterInspector
			node={sourceParam}
			level={1}
			order="solo"
			density="compact"
			labelOverride={member.meta.label}
			valueReadOnly
			showValue={false}
			{actions} />
	{:else}
		<button
			class="name"
			type="button"
			data-local-context-menu
			oncontextmenu={oncontextmenu ? undefined : rowMenu}
			onclick={() => session?.selectNode((localState ?? member).node_id, 'REPLACE')}
			>{member.meta.label}</button>
		{#if mode !== 'group'}
			<div class="value">
				{#if cell?.state === 'excluded'}
					{#if preset && mode !== 'preview'}
						<button
							type="button"
							onclick={() =>
								void edit({
									kind: 'excludeMember',
									preset: preset!.uuid,
									member: member.uuid,
									excluded: false
								})}>Restore inheritance</button>
					{/if}
				{:else if cell?.declared && !cell.target && cell.valueSlots !== 0}
					<button
						class="value-count"
						type="button"
						aria-expanded={expanded}
						onclick={() => {
							expanded = !expanded;
						}}>
						{valueCount ? valueCount + (valueCount === 1 ? ' value' : ' values') : 'Values'}
					</button>
				{:else if visibleValue}<span>{visibleValue}</span>{/if}
			</div>
		{/if}
		{@render actions()}
	{/if}
</div>

{#snippet actions()}
	<NodeWarningBadge {warnings} />
	{#if mode !== 'group' && preset && cell?.target && sourceParam?.meta.can_be_disabled}
		<button
			class="icon"
			type="button"
			aria-label="Enabled preset slot"
			aria-expanded={expanded}
			title="Enabled preset slot"
			onclick={() => (expanded = !expanded)}>
			<Arrow direction={expanded ? 'down' : 'right'} color="currentColor" />
		</button>
	{/if}
	{#if addToPreset}
		<button
			class="icon"
			type="button"
			aria-label={'Add ' + member.meta.label + ' to preset'}
			title="Add to preset at current value"
			aria-haspopup={preset ? undefined : 'menu'}
			disabled={addDisabled}
			onclick={addToPreset}><img src={plusIcon} alt="" /></button>
	{/if}
	{#if inherited && mode !== 'preview' && cell?.state !== 'excluded'}
		<button
			class="icon"
			type="button"
			title="Override inherited value"
			aria-label="Override inherited value"
			onclick={overrideValue}><img src={plusIcon} alt="" /></button>
	{/if}
	{#if cell?.conflict}<span class="conflict" title={'Winner: ' + cell.conflict.memberLabel}>!</span
		>{/if}
	{#if timing && mode !== 'preview'}
		<PresetLoadMode
			member={member.meta.label}
			node={timing.node}
			inherited={timing.inherited}
			inherit={!!preset}
			interpolates={presetMemberInterpolates(graph, member)}
			select={selectLoadMode} />
	{/if}
	{#if captureFilters.length}
		<button
			type="button"
			aria-expanded={showCaptureFilters}
			onclick={() => {
				showCaptureFilters = !showCaptureFilters;
			}}>Capture Filters</button>
	{/if}
	{#if mode !== 'preview' && options.length}
		<button
			type="button"
			aria-expanded={showOptions}
			onclick={() => {
				showOptions = !showOptions;
			}}>Options</button>
	{/if}
{/snippet}
{#if mode !== 'preview' && percentMode && percentage}
	<div class="detail">
		<span>Set at %</span><PresetValueControl
			node={percentage.node}
			readOnly={percentage.inherited} />
		{#if percentage.inherited}
			<button
				class="icon"
				type="button"
				aria-label="Override percentage"
				title="Override percentage"
				onclick={overridePercentage}><img src={plusIcon} alt="" /></button>
		{/if}
	</div>
{/if}
{#if showCaptureFilters}
	{#each captureFilters as filter (filter.node_id)}
		<div class="detail" role="group" aria-label={filter.meta.label}>
			<span>{filter.meta.label}</span>
			<PresetValueControl node={filter} />
		</div>
	{/each}
{/if}
{#if showOptions}
	{#each options as option (option.node.decl_id)}
		<div class="detail">
			<span>{option.node.meta.label}</span>
			<PresetValueControl node={option.node} readOnly={option.inherited} />
			{#if option.inherited}
				<button
					class="icon"
					type="button"
					aria-label={'Override ' + option.node.meta.label}
					title={'Override ' + option.node.meta.label}
					onclick={() => overrideOption(option.node)}><img src={plusIcon} alt="" /></button>
			{/if}
		</div>
	{/each}
{/if}
{#if expanded && mode !== 'group' && cell?.valueSlots !== 0}
	{#each slots as slot, index (JSON.stringify(slot.target))}
		{@const state = slotCells[index]}
		{@const owner = state?.origin?.preset ? graph?.nodesById.getByUuid(state.origin.preset) : null}
		{@const editor = owner ? presetValueControl(graph, owner, member.uuid, slot.target) : null}
		{@const canSave =
			mode === 'preset' && cell?.valueSlots != null && state?.declared && !state.state}
		{#if state?.state || canSave}
			<div class="detail">
				<span>{slot.label}</span>
				{#if editor}<PresetValueControl
						node={editor}
						readOnly={mode === 'preview' || !state.local} />
				{:else if state.value}<span>{formatParamValue(fromRustParamValue(state.value))}</span>{/if}
				{#if preset && canSave}
					<button
						class="icon"
						type="button"
						aria-label={'Save ' + slot.label}
						title={'Save ' + slot.label}
						onclick={() =>
							void edit({
								kind: 'capture',
								preset: preset!.uuid,
								mode: {
									kind: 'manualSelection',
									members: [],
									slots: [{ member: member.uuid, target: slot.target }]
								}
							})}>
						<img src={plusIcon} alt="" />
					</button>
				{/if}
				{#if preset && state.value && !state.local}
					<button
						class="icon"
						type="button"
						aria-label={'Override ' + slot.label}
						title="Override inherited value"
						onclick={() =>
							void edit({
								kind: 'setCell',
								preset: preset!.uuid,
								slot: { member: member.uuid, target: slot.target },
								change: { kind: 'pin' }
							})}>
						<img src={plusIcon} alt="" />
					</button>
				{/if}
			</div>
		{/if}
	{/each}
	{#if offset > 0}<button
			type="button"
			onclick={() => {
				offset -= 32;
			}}>Previous</button
		>{/if}
	{#if offset + 32 < total}<button
			type="button"
			onclick={() => {
				offset += 32;
			}}>More</button
		>{/if}
{/if}
{#if issue}<p role="alert">{issue}</p>{/if}

<style>
	.row,
	.detail {
		display: flex;
		align-items: center;
		gap: 0.3rem;
		min-width: 0;
		min-height: 1.65rem;
	}
	.row {
		border-inline-start: 2px solid transparent;
		padding-inline-start: 0.25rem;
	}
	.row > :global(.parameter-inspector) {
		flex: 1;
		min-inline-size: 0;
	}
	.row :global(.parameter-inspector.density-compact .firstline) {
		grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr);
	}
	.row :global(.parameter-inspector.density-compact .parameter-controls) {
		grid-column: 2;
	}
	.row.local {
		border-inline-start-color: var(--gc-preset-preview-local, #65d6e1);
	}
	.row.inherited {
		border-inline-start-color: var(--gc-preset-preview-inherited, #bd9cf2);
	}
	.row.group-only {
		border-inline-start-color: color-mix(in srgb, currentColor 28%, transparent);
	}
	.name {
		flex: 1;
		text-align: start;
		min-width: 0;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.name,
	.icon {
		background: transparent;
		border: 0;
		color: inherit;
	}
	.icon {
		padding: 0.2rem;
		display: grid;
		place-items: center;
	}
	img {
		width: 0.9rem;
		height: 0.9rem;
	}
	.value {
		flex: 1;
		min-width: 0;
		max-width: 50%;
	}
	.value:has(.value-count) {
		flex: none;
		max-width: none;
	}
	.value-count {
		white-space: nowrap;
	}
	.detail {
		margin-inline-start: 0.7rem;
	}
	.detail > span {
		flex: 1;
	}
	.conflict {
		color: var(--gc-color-warning, #e6b560);
	}
</style>
