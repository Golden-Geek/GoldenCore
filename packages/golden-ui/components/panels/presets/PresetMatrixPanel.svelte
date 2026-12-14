<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import {
		readPanelPersistedState,
		writePanelPersistedState
	} from '../../../dockview/panel-persistence';
	import type { UiPresetCellChange } from '../../../generated/rust_protocol/UiPresetCellChange';
	import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { canEditParameterValue } from '../../../store/parameter-value-access';
	import { appState } from '../../../store/workbench.svelte';
	import { fromRustParamValue } from '../../../transport/codecs/values';
	import type { UiNodeDto } from '../../../types';
	import { formatParamValue } from '../dashboard/dashboard-model';
	import PresetValueControl from './PresetValueControl.svelte';
	import Arrow from '../../common/Arrow.svelte';
	import ContextMenu from '../../common/ContextMenu.svelte';
	import type { ContextMenuAnchor, ContextMenuItem } from '../../common/context-menu';
	import plusIcon from '../../../style/icons/preset/plus.svg';
	import { presetValueControl } from './preset-model';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import PresetLoadProgress from './PresetLoadProgress.svelte';
	import PresetMatrixLabel from './PresetMatrixLabel.svelte';
	import { presetLoadProgress } from './preset-load-progress.svelte';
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
		presetAncestor,
		presetMemberRows,
		presetChildren,
		presetManagerNode,
		PRESET_GROUP_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let { panelId, panelApi, params }: PanelProps = $props();
	type MatrixBinding = { matrixGroup?: string | null; matrixDocument?: string | null };
	let binding = $state.raw<Partial<MatrixBinding>>({});
	const readBinding = (value: PanelState['params']) => {
		binding = readPanelPersistedState<MatrixBinding>(value);
	};
	export function setPanelState(next: PanelState): void {
		readBinding(next.params);
	}
	$effect(() => readBinding(params));

	const domId = $props.id();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const groups = $derived(
		presetChildren(graph, presetManagerNode(graph)).filter(
			(node) => node.node_type === PRESET_GROUP_TYPE
		)
	);
	const documentUuid = $derived(
		graph?.rootId == null ? null : (graph.nodesById.get(graph.rootId)?.uuid ?? null)
	);
	const selectedGroup = $derived(
		presetAncestor(graph, session?.getFirstSelectedNode(), PRESET_GROUP_TYPE)
	);
	let lastSelection = $state.raw<{
		owner: typeof session;
		generation: number | null;
		group: string;
	}>();
	const locked = $derived(
		typeof binding.matrixGroup === 'string' && typeof binding.matrixDocument === 'string'
	);
	const followedGroup = $derived(
		selectedGroup ??
			(lastSelection?.owner === session && lastSelection?.generation === session?.projectGeneration
				? groups.find((node) => node.uuid === lastSelection?.group)
				: undefined) ??
			groups[0]
	);
	const group = $derived(
		locked
			? binding.matrixDocument === documentUuid
				? groups.find((node) => node.uuid === binding.matrixGroup)
				: undefined
			: followedGroup
	);
	$effect(() => {
		if (selectedGroup && session)
			lastSelection = {
				owner: session,
				generation: session.projectGeneration,
				group: selectedGroup.uuid
			};
	});
	const lastLoaded = $derived(session?.lastLoadedPreset);
	function toggleLock() {
		if (!locked && (!documentUuid || !group)) return;
		const next = {
			matrixGroup: locked ? null : (group?.uuid ?? null),
			matrixDocument: locked ? null : documentUuid
		};
		binding = next;
		writePanelPersistedState(panelApi, next);
	}
	$effect(() => {
		panelApi.setContentBinding({ locked, canLock: !!group, toggle: toggleLock });
		return () => panelApi.setContentBinding(null);
	});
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
	$effect(() => (visible && session ? presetLoadProgress(session).observe() : undefined));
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
	let menuAnchor = $state<ContextMenuAnchor | null>(null);
	let menuOpen = $state(false);
	const columnKeys = $derived(columns.map(({ preset }) => preset.uuid).join(','));
	const visibleColumnKeys = $derived(shownColumns.map(({ preset }) => preset.uuid).join(','));
	const visibleRowKeys = $derived(
		JSON.stringify(
			shownRows.flatMap((row) => {
				const address = matrixQueryRow(row);
				return address ? [address] : [];
			})
		)
	);
	const projectionScope = $derived({
		session,
		group: group?.uuid,
		generation: session?.projectGeneration,
		snapshot: session?.snapshotGeneration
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
		void group?.uuid;
		void session?.snapshotGeneration;
		expanded = new Map();
		active = { row: 0, column: 0 };
		menuOpen = false;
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
		void revision;
		const visibleColumns = visibleColumnKeys ? visibleColumnKeys.split(',') : [];
		const rows = JSON.parse(visibleRowKeys) as NonNullable<ReturnType<typeof matrixQueryRow>>[];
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
		const presets = new Set(columnKeys.split(','));
		untrack(() => {
			slotRequests.clear();
			const retained = new Map([...expanded].filter(([, item]) => presets.has(item.preset)));
			if (retained.size !== expanded.size) expanded = retained;
			if (!ready) return;
			const pages = new Map<string, Set<number>>();
			for (const row of shownRows) {
				if (row.slotIndex === null) continue;
				const offsets = pages.get(row.member.uuid) ?? new Set<number>();
				offsets.add(Math.floor(row.slotIndex / matrixSlotPageSize) * matrixSlotPageSize);
				pages.set(row.member.uuid, offsets);
			}
			for (const [member, offsets] of pages)
				for (const offset of offsets) void loadSlots(member, offset);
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
		if (!preset || !canExpand(row, graph?.nodesById.getByUuid(sourceForRow(row)))) return;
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

	function canExpand(row: MatrixRow, source: UiNodeDto | undefined) {
		return row.slotIndex === null && !!source && source.data.kind !== 'parameter';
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
		menuOpen = false;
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

	async function beginEditing() {
		if (!activeId || pending) return;
		await tick();
		const element = document.getElementById(activeId);
		const first = element?.querySelector<HTMLElement>('input, select, textarea, button');
		if (first) first.focus();
		else if (element) {
			menuAnchor = { kind: 'element', element };
			menuOpen = true;
		}
	}
	function openCellMenu(event: MouseEvent, row: number, column: number) {
		event.preventDefault();
		event.stopPropagation();
		select(row, column);
		menuAnchor = { kind: 'point', x: event.clientX, y: event.clientY };
		menuOpen = true;
	}
	const cellActions = $derived.by((): ContextMenuItem[] => [
		{ label: 'Save', disabled: !cell?.declared || !!pending, action: capture },
		{ label: 'Set', disabled: !cell?.destinations || !!pending, action: recall },
		{ separator: true },
		{
			label: 'Pin',
			disabled:
				!selectedSlot || !cell?.value || (cell.local && cell.state === 'pinned') || !!pending,
			action: () => change({ kind: 'pin' })
		},
		{
			label: 'Exclude',
			disabled:
				!selectedSlot ||
				!cell ||
				(!cell.declared && !cell.state) ||
				(cell.local && cell.state === 'excluded') ||
				!!pending,
			action: () => change({ kind: 'exclude' })
		},
		{
			label: 'Restore inheritance',
			disabled: !selectedSlot || !cell?.local || !!pending,
			action: () => change({ kind: 'inherit' })
		}
	]);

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
			menuOpen = false;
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
	{#if issue || readError}<p class="issue" role="status">{issue || readError}</p>{/if}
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
					<div class="corner" role="columnheader" aria-colindex={1}>
						<span>Member</span>
						<span class="live-heading">Live value</span>
					</div>
					{#each shownColumns as column, index (column.preset.uuid)}
						{@const preview = session?.presetPreview.preset(column.preset.uuid)}
						<div
							class="column-header"
							class:last-loaded={lastLoaded === column.preset.uuid}
							aria-current={lastLoaded === column.preset.uuid ? 'true' : undefined}
							aria-label={column.preset.meta.label}
							role="columnheader"
							aria-colindex={columnStart + index + 2}
							title={lastLoaded === column.preset.uuid
								? column.preset.meta.label + ' · Last loaded preset'
								: column.preset.meta.label}
							style:left={`${matrixHeadingWidth + (columnStart + index) * matrixColumnWidth}px`}
							style:padding-inline-start={`${0.5 + Math.min(column.depth, 6) * 0.6}rem`}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'preset',
								uuid: column.preset.uuid,
								hover: true
							}}>
							<PresetMatrixLabel preset={column.preset} />
							<PresetLoadProgress preset={column.preset.uuid} />
							{#if preview}<PresetPreviewValue row={preview} overlay />{/if}
						</div>
					{/each}
				</div>
				{#each shownRows as row (row.index)}
					{@const sourceUuid = sourceForRow(row)}
					{@const source = graph?.nodesById.getByUuid(sourceUuid)}
					{@const parameter = source?.data.kind === 'parameter' && !row.slot?.target.aspect
						? source.data.param
						: null}
					{@const memberLabel = row.slotIndex === null
						? row.member.meta.label
						: (row.slot?.label ?? 'Loading…')}
					<div
						class="matrix-row"
						role="row"
						aria-rowindex={row.index + 2}
						style:top={`${(row.index + 1) * matrixRowHeight}px`}>
						<div
							class="row-header"
							class:slot={row.slotIndex !== null}
							role="rowheader"
							aria-label={memberLabel}
							aria-colindex={1}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'target',
								uuid: sourceUuid,
								hover: true
							}}>
							<div class="member-name">
								{#if canExpand(row, source)}
									<button
										type="button"
										class="expand"
										tabindex="-1"
										aria-expanded={expanded.has(row.member.uuid)}
										aria-label={`${expanded.has(row.member.uuid) ? 'Collapse' : 'Expand'} ${memberLabel}`}
										onclick={() => {
											select(row.index, active.column);
											toggleMember(row);
											viewport?.focus();
										}}>
										<Arrow direction={expanded.has(row.member.uuid) ? 'down' : 'right'} color="currentColor" />
									</button>
								{/if}
								<span title={memberLabel}>{memberLabel}</span>
							</div>
							{#if source && parameter}
								{@const preview = session?.presetPreview.target(source.uuid)}
								<div class="live-value" role="group" aria-label={`Live value for ${memberLabel}`}>
									<PresetValueControl node={source} readOnly={!canEditParameterValue(source)} />
									{#if preview && parameter.value.kind !== 'int' && parameter.value.kind !== 'float' && !session?.hasActiveEditSession}
										<PresetPreviewValue row={preview} fill />
									{/if}
								</div>
							{/if}
						</div>
						{#each shownColumns as column, index (column.preset.uuid)}
							{@const columnIndex = columnStart + index}
							{@const value = getCell(row, column.preset.uuid)}
							{@const selected = active.column === columnIndex && active.row === row.index}
							{@const origin = value?.origin
								? graph?.nodesById.getByUuid(value.origin.preset)
								: null}
							{@const editor =
								origin && value?.target && !value.target.aspect
									? presetValueControl(graph, origin, row.member.uuid, value.target.node)
									: null}
							<div
								class="matrix-cell-shell"
								role="gridcell"
								aria-colindex={columnIndex + 2}
								aria-selected={selected}
								id={id(row.index, columnIndex)}
								style:left={`${matrixHeadingWidth + columnIndex * matrixColumnWidth}px`}>
								<div
									class="matrix-cell"
									class:last-loaded={lastLoaded === column.preset.uuid}
									data-local-context-menu
									class:selected
									class:inherited={!!value?.origin && !value.local}
									class:conflict={!!value?.conflict}
									role="group"
									title={value ? details(value) : undefined}
									oncontextmenu={(event) => openCellMenu(event, row.index, columnIndex)}
									onpointerdown={() => select(row.index, columnIndex)}>
									{#if editor && value?.state !== 'excluded'}
										<PresetValueControl node={editor} readOnly={!value?.local} />
										{#if !value?.local}
											<button
												type="button"
												class="cell-icon"
												aria-label="Override inherited value"
												title="Override inherited value"
												onclick={() => change({ kind: 'pin' })}
												><img src={plusIcon} alt="" /></button>
										{/if}
									{:else if value}
										{@const destination = value.resolvedValue ?? value.value}
										{#if destination}
											<span>{formatParamValue(fromRustParamValue(destination))}</span>
										{:else if value.destinations}
											<span>{value.destinations} values</span>
										{:else if value.state === 'excluded'}
											<span>Excluded</span>
										{:else if value.declared}
											<button
												type="button"
												class="cell-icon"
												aria-label="Save current value"
												title="Save current value"
												onclick={capture}>
												<img src={plusIcon} alt="" />
											</button>
										{/if}
									{/if}
								</div>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</div>
	{:else}
		<p class="empty">
			{locked && !group
				? 'Unlock the panel to follow the selected preset group.'
				: 'Add members and presets to a group to view its Matrix.'}
		</p>
	{/if}
</section>

<ContextMenu bind:open={menuOpen} anchor={menuAnchor} items={cellActions} />

<style>
	.preset-matrix {
		--preset-matrix-bed: color-mix(in srgb, var(--gc-color-header) 55%, var(--gc-color-panel));
		--preset-matrix-card: color-mix(in srgb, var(--gc-color-text) 7%, var(--gc-color-panel));
		--preset-matrix-edge: color-mix(in srgb, var(--gc-color-text) 14%, transparent);
		--preset-matrix-shadow: 0 0.12rem 0.36rem rgb(0 0 0 / 22%), 0 0.05rem 0.12rem rgb(0 0 0 / 16%);
		background: var(--preset-matrix-bed);
		font-size: 0.75rem;
		display: flex;
		flex-direction: column;
		block-size: 100%;
		min-block-size: 0;
		min-inline-size: 0;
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
		background: var(--preset-matrix-bed);
	}
	.matrix-row {
		position: absolute;
	}
	.column-header,
	.matrix-cell-shell {
		position: absolute;
		top: 0;
		inline-size: var(--column);
	}
	.column-header {
		box-sizing: border-box;
		padding-inline-end: 0.45rem;
		block-size: 100%;
		border-radius: 0.44rem;
		border: 1px solid var(--preset-matrix-edge);
		background: var(--preset-matrix-card);
		box-shadow: var(--preset-matrix-shadow);
		align-content: center;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.row-header,
	.corner {
		box-sizing: border-box;
		position: sticky;
		inset-inline-start: 0;
		z-index: 1;
		inline-size: var(--heading);
		block-size: 100%;
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
		align-items: center;
		gap: 0.65rem;
		padding-inline: 0.65rem;
		border-inline-end: 1px solid var(--preset-matrix-edge);
		background: var(--preset-matrix-bed);
	}
	.corner {
		color: color-mix(in srgb, var(--gc-color-text) 75%, transparent);
	}
	.live-heading {
		padding-inline-start: 0.25rem;
	}
	.member-name {
		grid-column: 1 / -1;
		min-inline-size: 0;
		display: flex;
		align-items: center;
		gap: 0.2rem;
	}
	.member-name:has(+ .live-value) {
		grid-column: 1;
	}
	.row-header.slot .member-name {
		padding-inline-start: 0.9rem;
	}
	.member-name > span {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.live-value {
		position: relative;
		min-inline-size: 0;
		display: flex;
		align-items: center;
	}
	.live-value :global(select),
	.live-value :global(input:not([type='checkbox']):not([type='range'])) {
		font-size: inherit;
	}
	.expand {
		display: inline-flex;
		flex: none;
		padding: 0;
		border: 0;
		background: transparent;
	}
	.expand:hover {
		color: var(--gc-color-focus);
	}
	.matrix-cell-shell {
		box-sizing: border-box;
		height: 100%;
		padding: 2px 3px;
	}
	.matrix-cell {
		display: flex;
		align-items: center;
		min-width: 0;
		height: 100%;
		gap: 0.2rem;
		padding: 0 0.25rem;
		border: 0;
		border-radius: 0.44rem;
		background: var(--preset-matrix-card);
		box-shadow: var(--preset-matrix-shadow);
	}
	.matrix-cell :global(.preset-parameter select),
	.matrix-cell :global(.preset-parameter input:not([type='checkbox']):not([type='range'])) {
		background-color: color-mix(in srgb, var(--gc-color-text) 5%, var(--preset-matrix-card));
		font-size: inherit;
	}
	.matrix-cell span {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.column-header.last-loaded,
	.matrix-cell.last-loaded {
		background: color-mix(
			in srgb,
			var(--gc-preset-preview-local, #65d6e1) 13%,
			var(--preset-matrix-card)
		);
	}
	.column-header.last-loaded {
		box-shadow:
			inset 0 2px var(--gc-preset-preview-local, #65d6e1),
			var(--preset-matrix-shadow);
	}
	.matrix-cell.inherited {
		border-inline-start: 2px solid var(--gc-preset-preview-inherited, #bd9cf2);
	}
	.matrix-cell.conflict {
		border-inline-start: 2px solid var(--gc-color-warning, #f8c46e);
	}
	.matrix-cell.selected {
		outline: 1px solid var(--gc-color-focus, #65d6e1);
		outline-offset: -1px;
	}
	.cell-icon {
		display: grid;
		place-items: center;
		padding: 0 0.2rem;
		background: transparent;
		border: 0;
	}
	.cell-icon img {
		width: 0.75rem;
		height: 0.75rem;
	}
	.empty {
		padding: 0.4rem;
	}
	.issue {
		border-block-start: 1px solid #ffffff1a;
	}
	.issue,
	.empty {
		padding: 0.4rem;
	}
	.issue {
		margin: 0;
		white-space: pre-line;
	}
</style>
