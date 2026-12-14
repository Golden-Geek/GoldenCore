<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import type { UiPresetCellChange } from '../../../generated/rust_protocol/UiPresetCellChange';
	import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { fromRustParamValue, toRustParamValue } from '../../../transport/codecs/values';
	import { formatParamValue } from '../dashboard/dashboard-model';
	import ParameterDraftEditor from '../inspector/parameters/ParameterDraftEditor.svelte';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import {
		axisEnd,
		axisStart,
		matrixBatches,
		matrixCellKey,
		matrixColumnLimit,
		matrixColumns,
		matrixColumnWidth,
		matrixHeadingWidth,
		matrixQueryRow,
		matrixRowAt,
		matrixRowHeight,
		matrixRowLimit,
		matrixRows,
		matrixSlotPageSize,
		type MatrixExpansion,
		type MatrixRow
	} from './preset-matrix-model';
	import {
		isPresetMember,
		presetMemberRows,
		presetChildren,
		presetManagerNode,
		PRESET_GROUP_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let { panelId, panelApi }: PanelProps = $props();
	export function setPanelState(_next: PanelState): void {}

	const domId = $props.id();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const groups = $derived(
		presetChildren(graph, presetManagerNode(graph)).filter(
			(node) => node.node_type === PRESET_GROUP_TYPE
		)
	);
	let groupId = $state('');
	const group = $derived(groups.find((node) => node.uuid === groupId) ?? groups[0]);
	const folders = $derived(presetChildren(graph, group));
	const members = $derived(
		presetMemberRows(
			graph,
			folders.find((child) => child.decl_id === 'members')
		)
			.map(({ node }) => node)
			.filter(isPresetMember)
	);
	const columns = $derived(
		matrixColumns(
			graph,
			folders.find((child) => child.decl_id === 'presets')
		)
	);
	let expanded = $state.raw(new Map<string, MatrixExpansion>());
	const layout = $derived(matrixRows(members, expanded));
	let visible = $state(false);
	let viewport = $state<HTMLDivElement>();
	let width = $state(0);
	let height = $state(0);
	let top = $state(0);
	let left = $state(0);
	const rowStart = $derived(axisStart(top, matrixRowHeight, layout.total));
	const rowEnd = $derived(
		axisEnd(top, Math.max(0, height - matrixRowHeight), matrixRowHeight, layout.total)
	);
	const columnStart = $derived(axisStart(left, matrixColumnWidth, columns.length));
	const columnEnd = $derived(
		axisEnd(left, Math.max(0, width - matrixHeadingWidth), matrixColumnWidth, columns.length)
	);
	const shownRows = $derived.by(() => {
		const rows: MatrixRow[] = [];
		for (let index = rowStart; index < rowEnd; index++) {
			const row = matrixRowAt(layout.blocks, index);
			if (row) rows.push(row);
		}
		return rows;
	});
	const shownColumns = $derived(columns.slice(columnStart, columnEnd));
	type Projection = {
		scope: object;
		cells: ReadonlyMap<string, UiPresetMatrixCell>;
	};
	let projection = $state.raw<Projection>();
	let active = $state({ row: 0, column: 0 });
	let revision = $state(0);
	let readError = $state('');
	let issue = $state('');
	let pending = $state<symbol | null>(null);
	let editing = $state<string | null>(null);
	const projectionScope = $derived({
		session,
		group: group?.uuid,
		generation: session?.projectGeneration,
		snapshot: session?.snapshotGeneration,
		history: session?.currentHistoryStateId,
		revision
	});
	const data = $derived(projection?.scope === projectionScope ? projection.cells : undefined);
	const selectedRow = $derived(matrixRowAt(layout.blocks, active.row));
	const selectedColumn = $derived(columns[active.column]);
	const selectedKey = $derived(
		selectedRow && selectedColumn ? cellKey(selectedRow, selectedColumn.preset.uuid) : undefined
	);
	const cell = $derived(selectedKey ? data?.get(selectedKey) : undefined);
	const selectedSlot = $derived(
		selectedRow && cell?.target ? { member: selectedRow.member.uuid, target: cell.target } : null
	);
	const editorNode = $derived(
		selectedSlot ? graph?.nodesById.getByUuid(selectedSlot.target.node) : undefined
	);
	const editorValue = $derived(
		cell?.editableValue ? fromRustParamValue(cell.value ?? cell.editableValue) : null
	);
	const editable = $derived(
		editorValue && editorNode?.data.kind === 'parameter' && editorValue.kind !== 'trigger'
	);
	const ready = $derived(visible && session?.status === 'connected' && !session.loading.visible);
	const activeId = $derived(
		active.row >= rowStart &&
			active.row < rowEnd &&
			active.column >= columnStart &&
			active.column < columnEnd
			? id(active.row, active.column)
			: undefined
	);

	$effect(() =>
		panelApi.observeVisibility((value) => {
			visible = value;
		})
	);

	$effect(() => {
		void session?.projectGeneration;
		groupId = '';
	});

	$effect(() => {
		void group?.uuid;
		void session?.snapshotGeneration;
		expanded = new Map();
		active = { row: 0, column: 0 };
		editing = null;
		pending = null;
		issue = '';
		viewport?.scrollTo(0, 0);
	});

	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const snapshot = owner?.snapshotGeneration;
		const history = owner?.currentHistoryStateId;
		const groupUuid = group?.uuid;
		const visibleColumns = shownColumns.map(({ preset }) => preset.uuid);
		const rows = shownRows.flatMap((row) => {
			const address = matrixQueryRow(row);
			return address ? [address] : [];
		});
		const scope = projectionScope;
		readError = '';
		if (!owner || !ready || !groupUuid || !rows.length || !visibleColumns.length) return;
		let cancelled = false;
		const current = () =>
			!cancelled &&
			currentPresetProject(owner, generation) &&
			owner.snapshotGeneration === snapshot &&
			owner.currentHistoryStateId === history &&
			group?.uuid === groupUuid &&
			projectionScope === scope;
		const next = new Map<string, UiPresetMatrixCell>();
		void (async () => {
			try {
				for (const presets of matrixBatches(visibleColumns, matrixColumnLimit)) {
					for (const batch of matrixBatches(rows, matrixRowLimit)) {
						if (!current()) return;
						const result = await inspectPreset<'matrixCells'>(owner, {
							kind: 'matrixCells',
							group: groupUuid,
							presets,
							rows: batch
						});
						if (!current()) return;
						presets.forEach((preset, column) =>
							batch.forEach((row, index) => {
								next.set(matrixCellKey(preset, row), result.columns[column][index]);
							})
						);
					}
				}
				projection = { scope, cells: next };
			} catch (error) {
				if (current()) readError = errorMessage(error);
			}
		})();
		return () => {
			cancelled = true;
		};
	});

	const slotRequests = new Map<string, { member: string; token: symbol }>();
	async function loadSlots(member: string, offset: number) {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const snapshot = owner?.snapshotGeneration;
		const history = owner?.currentHistoryStateId;
		const context = expanded.get(member)?.preset;
		const groupUuid = group?.uuid;
		if (!owner || !ready || !context) return;
		const key = JSON.stringify([generation, snapshot, history, context, member, offset]);
		if (slotRequests.has(key)) return;
		const token = Symbol();
		slotRequests.set(key, { member, token });
		const current = () =>
			currentPresetProject(owner, generation) &&
			owner.snapshotGeneration === snapshot &&
			owner.currentHistoryStateId === history &&
			expanded.get(member)?.preset === context &&
			group?.uuid === groupUuid &&
			slotRequests.get(key)?.token === token;
		try {
			const response = await inspectPreset<'matrixSlots'>(owner, {
				kind: 'matrixSlots',
				preset: context,
				member,
				offset,
				limit: matrixSlotPageSize
			});
			const previous = expanded.get(member);
			if (!current() || !previous) return;
			const slots = new Map(previous.slots);
			response.rows.forEach((slot, index) => slots.set(offset + index, slot));
			expanded = new Map(expanded).set(member, { preset: context, total: response.total, slots });
		} catch (error) {
			if (current()) issue = errorMessage(error);
		} finally {
			if (slotRequests.get(key)?.token === token) slotRequests.delete(key);
		}
	}

	$effect(() => {
		void session?.currentHistoryStateId;
		const presets = new Set(columns.map(({ preset }) => preset.uuid));
		untrack(() => {
			slotRequests.clear();
			if (!expanded.size) return;
			const next = new Map<string, MatrixExpansion>();
			for (const [member, item] of expanded) {
				if (presets.has(item.preset)) {
					next.set(member, { ...item, total: Math.max(item.total, 1), slots: new Map() });
				}
			}
			expanded = next;
		});
	});

	$effect(() => {
		if (!ready) return;
		for (const row of shownRows) {
			if (row.slotIndex !== null && !row.slot) {
				const offset = Math.floor(row.slotIndex / matrixSlotPageSize) * matrixSlotPageSize;
				void loadSlots(row.member.uuid, offset);
			}
		}
	});

	function toggleMember(row: MatrixRow) {
		const member = row.member.uuid;
		const preset = selectedColumn?.preset.uuid;
		if (!preset) return;
		const next = new Map(expanded);
		if (next.delete(member)) {
			for (const [key, request] of slotRequests) {
				if (request.member === member) slotRequests.delete(key);
			}
		} else {
			next.set(member, { preset, total: 1, slots: new Map() });
		}
		expanded = next;
	}

	function id(row: number, column: number) {
		return `${domId}-${row}-${column}`;
	}

	function cellKey(row: MatrixRow, preset: string) {
		const address = matrixQueryRow(row);
		return address && matrixCellKey(preset, address);
	}

	function getCell(row: MatrixRow, preset: string) {
		const key = cellKey(row, preset);
		return key ? data?.get(key) : undefined;
	}

	function sourceForRow(row: MatrixRow) {
		if (row.slot) return row.slot.target.node;
		const source = presetChildren(graph, row.member).find((child) => child.decl_id === 'source');
		return source?.data.kind === 'parameter' && source.data.param.value.kind === 'reference'
			? source.data.param.value.uuid
			: row.member.uuid;
	}

	function states(value: UiPresetMatrixCell) {
		const names = [];
		if (value.missing) names.push('Missing');
		if (value.conflict) names.push('Conflict');
		if (value.state) {
			if (!value.local) names.push('Inherited');
			if (value.state === 'local') {
				if (value.local) names.push('Local');
			} else names.push(value.state === 'pinned' ? 'Pinned' : 'Excluded');
		}
		return names.length ? names.join(' · ') : 'Empty';
	}

	function label(preset: string) {
		return graph?.nodesById.getByUuid(preset)?.meta.label ?? 'Unavailable preset';
	}

	function details(value: UiPresetMatrixCell) {
		return [
			states(value),
			value.origin ? `From ${label(value.origin.preset)} · ${value.origin.memberLabel}` : '',
			value.conflict ? `Winner ${value.conflict.memberLabel} · ${label(value.conflict.preset)}` : ''
		]
			.filter(Boolean)
			.join('\n');
	}

	function select(row: number, column: number, keyboard = false) {
		if (!layout.total || !columns.length) return;
		active = {
			row: Math.max(0, Math.min(row, layout.total - 1)),
			column: Math.max(0, Math.min(column, columns.length - 1))
		};
		editing = null;
		if (keyboard && viewport) {
			const y = active.row * matrixRowHeight;
			const x = active.column * matrixColumnWidth;
			if (y < top) viewport.scrollTop = y;
			else if (y + 2 * matrixRowHeight > top + height)
				viewport.scrollTop = y + 2 * matrixRowHeight - height;
			if (x < left) viewport.scrollLeft = x;
			else if (x + matrixColumnWidth + matrixHeadingWidth > left + width) {
				viewport.scrollLeft = x + matrixColumnWidth + matrixHeadingWidth - width;
			}
		}
	}

	function gridKey(event: KeyboardEvent) {
		if (event.target !== viewport || event.altKey || event.metaKey) return;
		const { row, column } = active;
		switch (event.key) {
			case 'ArrowDown':
				select(row + 1, column, true);
				break;
			case 'ArrowUp':
				select(row - 1, column, true);
				break;
			case 'ArrowLeft':
				select(row, column - 1, true);
				break;
			case 'ArrowRight':
				select(row, column + 1, true);
				break;
			case 'Home':
				select(event.ctrlKey ? 0 : row, 0, true);
				break;
			case 'End':
				select(event.ctrlKey ? layout.total - 1 : row, columns.length - 1, true);
				break;
			case 'PageDown':
				select(row + Math.max(1, Math.floor(height / matrixRowHeight) - 1), column, true);
				break;
			case 'PageUp':
				select(row - Math.max(1, Math.floor(height / matrixRowHeight) - 1), column, true);
				break;
			case 'Enter':
			case 'F2':
				void beginEditing();
				break;
			case ' ':
				if (selectedRow?.slotIndex === null && !cell?.target) toggleMember(selectedRow);
				break;
			default:
				return;
		}
		event.preventDefault();
	}

	let editor = $state<HTMLDivElement>();
	async function beginEditing() {
		if (!selectedKey || !editable || pending) return;
		editing = selectedKey;
		await tick();
		editor?.querySelector<HTMLElement>('input, select, textarea, button')?.focus();
	}

	async function apply(payload: UiPresetEdit) {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const snapshot = owner?.snapshotGeneration;
		const groupUuid = group?.uuid;
		if (!owner || !ready || pending) return;
		const action = Symbol();
		pending = action;
		issue = '';
		const current = () =>
			currentPresetProject(owner, generation) &&
			owner.snapshotGeneration === snapshot &&
			group?.uuid === groupUuid &&
			pending === action;
		try {
			const result = await editPreset(owner, payload);
			if (!current()) return;
			editing = null;
			if ('warnings' in result && result.warnings.length) issue = result.warnings.join('\n');
			revision += 1;
		} catch (error) {
			if (current()) issue = errorMessage(error);
		} finally {
			if (pending === action) pending = null;
		}
	}

	function change(change: UiPresetCellChange) {
		if (selectedSlot && selectedColumn)
			void apply({
				kind: 'setCell',
				preset: selectedColumn.preset.uuid,
				slot: selectedSlot,
				change
			});
	}

	function capture() {
		if (!selectedRow || !selectedColumn) return;
		void apply({
			kind: 'capture',
			preset: selectedColumn.preset.uuid,
			mode: {
				kind: 'manualSelection',
				members: selectedSlot ? [] : [selectedRow.member.uuid],
				slots: selectedSlot ? [selectedSlot] : []
			}
		});
	}

	function recall() {
		if (!selectedRow || !selectedColumn) return;
		void apply({
			kind: 'recall',
			preset: selectedColumn.preset.uuid,
			mode: 'immediate',
			scope: selectedSlot
				? { kind: 'slot', slot: selectedSlot }
				: { kind: 'member', member: selectedRow.member.uuid }
		});
	}

	function errorMessage(error: unknown) {
		return error instanceof Error ? error.message : String(error);
	}
</script>

<section class="preset-matrix" aria-label="Preset Matrix" data-panel-id={panelId}>
	<div class="toolbar">
		<label
			>Group
			<select value={group?.uuid ?? ''} onchange={(event) => (groupId = event.currentTarget.value)}>
				{#each groups as item (item.uuid)}
					<option value={item.uuid}>{item.meta.label}</option>
				{/each}
			</select>
		</label>
		{#if session}
			<button
				type="button"
				aria-pressed={session.presetPreview.enabled}
				onclick={() => session?.presetPreview.setEnabled(!session.presetPreview.enabled)}
				>Preview on hover</button>
		{/if}
	</div>
	{#if layout.total && columns.length}
		<div
			class="viewport"
			role="grid"
			aria-label="Preset cells"
			aria-rowcount={layout.total + 1}
			aria-colcount={columns.length + 1}
			aria-activedescendant={activeId}
			tabindex="0"
			bind:this={viewport}
			bind:clientWidth={width}
			bind:clientHeight={height}
			onscroll={(event) => {
				top = event.currentTarget.scrollTop;
				left = event.currentTarget.scrollLeft;
			}}
			onkeydown={gridKey}>
			<div
				class="canvas"
				style:--heading={`${matrixHeadingWidth}px`}
				style:--column={`${matrixColumnWidth}px`}
				style:--row={`${matrixRowHeight}px`}
				style:width={`${matrixHeadingWidth + columns.length * matrixColumnWidth}px`}
				style:height={`${(layout.total + 1) * matrixRowHeight}px`}>
				<div class="column-headers" role="row" aria-rowindex={1}>
					<div class="corner" role="columnheader" aria-colindex={1}>Member</div>
					{#each shownColumns as column, index (column.preset.uuid)}
						{@const preview = session?.presetPreview.preset(column.preset.uuid)}
						<div
							class="column-header"
							role="columnheader"
							aria-colindex={columnStart + index + 2}
							title={column.preset.meta.label}
							style:left={`${matrixHeadingWidth + (columnStart + index) * matrixColumnWidth}px`}
							style:padding-inline-start={`${0.5 + Math.min(column.depth, 6) * 0.6}rem`}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'preset',
								uuid: column.preset.uuid,
								hover: true
							}}>
							{column.preset.meta.label}
							{#if preview}<PresetPreviewValue row={preview} overlay />{/if}
						</div>
					{/each}
				</div>
				{#each shownRows as row (row.index)}
					<div
						class="matrix-row"
						role="row"
						aria-rowindex={row.index + 2}
						style:top={`${(row.index + 1) * matrixRowHeight}px`}>
						<div
							class="row-header"
							class:slot={row.slotIndex !== null}
							role="rowheader"
							aria-colindex={1}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'target',
								uuid: sourceForRow(row),
								hover: true
							}}>
							{#if row.slotIndex === null}
								<button
									type="button"
									class="expand"
									tabindex="-1"
									aria-expanded={expanded.has(row.member.uuid)}
									aria-label={`${expanded.has(row.member.uuid) ? 'Collapse' : 'Expand'} ${row.member.meta.label}`}
									onclick={() => {
										select(row.index, active.column);
										toggleMember(row);
										viewport?.focus();
									}}>
									<span aria-hidden="true">{expanded.has(row.member.uuid) ? '▾' : '▸'}</span>
								</button>
							{/if}
							<span
								>{row.slotIndex === null
									? row.member.meta.label
									: (row.slot?.label ?? 'Loading…')}</span>
						</div>
						{#each shownColumns as column, index (column.preset.uuid)}
							{@const columnIndex = columnStart + index}
							{@const value = getCell(row, column.preset.uuid)}
							{@const selected = active.column === columnIndex && active.row === row.index}
							<div
								class="matrix-cell"
								class:selected
								role="gridcell"
								aria-colindex={columnIndex + 2}
								aria-selected={selected}
								id={id(row.index, columnIndex)}
								style:left={`${matrixHeadingWidth + columnIndex * matrixColumnWidth}px`}>
								<button
									type="button"
									tabindex="-1"
									title={value ? details(value) : undefined}
									class:inherited={value?.origin && !value.local}
									class:conflict={!!value?.conflict}
									onclick={() => {
										select(row.index, columnIndex);
										viewport?.focus();
									}}
									ondblclick={() => void beginEditing()}>
									{#if value}
										{@const destination = value.resolvedValue ?? value.value}
										<span
											>{destination
												? formatParamValue(fromRustParamValue(destination))
												: value.destinations
													? `${value.destinations} targets`
													: '—'}</span>
										<small>{states(value)}</small>
									{:else}<span aria-label="Loading">…</span>{/if}
								</button>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</div>
		{#if selectedRow && selectedColumn}
			<div class="toolbar actions" aria-label="Selected cell">
				<strong
					>{selectedRow.slot?.label ?? selectedRow.member.meta.label} · {selectedColumn.preset.meta
						.label}</strong>
				<button type="button" disabled={!editable || !!pending} onclick={() => void beginEditing()}
					>Edit value</button>
				<button type="button" disabled={!cell?.declared || !!pending} onclick={capture}
					>Save</button>
				<button type="button" disabled={!cell?.destinations || !!pending} onclick={recall}
					>Set</button>
				<button
					type="button"
					disabled={!selectedSlot ||
						!cell?.value ||
						(cell.local && cell.state === 'pinned') ||
						!!pending}
					onclick={() => change({ kind: 'pin' })}>Pin</button>
				<button
					type="button"
					disabled={!selectedSlot ||
						!cell ||
						(!cell.declared && !cell.state) ||
						(cell.local && cell.state === 'excluded') ||
						!!pending}
					onclick={() => change({ kind: 'exclude' })}>Exclude</button>
				<button
					type="button"
					disabled={!selectedSlot || !cell?.local || !!pending}
					onclick={() => change({ kind: 'inherit' })}>Restore inheritance</button>
			</div>
			{#if editing && editing === selectedKey && editorValue && editorNode?.data.kind === 'parameter'}
				<div class="editor" bind:this={editor}>
					{#key editing}
						<ParameterDraftEditor
							value={editorValue}
							node={editorNode}
							disabled={!!pending}
							oncommit={(value) => change({ kind: 'value', value: toRustParamValue(value) })}
							oncancel={() => {
								editing = null;
								viewport?.focus();
							}} />
					{/key}
				</div>
			{/if}
		{/if}
	{:else}
		<p class="empty">Add members and presets to a group to view its Matrix.</p>
	{/if}
	{#if issue || readError}<p class="issue" role="status">{issue || readError}</p>{/if}
</section>

<style>
	.preset-matrix {
		display: flex;
		flex-direction: column;
		block-size: 100%;
		min-block-size: 0;
		min-inline-size: 0;
	}
	.toolbar {
		display: flex;
		flex: none;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.375rem;
		padding: 0.4rem;
	}
	.toolbar label {
		display: inline-flex;
		gap: 0.375rem;
		align-items: center;
	}
	.toolbar button[aria-pressed='true'] {
		color: var(--gc-preset-preview-local, #65d6e1);
	}
	.viewport {
		flex: 1 1 0;
		min-block-size: 0;
		overflow: auto;
	}
	.viewport:focus-visible {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
		outline-offset: -1px;
	}
	.canvas {
		position: relative;
	}
	.column-headers,
	.matrix-row {
		inline-size: 100%;
		block-size: var(--row);
	}
	.column-headers {
		position: sticky;
		inset-block-start: 0;
		z-index: 3;
		background: var(--gc-color-background);
	}
	.matrix-row {
		position: absolute;
	}
	.column-header,
	.matrix-cell {
		position: absolute;
		top: 0;
		inline-size: var(--column);
	}
	.column-header,
	.row-header,
	.corner,
	.matrix-cell {
		box-sizing: border-box;
		block-size: 100%;
		border-inline-end: 1px solid #ffffff1a;
		border-block-end: 1px solid #ffffff1a;
	}
	.column-header,
	.row-header,
	.corner {
		background: var(--gc-color-background);
		align-content: center;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.row-header,
	.corner {
		position: sticky;
		inset-inline-start: 0;
		inline-size: var(--heading);
		z-index: 1;
		padding-inline: 0.45rem;
	}
	.row-header {
		display: flex;
		align-items: center;
		gap: 0.25rem;
	}
	.row-header.slot {
		padding-inline-start: 1.8rem;
	}
	.row-header span {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.expand {
		padding-inline: 0.25rem;
	}
	.matrix-cell > button {
		display: flex;
		inline-size: 100%;
		block-size: 100%;
		flex-direction: column;
		align-items: flex-start;
		justify-content: center;
		border: 0;
		border-radius: 0;
		padding: 0 0.45rem;
		background: transparent;
	}
	.matrix-cell span,
	.matrix-cell small {
		max-inline-size: 100%;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.matrix-cell small {
		opacity: 0.75;
		font-size: 0.68rem;
	}
	.matrix-cell .inherited small {
		color: var(--gc-preset-preview-inherited, #bd9cf2);
	}
	.matrix-cell .conflict small {
		color: #ffce75;
	}
	.selected {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
		outline-offset: -1px;
	}
	.actions,
	.editor,
	.issue {
		border-block-start: 1px solid #ffffff1a;
	}
	.editor,
	.issue,
	.empty {
		padding: 0.4rem;
	}
	.issue {
		margin: 0;
		white-space: pre-line;
	}
</style>
