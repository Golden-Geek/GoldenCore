<script lang="ts">
	import ContextMenu from '../../common/ContextMenu.svelte';
	import NodeWarningBadge from '../../common/NodeWarningBadge.svelte';
	import type { ContextMenuItem } from '../../common/context-menu';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import type { UiPresetOptionValue } from '../../../generated/rust_protocol/UiPresetOptionValue';
	import type { UiPresetSlotChoice } from '../../../generated/rust_protocol/UiPresetSlotChoice';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import settingsIcon from '../../../style/icons/settings.svg';
	import { fromRustParamValue, toRustParamValue } from '../../../transport/codecs/values';
	import type { ParamValue, UiNodeDto } from '../../../types';
	import { formatParamValue } from '../dashboard/dashboard-model';
	import ParameterDraftEditor from '../inspector/parameters/ParameterDraftEditor.svelte';
	import { presetAncestor, presetChildren, PRESET_GROUP_TYPE } from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let {
		member,
		preset = null,
		mode,
		cell = undefined
	}: {
		member: UiNodeDto;
		preset?: UiNodeDto | null;
		mode: 'group' | 'preset' | 'preview';
		cell?: UiPresetMatrixCell;
	} = $props();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const source = $derived(
		presetChildren(graph, member).find((child) => child.decl_id === 'source')
	);
	const warnings = $derived(source ? session?.getNodeVisibleWarnings(source.node_id) : null);
	const typedTarget = $derived(cell?.target ? graph?.nodesById.getByUuid(cell.target.node) : null);
	const displayedValue = $derived(
		mode === 'preview' ? (cell?.resolvedValue ?? cell?.value) : cell?.value
	);
	const value = $derived(displayedValue ? fromRustParamValue(displayedValue) : null);
	const origin = $derived(
		cell?.origin?.preset ? graph?.nodesById.getByUuid(cell.origin.preset) : null
	);
	const status = $derived(
		cell?.missing
			? 'Missing'
			: cell?.state === 'excluded'
				? 'Excluded'
				: cell?.state
					? cell.local
						? cell.state === 'pinned'
							? 'Pinned'
							: 'Local'
						: 'Inherited'
					: preset
						? 'Unset'
						: ''
	);
	const summary = $derived(
		value ? formatParamValue(value) : cell?.destinations ? cell.destinations + ' values' : ''
	);
	let options = $state.raw<UiPresetOptionValue[]>([]);
	let open = $state(false);
	let button = $state<HTMLButtonElement>();
	let editing = $state(false);
	let expanded = $state(false);
	let showOptions = $state(false);
	const hasOptions = $derived(options.some((option) => option.option.kind === 'provider'));
	let slots = $state.raw<UiPresetSlotChoice[]>([]);
	let slotCells = $state.raw<UiPresetMatrixCell[]>([]);
	let slotOffset = $state(0);
	let slotTotal = $state(0);
	let issue = $state('');
	let pending = $state(false);
	const presetId = $derived(mode === 'preset' ? (preset?.uuid ?? null) : null);
	const pickedMode = $derived(options.find((option) => option.option.kind === 'recallMode'));
	const pickedPercentage = $derived(
		options.find((option) => option.option.kind === 'recallPercentage')
	);
	const timing = $derived(pickedMode ? fromRustParamValue(pickedMode.value) : null);
	const percent = $derived(pickedPercentage ? fromRustParamValue(pickedPercentage.value) : null);
	const timingItems = [
		['automatic', 'Inherit'],
		['disabled', 'Disabled'],
		['start', 'Set at Start'],
		['interpolate', 'Interpolate'],
		['end', 'Set at End'],
		['percentage', 'Set at %']
	] as const;
	const modeLabel = $derived(
		presetId && pickedMode?.origin !== presetId
			? 'Inherit'
			: (timingItems.find(([id]) => timing?.kind === 'enum' && timing.value === id)?.[1] ??
					'Inherit')
	);

	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const id = member.uuid;
		const selected = presetId;
		void owner?.currentHistoryStateId;
		void owner?.snapshotGeneration;
		options = [];
		let cancelled = false;
		if (mode !== 'preview' && owner && currentPresetProject(owner, generation)) {
			void inspectPreset(owner, { kind: 'memberOptions', member: id, preset: selected })
				.then((result) => {
					if (!cancelled && currentPresetProject(owner, generation)) options = result.options;
				})
				.catch((error) => {
					if (!cancelled) issue = String(error);
				});
		}
		return () => {
			cancelled = true;
		};
	});
	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const id = member.uuid;
		const selected = preset?.uuid;
		const group = presetAncestor(graph, member, PRESET_GROUP_TYPE);
		const offset = slotOffset;
		void owner?.currentHistoryStateId;
		if (!expanded || !owner || !group || !selected || !currentPresetProject(owner, generation))
			return;
		let cancelled = false;
		void (async () => {
			const choices = await inspectPreset(owner, {
				kind: 'matrixSlots',
				preset: selected,
				member: id,
				offset,
				limit: 32
			});
			const values = await inspectPreset(owner, {
				kind: 'matrixCells',
				group: group.uuid,
				presets: [selected],
				rows: choices.rows.map((choice) => ({ member: id, target: choice.target }))
			});
			if (cancelled || !currentPresetProject(owner, generation)) return;
			slots = choices.rows;
			slotCells = values.columns[0];
			slotTotal = choices.total;
		})().catch((error) => {
			if (!cancelled) issue = String(error);
		});
		return () => {
			cancelled = true;
		};
	});

	async function run(action: Parameters<typeof editPreset>[1]) {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		if (!owner || pending || !currentPresetProject(owner, generation)) return;
		pending = true;
		issue = '';
		try {
			await editPreset(owner, action);
		} catch (error) {
			if (currentPresetProject(owner, generation)) issue = String(error);
		} finally {
			pending = false;
		}
	}
	function setOption(option: UiPresetOptionValue['option'], value: ParamValue | null) {
		open = false;
		void run({
			kind: 'setMemberOption',
			member: member.uuid,
			preset: presetId,
			option,
			value: value ? toRustParamValue(value) : null
		});
	}
	function saveValue(target: NonNullable<UiPresetMatrixCell['target']>, value: ParamValue) {
		if (presetId)
			void run({
				kind: 'setCell',
				preset: presetId,
				slot: { member: member.uuid, target },
				change: { kind: 'value', value: toRustParamValue(value) }
			});
	}
	const modeItems = $derived.by((): ContextMenuItem[] =>
		timingItems.map(([id, label]) => ({
			id,
			label,
			action: () =>
				setOption(
					{ kind: 'recallMode' },
					id === 'automatic' && presetId ? null : { kind: 'enum', value: id }
				)
		}))
	);
	function stateValue(cell: UiPresetMatrixCell | undefined) {
		return cell?.value ? fromRustParamValue(cell.value) : null;
	}
	function rowMenu(event: MouseEvent) {
		if (mode !== 'group') return;
		event.preventDefault();
		event.stopPropagation();
		openNodeContextMenu(member.node_id, event.clientX, event.clientY);
	}
</script>

<div
	class="member-row"
	class:inherited={status === 'Inherited'}
	title={origin ? status + ' · ' + origin.meta.label : status}>
	<button
		class="name"
		type="button"
		oncontextmenu={rowMenu}
		onclick={() => mode === 'group' && session?.selectNode(member.node_id, 'REPLACE')}
		disabled={mode !== 'group'}>{member.meta.label}</button>
	<NodeWarningBadge {warnings} />
	{#if mode !== 'group'}
		{#if mode === 'preset' && cell?.target && typedTarget?.data.kind === 'parameter' && value}
			{@const target = cell.target}
			{#if editing}
				<ParameterDraftEditor
					node={typedTarget}
					{value}
					disabled={pending}
					oncommit={(next) => {
						saveValue(target, next);
						editing = false;
					}}
					oncancel={() => {
						editing = false;
					}} />
			{:else}
				<button
					class="state"
					type="button"
					title="Edit stored value"
					onclick={() => {
						editing = true;
					}}>{summary}</button>
			{/if}
		{:else if cell?.declared && !cell.target && cell.state !== 'excluded'}
			<button
				class="state"
				type="button"
				title="Show stored provider state"
				onclick={() => {
					expanded = !expanded;
				}}>{summary || 'State'}</button>
		{:else if summary}<span class="state">{summary}</span>{/if}
		{#if status}<small>{status}</small>{/if}
		{#if cell?.conflict}<small title={'Winner: ' + cell.conflict.memberLabel}>Conflict</small>{/if}
	{/if}
	{#if mode === 'preset' && cell?.state === 'excluded' && presetId}
		<button
			type="button"
			onclick={() =>
				void run({
					kind: 'excludeMember',
					preset: presetId,
					member: member.uuid,
					excluded: false
				})}>Restore inheritance</button>
	{/if}
	{#if mode !== 'preview' && hasOptions}
		<button
			type="button"
			aria-expanded={showOptions}
			onclick={() => {
				showOptions = !showOptions;
			}}>Options</button>
	{/if}
	{#if mode !== 'preview'}
		<button
			class="icon"
			type="button"
			bind:this={button}
			aria-label={'Load Mode for ' + member.meta.label}
			title={'Load Mode ? ' + modeLabel}
			disabled={pending || !pickedMode}
			onclick={() => {
				open = !open;
			}}><img src={settingsIcon} alt="" /></button>
		<ContextMenu
			bind:open
			items={modeItems}
			anchor={{ kind: 'element', element: button ?? null }} />
	{/if}
</div>

{#if mode !== 'preview' && timing?.kind === 'enum' && timing.value === 'percentage'}
	<label class="details"
		>Set at %
		<input
			type="number"
			min="0"
			max="100"
			step="any"
			value={percent?.kind === 'float' ? percent.value : 50}
			disabled={pending}
			onchange={(event) => {
				const number = event.currentTarget.valueAsNumber;
				if (Number.isFinite(number))
					setOption({ kind: 'recallPercentage' }, { kind: 'float', value: number });
			}} />
	</label>
{/if}
{#if expanded && mode !== 'group'}
	<div class="details provider-state">
		{#each slots as slot, index (JSON.stringify(slot.target))}
			{@const stored = slotCells[index]}
			{@const target = graph?.nodesById.getByUuid(slot.target.node)}
			{@const value = stateValue(stored)}
			{#if stored?.state}
				<span>{slot.label}</span>
				{#if mode === 'preset' && target?.data.kind === 'parameter' && value && !slot.target.aspect}
					<ParameterDraftEditor
						node={target}
						{value}
						disabled={pending}
						oncommit={(next) => saveValue(slot.target, next)}
						oncancel={() => {
							expanded = false;
						}} />
				{:else}<span>{value ? formatParamValue(value) : stored.state}</span>{/if}
			{/if}
		{/each}
		{#if slotOffset > 0}<button
				type="button"
				onclick={() => {
					slotOffset -= 32;
				}}>Previous</button
			>{/if}
		{#if slotOffset + 32 < slotTotal}<button
				type="button"
				onclick={() => {
					slotOffset += 32;
				}}>More</button
			>{/if}
	</div>
{/if}
{#if mode !== 'preview' && showOptions && hasOptions}
	<div class="details">
		{#each options.filter((option) => option.option.kind === 'provider') as option}
			{@const address = option.option}
			{@const definitions = presetChildren(
				graph,
				presetChildren(graph, member).find((child) => child.decl_id === 'options')
			)}
			{@const definition =
				address.kind === 'provider'
					? definitions.find((child) => child.decl_id === address.name)
					: null}
			<div class="member-row">
				<span>{option.label}</span>
				{#if definition?.data.kind === 'parameter'}
					<ParameterDraftEditor
						node={definition}
						value={fromRustParamValue(option.value)}
						disabled={pending}
						oncommit={(next) => setOption(option.option, next)}
						oncancel={() => {}} />
				{:else}<span>{formatParamValue(fromRustParamValue(option.value))}</span>{/if}
				{#if presetId && option.origin === presetId}
					<button type="button" onclick={() => setOption(option.option, null)}>Inherit</button>
				{/if}
			</div>
		{/each}
	</div>
{/if}
{#if issue}<p role="alert">{issue}</p>{/if}

<style>
	.member-row {
		display: flex;
		align-items: center;
		gap: 0.3rem;
		min-width: 0;
		min-height: 1.65rem;
	}
	.member-row .name {
		flex: 1;
		text-align: start;
		min-width: 0;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	button.name,
	.icon {
		background: transparent;
		border: 0;
		color: inherit;
	}
	.name:disabled {
		opacity: 1;
	}
	.state {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	small {
		color: var(--gc-preset-preview-local, #65d6e1);
	}
	.inherited small {
		color: var(--gc-preset-preview-inherited, #bd9cf2);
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
	.details {
		margin-inline-start: 0.7rem;
	}
	.provider-state {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 0.2rem;
	}
	input {
		width: 4.5rem;
	}
</style>
