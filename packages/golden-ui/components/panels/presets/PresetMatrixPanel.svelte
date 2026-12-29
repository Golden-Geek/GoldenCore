<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { cubicOut } from 'svelte/easing';
	import { prefersReducedMotion, Tween } from 'svelte/motion';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import {
		readPanelPersistedState,
		writePanelPersistedState
	} from '../../../dockview/panel-persistence';
	import type { UiPresetCellChange } from '../../../generated/rust_protocol/UiPresetCellChange';
	import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { observePresetPreview } from '../../../store/session/preset-preview.svelte';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { getContainerColorForNode, getIconURLForNode } from '../../../store/node-types';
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
	import { beginNodeDrag } from '../../common/node-drag';
	import { completeNodeDrop, previewNodeDrop } from '../../common/node-drop';
	import { canDragOutlinerNode, type OutlinerDropZone } from '../outliner/drag-drop';
	import { createOutlinerHierarchyDrag } from '../outliner/hierarchy-drag.svelte';
	import { NODE_ENABLED_ASPECT, presetValueControl } from './preset-model';
	import PresetPreviewValue from './PresetPreviewValue.svelte';
	import PresetLoadButtons from './PresetLoadButtons.svelte';
	import PresetLoadProgress from './PresetLoadProgress.svelte';
	import PresetNodeLabel from './PresetNodeLabel.svelte';
	import { presetLoadProgress } from './preset-load-progress.svelte';
	import {
		axisEnd,
		axisStart,
		matrixBatches,
		matrixCellKey,
		matrixColumnGap,
		matrixColumnLimit,
		matrixColumns,
		matrixColumnWidth,
		matrixColumnWraps,
		matrixFolderReveal,
		matrixLiveValueWidth,
		matrixMemberWidth,
		matrixQueryRow,
		matrixRowAt,
		matrixRowGeometry,
		matrixRowHeight,
		matrixRowKey,
		matrixRowLimit,
		matrixRows,
		matrixSlotPageSize,
		type MatrixExpansion,
		type MatrixFolderSpan,
		type MatrixMemberRow,
		type MatrixRow
	} from './preset-matrix-model';
	import {
		isPresetMember,
		presetAncestor,
		presetMemberRows,
		presetChildren,
		presetManagerNode,
		visiblePresetMemberRows,
		PRESET_GROUP_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';
	import { resolvePresetDragSource } from './preset-source-drag';

	let { panelId, panelApi, params }: PanelProps = $props();
	type MatrixBinding = {
		matrixGroup?: string | null;
		matrixDocument?: string | null;
		showLiveValues?: boolean;
	};
	let binding = $state.raw(untrack(() => readPanelPersistedState<MatrixBinding>(params)));
	const showLiveValues = $derived(binding.showLiveValues !== false);
	const targetLiveWidth = $derived(showLiveValues ? matrixLiveValueWidth : 0);
	const liveWidth = new Tween(untrack(() => targetLiveWidth), { easing: cubicOut });
	const headingWidth = $derived(matrixMemberWidth + liveWidth.current);
	const renderLiveValues = $derived(showLiveValues || liveWidth.current > 0);
	const clipLiveValues = $derived(liveWidth.current < matrixLiveValueWidth);
	$effect(() => {
		const target = targetLiveWidth;
		const duration = prefersReducedMotion.current ? 0 : 160;
		untrack(() => {
			if (target !== liveWidth.target || duration === 0) void liveWidth.set(target, { duration });
		});
	});
	const readBinding = (value: PanelState['params']) => {
		binding = readPanelPersistedState<MatrixBinding>(value);
	};
	export function setPanelState(next: PanelState): void {
		readBinding(next.params);
	}
	$effect(() => readBinding(params));

	function toggleLiveValues() {
		const next = { showLiveValues: !showLiveValues };
		binding = { ...binding, ...next };
		writePanelPersistedState(panelApi, next);
	}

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
		binding = { ...binding, ...next };
		writePanelPersistedState(panelApi, next);
	}
	$effect(() => {
		panelApi.setContentBinding({ locked, canLock: !!group, toggle: toggleLock });
		return () => panelApi.setContentBinding(null);
	});
	const folders = $derived(presetChildren(graph, group));
	const memberRoot = $derived(folders.find((child) => child.decl_id === 'members'));
	const presetRoot = $derived(folders.find((child) => child.decl_id === 'presets'));
	let collapsedFolders = $state.raw(new Set<string>());
	let animatingFolder = $state.raw<UiNodeDto | null>(null);
	const folderReveal = new Tween(1, { duration: 160, easing: cubicOut });
	const memberRows = $derived(
		visiblePresetMemberRows(
			presetMemberRows(graph, memberRoot),
			animatingFolder && collapsedFolders.has(animatingFolder.uuid)
				? new Set([...collapsedFolders].filter((uuid) => uuid !== animatingFolder?.uuid))
				: collapsedFolders
		)
	);
	const hierarchy = $derived(matrixColumns(graph, presetRoot));
	const columns = $derived(hierarchy.columns);
	const railStep = 5;
	const customNodeColor = (node: UiNodeDto) =>
		node.meta.presentation?.color ? getContainerColorForNode(node) : undefined;
	const railInset = $derived(hierarchy.branchLevels ? 2 + hierarchy.branchLevels * railStep : 0);
	const headerHeight = $derived(matrixRowHeight + 2 * railInset);
	let expanded = $state.raw(new Map<string, MatrixExpansion>());
	const layout = $derived(matrixRows(memberRows, expanded));
	let visible = $state(false);
	$effect(() => (visible && session ? presetLoadProgress(session).observe() : undefined));
	let viewport = $state<HTMLDivElement>();
	let width = $state(0);
	let height = $state(0);
	let top = $state(0);
	let left = $state(0);
	let keyboardRevealRow: number | undefined;
	type CellAddress = { row: MatrixMemberRow; column: string | null };
	const measuredCells = new Map<Element, CellAddress>();
	const rowMeasurements = new Map<string, {
		row: MatrixMemberRow;
		heights: Map<string | null, number>;
	}>();
	let measurementRevision = $state(0);
	let cellObserver: ResizeObserver | undefined;
	const measuredGeometry = $derived.by(() => {
		measurementRevision;
		const heights = new Map<number, number>();
		if (!rowMeasurements.size) return matrixRowGeometry(layout.total, heights);
		const blocks = new Map(layout.blocks.map((block) => [block.node.uuid, block]));
		const presets = new Set(columns.map(({ preset }) => preset.uuid));
		for (const [key, measurement] of rowMeasurements) {
			const { row } = measurement;
			const block = blocks.get(row.member.uuid);
			if (!block) continue;
			const index = block.start + (row.slotIndex === null ? 0 : row.slotIndex + 1);
			const current = matrixRowAt(layout.blocks, index);
			if (!current || matrixRowKey(current) !== key) continue;
			let tallest = matrixRowHeight;
			for (const [column, size] of measurement.heights) {
				if (column === null ? renderLiveValues : presets.has(column)) {
					tallest = Math.max(tallest, size);
				}
			}
			if (tallest > matrixRowHeight) heights.set(index, tallest);
		}
		return matrixRowGeometry(layout.total, heights);
	});
	const animatedSpan = $derived(animatingFolder && layout.folders.get(animatingFolder.node_id));
	const revealGeometry = $derived(
		animatedSpan && matrixFolderReveal(measuredGeometry, animatedSpan, folderReveal.current)
	);
	const rowGeometry = $derived(revealGeometry || measuredGeometry);
	const closingFolder = $derived(animatingFolder && collapsedFolders.has(animatingFolder.uuid));

	$effect(() => {
		const element = viewport;
		if (!element) return;
		void group?.uuid;
		void session?.projectGeneration;
		rowMeasurements.clear();
		untrack(() => measurementRevision += 1);
		let connected = true;
		let frame = 0;
		const measurements = new Map<Element, number>();
		const updateHeights = () => {
			frame = 0;
			const before = rowGeometry;
			const scroll = element.scrollTop;
			const anchor = before.rowAt(scroll);
			let changed = false;
			for (const [target, size] of measurements) {
				const address = measuredCells.get(target);
				if (!address || !size) continue;
				const { row, column } = address;
				const key = matrixRowKey(row);
				// Account for the row gutter and the live card's two borders.
				const height = Math.ceil(size) + (column === null ? 6 : 4);
				const stored = rowMeasurements.get(key);
				if (height <= matrixRowHeight) {
					if (stored?.heights.delete(column)) changed = true;
					if (stored && !stored.heights.size) rowMeasurements.delete(key);
				} else if (stored?.heights.get(column) !== height) {
					const measurement = stored ?? { row, heights: new Map<string | null, number>() };
					measurement.heights.set(column, height);
					rowMeasurements.set(key, measurement);
					changed = true;
				}
			}
			measurements.clear();
			if (!changed) return;
			measurementRevision += 1;
			const nextScroll = keyboardRevealRow === undefined
				? scroll + rowGeometry.offset(anchor) - before.offset(anchor)
				: scrollToRevealRow(keyboardRevealRow, scroll);
			if (nextScroll === scroll) return;
			void tick().then(() => {
				if (connected && element.scrollTop === scroll) {
					element.scrollTop = nextScroll;
					top = element.scrollTop;
				}
			});
		};
		const observer = new ResizeObserver((entries) => {
			for (const entry of entries) {
				const size = entry.borderBoxSize[0]?.blockSize ?? entry.target.getBoundingClientRect().height;
				measurements.set(entry.target, size);
			}
			if (!frame) frame = requestAnimationFrame(updateHeights);
		});
		cellObserver = observer;
		for (const cell of measuredCells.keys()) observer.observe(cell, { box: 'border-box' });
		return () => {
			connected = false;
			cancelAnimationFrame(frame);
			observer.disconnect();
			cellObserver = undefined;
		};
	});

	function measureCell(element: HTMLElement, address: CellAddress) {
		measuredCells.set(element, address);
		cellObserver?.observe(element, { box: 'border-box' });
		return {
			destroy() {
				cellObserver?.unobserve(element);
				measuredCells.delete(element);
			}
		};
	}

	const rowStart = $derived(Math.max(0, rowGeometry.rowAt(top) - 2));
	const rowEnd = $derived(
		Math.min(layout.total, rowGeometry.rowAt(top + Math.max(0, height - headerHeight)) + 3)
	);
	const columnStart = $derived(axisStart(left, matrixColumnWidth, columns.length));
	const columnEnd = $derived(
		axisEnd(left, Math.max(0, width - headingWidth), matrixColumnWidth, columns.length)
	);
	const shownRows = $derived.by(() => {
		const rows: MatrixRow[] = [];
		for (let index = rowStart; index < rowEnd; index++) {
			if (revealGeometry && index >= revealGeometry.firstHidden && index < revealGeometry.endHidden) {
				index = revealGeometry.endHidden - 1;
				continue;
			}
			const row = matrixRowAt(layout.blocks, index);
			if (row) rows.push(row);
		}
		return rows;
	});
	const folderWraps = $derived.by(() => {
		const wraps = new Map<number, MatrixFolderSpan>();
		for (const row of shownRows) {
			let parent = 'folder' in row ? row.folder.node_id : graph?.parentById.get(row.member.node_id);
			while (parent !== undefined && !wraps.has(parent)) {
				const folder = layout.folders.get(parent);
				if (!folder) break;
				wraps.set(parent, folder);
				parent = graph?.parentById.get(parent);
			}
		}
		return [...wraps.values()].sort((a, b) => a.start - b.start);
	});
	const folderInset = (depth: number) => Math.min(depth, 4) * 10 + 3;
	const folderEndInset = (depth: number) => Math.min(depth, 4) * 4;
	const shownColumns = $derived(columns.slice(columnStart, columnEnd));
	const wraps = $derived(matrixColumnWraps(columns, columnStart, columnEnd));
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
	const activeRow = $derived(matrixRowAt(layout.blocks, active.row));
	const selectedRow = $derived(activeRow && 'member' in activeRow ? activeRow : undefined);
	const selectedFolder = $derived(activeRow && 'folder' in activeRow ? activeRow.folder : undefined);
	const selectedColumn = $derived(columns[active.column]);
	const selectedKey = $derived(
		selectedRow && selectedColumn ? cellKey(selectedRow, selectedColumn.preset.uuid) : undefined
	);
	const cell = $derived(selectedKey ? data?.get(selectedKey) : undefined);
	const selectedSlot = $derived(
		selectedRow && cell?.target ? { member: selectedRow.member.uuid, target: cell.target } : null
	);
	const ready = $derived(visible && session?.status === 'connected' && !session.loading.visible);
	const canDrag = (node: UiNodeDto) => ready && canDragOutlinerNode(graph, node);
	const memberDrag = createOutlinerHierarchyDrag({
		session: () => session,
		root: () => memberRoot?.node_id ?? null,
		canDrag: (node) => canDrag(node) && (node.node_type === 'folder' || isPresetMember(node))
	});
	const presetDrag = createOutlinerHierarchyDrag({
		session: () => session,
		root: () => presetRoot?.node_id ?? null,
		canDrag
	});
	const rootDrop = $derived(
		memberDrag.sourceIds.size && memberRoot
			? { drag: memberDrag, node: memberRoot }
			: presetDrag.sourceIds.size && presetRoot
				? { drag: presetDrag, node: presetRoot }
				: null
	);
	const activeId = $derived(
		active.row >= rowStart &&
			active.row < rowEnd &&
		(selectedFolder || (active.column >= columnStart && active.column < columnEnd))
			? id(active.row, selectedFolder ? 0 : active.column)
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
		collapsedFolders = new Set();
		endHierarchyDrag();
		animatingFolder = null;
		void folderReveal.set(1, { duration: 0 });
		active = { row: 0, column: 0 };
		releaseKeyboardReveal();
		menuOpen = false;
		pending = null;
		issue = '';
		viewport?.scrollTo(0, 0);
	});

	type HierarchyDrag = ReturnType<typeof createOutlinerHierarchyDrag>;
	let externalPresetDrop = $state<number | null>(null);

	function startHierarchyDrag(drag: HierarchyDrag, event: DragEvent, node: UiNodeDto) {
		endHierarchyDrag();
		if (!event.dataTransfer) return;
		drag.start(node);
		if (!drag.sourceIds.size) {
			event.preventDefault();
			return;
		}
		menuOpen = false;
		if (drag === presetDrag) {
			beginNodeDrag(event, node, session);
		} else {
			event.dataTransfer.effectAllowed = 'move';
			event.dataTransfer.setData('text/plain', node.meta.label);
		}
	}

	function clearHierarchyTarget() {
		externalPresetDrop = null;
		memberDrag.clearTarget();
		presetDrag.clearTarget();
	}

	function endHierarchyDrag() {
		externalPresetDrop = null;
		memberDrag.end();
		presetDrag.end();
	}

	function dropZone(event: DragEvent, horizontal: boolean, inside: boolean): OutlinerDropZone {
		const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect();
		const position = horizontal
			? (event.clientX - bounds.left) / bounds.width
			: (event.clientY - bounds.top) / bounds.height;
		if (inside && position > 0.3 && position < 0.7) return 'inside';
		return position < 0.5 ? 'before' : 'after';
	}

	function overHierarchy(drag: HierarchyDrag, event: DragEvent, node: UiNodeDto, zone: OutlinerDropZone) {
		if (!drag.sourceIds.size) return;
		event.stopPropagation();
		drag.over(node, event, zone);
	}

	function inspectorSource(event: DragEvent) {
		const source = ready ? resolvePresetDragSource(event, session) : null;
		return source?.fromInspector ? source : null;
	}

	function acceptInspectorDrop(event: DragEvent) {
		event.preventDefault();
		event.stopPropagation();
		if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
	}

	function overPreset(event: DragEvent, preset: UiNodeDto) {
		if (inspectorSource(event)) {
			externalPresetDrop = pending ? null : preset.node_id;
			if (!pending) acceptInspectorDrop(event);
			return;
		}
		const external = ready && previewNodeDrop(event, preset, session);
		externalPresetDrop = external ? preset.node_id : null;
		if (!external) overHierarchy(presetDrag, event, preset, dropZone(event, true, true));
	}

	function dropOnPreset(event: DragEvent, preset: UiNodeDto) {
		externalPresetDrop = null;
		const source = inspectorSource(event);
		if (source) {
			acceptInspectorDrop(event);
			void apply({ kind: 'saveSource', preset: preset.uuid, source: source.node.uuid, add_to_group: true, aspect: source.aspect });
			return;
		}
		if (ready && completeNodeDrop(event, preset, session)) return;
		void presetDrag.drop(preset, event, dropZone(event, true, true));
	}

	function overMemberHeading(event: DragEvent) {
		const source = inspectorSource(event);
		if (group && source && !source.aspect) {
			externalPresetDrop = pending ? null : group.node_id;
			if (!pending) acceptInspectorDrop(event);
		} else if (rootDrop) {
			overHierarchy(rootDrop.drag, event, rootDrop.node, 'inside');
		}
	}

	function dropOnMemberHeading(event: DragEvent) {
		externalPresetDrop = null;
		const source = inspectorSource(event);
		if (group && source && !source.aspect) {
			acceptInspectorDrop(event);
			void apply({
				kind: 'addMember',
				source: source.node.uuid,
				destination: { kind: 'existingGroup', group: group.uuid }
			});
		} else if (rootDrop) {
			void rootDrop.drag.drop(rootDrop.node, event, 'inside');
		}
	}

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
			const next = new Map(expanded);
			if (response.total) {
				const slots = new Map([...previous.slots].filter(([index]) => index < response.total));
				response.rows.forEach((slot, index) => slots.set(offset + index, slot));
				next.set(member, { preset: context, total: response.total, slots });
			} else {
				next.delete(member);
			}
			expanded = next;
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
			const pages = new Map([...retained.keys()].map((member) => [member, new Set([0])]));
			for (const row of shownRows) {
				if ('folder' in row || row.slotIndex === null) continue;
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
			if ('member' in row && row.slotIndex !== null && !row.slot) {
				const offset = Math.floor(row.slotIndex / matrixSlotPageSize) * matrixSlotPageSize;
				void loadSlots(row.member.uuid, offset);
			}
		}
	});

	function finishFolderAnimation() {
		if (animatedSpan && closingFolder) {
			const { start, end } = animatedSpan;
			if (active.row >= end) active.row -= end - start - 1;
			else if (active.row > start) active.row = start;
		}
		animatingFolder = null;
	}

	function toggleFolder(folder: UiNodeDto) {
		if (!graph?.childrenById.get(folder.node_id)?.length) return;
		const reducedMotion = prefersReducedMotion.current;
		const reversing = animatingFolder?.uuid === folder.uuid;
		if (animatingFolder && (!reversing || reducedMotion)) finishFolderAnimation();
		const next = new Set(collapsedFolders);
		const opening = next.delete(folder.uuid);
		if (!opening) next.add(folder.uuid);
		if (!reducedMotion) {
			if (!reversing) void folderReveal.set(opening ? 0 : 1, { duration: 0 });
			animatingFolder = folder;
		}
		collapsedFolders = next;
		if (reducedMotion) return;
		const target = opening ? 1 : 0;
		void folderReveal.set(target).then(() => {
			if (animatingFolder === folder && folderReveal.target === target) finishFolderAnimation();
		});
	}

	function toggleMember(row: MatrixMemberRow, preset = selectedColumn?.preset.uuid) {
		const member = row.member.uuid;
		if (!preset || !canExpand(row, graph?.nodesById.getByUuid(sourceForRow(row)), preset)) return;
		const next = new Map(expanded);
		for (const [key, request] of slotRequests) {
			if (request.member === member) slotRequests.delete(key);
		}
		if (next.get(member)?.preset === preset) {
			next.delete(member);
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

	function sourceForRow(row: MatrixMemberRow) {
		if (row.slot) return row.slot.target.node;
		const source = presetChildren(graph, row.member).find((child) => child.decl_id === 'source');
		return source?.data.kind === 'parameter' && source.data.param.value.kind === 'reference'
			? source.data.param.value.uuid
			: row.member.uuid;
	}

	function canExpand(
		row: MatrixMemberRow,
		source: UiNodeDto | undefined,
		preset = selectedColumn?.preset.uuid
	) {
		return row.slotIndex === null && !!source && (source.data.kind !== 'parameter' || source.meta.can_be_disabled) &&
			(expanded.has(row.member.uuid) || !preset || getCell(row, preset)?.valueSlots !== 0);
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

	function scrollToRevealRow(row: number, scroll: number) {
		const start = rowGeometry.offset(row);
		const end = rowGeometry.offset(row + 1);
		const available = Math.max(0, height - headerHeight);
		if (start < scroll || end - start > available) return start;
		return Math.max(scroll, end - available);
	}

	function releaseKeyboardReveal() {
		keyboardRevealRow = undefined;
	}

	function select(row: number, column: number, keyboard = false) {
		if (!layout.total || !columns.length) return;
		active = {
			row: Math.max(0, Math.min(row, layout.total - 1)),
			column: Math.max(0, Math.min(column, columns.length - 1))
		};
		menuOpen = false;
		keyboardRevealRow = keyboard ? active.row : undefined;
		if (keyboard && viewport) {
			const x = active.column * matrixColumnWidth;
			viewport.scrollTop = scrollToRevealRow(active.row, viewport.scrollTop);
			if (selectedFolder) return;
			if (x < left) viewport.scrollLeft = x;
			else if (x + matrixColumnWidth + headingWidth > left + width) {
				viewport.scrollLeft = x + matrixColumnWidth + headingWidth - width;
			}
		}
	}

	function gridKey(event: KeyboardEvent) {
		if (event.target !== viewport || event.altKey || event.metaKey) return;
		if (animatingFolder && ['ArrowDown', 'ArrowUp', 'Home', 'End', 'PageDown', 'PageUp'].includes(event.key)) {
			finishFolderAnimation();
		}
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
				select(
					Math.max(row + 1, rowGeometry.rowAt(rowGeometry.offset(row) + height - headerHeight)),
					column,
					true
				);
				break;
			case 'PageUp':
				select(
					Math.min(row - 1, rowGeometry.rowAt(rowGeometry.offset(row) - height + headerHeight)),
					column,
					true
				);
				break;
			case 'Enter':
				if (selectedFolder) toggleFolder(selectedFolder);
				else void beginEditing();
				break;
			case 'F2':
				if (!selectedFolder) void beginEditing();
				break;
			case ' ':
				if (selectedFolder) toggleFolder(selectedFolder);
				else if (selectedRow?.slotIndex === null && !cell?.target) toggleMember(selectedRow);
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

<svelte:window ondragend={endHierarchyDrag} />

<section class="preset-matrix" aria-label="Preset Matrix" data-panel-id={panelId}>
	{#if issue || readError}<p class="issue" role="status">{issue || readError}</p>{/if}
	{#if columns.length}
		{#if !layout.total}<p class="empty">Drag an Inspector item onto a preset to add it.</p>{/if}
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
			onblur={releaseKeyboardReveal}
			onpointerdown={releaseKeyboardReveal}
			ontouchstart={releaseKeyboardReveal}
			onwheel={releaseKeyboardReveal}
			ondragover={clearHierarchyTarget}
			ondragleave={(event) => {
				if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) {
					clearHierarchyTarget();
				}
			}}
			ondrop={endHierarchyDrag}
			onkeydown={gridKey}>
			<div
				class="canvas"
				class:clip-live={clipLiveValues}
				style:--column={`${matrixColumnWidth}px`}
				style:--column-gap={`${matrixColumnGap}px`}
				style:--member-width={`${matrixMemberWidth}px`}
				style:--live-width={`${matrixLiveValueWidth}px`}
				style:--live-extent={`${liveWidth.current}px`}
				style:--row={`${matrixRowHeight}px`}
				style:--header={`${headerHeight}px`}
				style:--rail-inset={`${railInset}px`}
				style:width={`calc(var(--heading) + ${columns.length * matrixColumnWidth}px)`}
				style:height={`${headerHeight + rowGeometry.totalHeight}px`}>
				<div class="column-headers" role="row" aria-rowindex={1}>
					<!-- The grid owns keyboard focus. The corner only receives pointer drops. -->
					<!-- svelte-ignore a11y_interactive_supports_focus -->
					<div
						class="corner"
						role="columnheader"
						aria-colindex={1}
						data-drop={group && externalPresetDrop === group.node_id
							? 'inside'
							: rootDrop && rootDrop.drag.target?.hoverNodeId === rootDrop.node.node_id ? rootDrop.drag.target.zone : undefined}
						title={rootDrop ? 'Move to the top level' : undefined}
						ondragover={overMemberHeading}
						ondrop={dropOnMemberHeading}>
						<div class="member-heading pinned-card">
							<span>Member</span>
							<button
								type="button"
								class="live-toggle"
								aria-label={showLiveValues ? 'Hide live values' : 'Show live values'}
								title={showLiveValues ? 'Hide live values' : 'Show live values'}
								aria-expanded={showLiveValues}
								onclick={toggleLiveValues}>
								<Arrow direction={showLiveValues ? 'left' : 'right'} color="currentColor" />
							</button>
						</div>
						{#if renderLiveValues}
							<div class="live-column" inert={!showLiveValues}>
								<div class="pinned-card">Live value</div>
							</div>
						{/if}
					</div>
					{#each wraps as branch (branch.preset.uuid)}
						<div
							class="column-wrap"
							aria-hidden="true"
							data-preset-branch={branch.preset.uuid}
							data-depth={branch.depth}
							style:--branch-inset={`${2 + branch.depth * railStep}px`}
							style:--preset-color={customNodeColor(branch.preset)}
							style:left={`calc(var(--heading) + ${branch.index * matrixColumnWidth + 3}px)`}
							style:width={`${(branch.end - branch.index) * matrixColumnWidth - 6}px`}>
						</div>
					{/each}
					{#each shownColumns as column (column.preset.uuid)}
						{@const parentLabel = column.parentIndex === undefined
							? undefined
							: columns[column.parentIndex].preset.meta.label}
						{@const relationship = parentLabel ? `Child of ${parentLabel}` : undefined}
						{@const hoverPreview = session?.presetPreview.preset(column.preset.uuid)}
						{@const branchParent = column.end > column.index + 1}
						{@const color = customNodeColor(column.preset)}
						<!-- svelte-ignore a11y_interactive_supports_focus -->
						<div
							class="column-header"
							class:branch-parent={branchParent}
							class:custom-colored={!!color}
							data-node-id={column.preset.node_id}
							data-drop={externalPresetDrop === column.preset.node_id
								? 'inside'
								: presetDrag.target?.hoverNodeId === column.preset.node_id ? presetDrag.target.zone : undefined}
							style:--preset-color={color}
							class:last-loaded={lastLoaded === column.preset.uuid}
							aria-current={lastLoaded === column.preset.uuid ? 'true' : undefined}
							aria-label={column.preset.meta.label}
							aria-describedby={relationship ? `${domId}-branch-${column.index}` : undefined}
							role="columnheader"
							aria-colindex={column.index + 2}
							title={[
								column.preset.meta.label,
								relationship,
								lastLoaded === column.preset.uuid ? 'Last loaded preset' : undefined
							].filter(Boolean).join(' · ')}
							style:left={`calc(var(--heading) + ${column.index * matrixColumnWidth + matrixColumnGap / 2 - (branchParent ? 1 : 0)}px)`}
							style:--lead-top={branchParent ? `${4 + column.depth * railStep}px` : undefined}
							ondragover={(event) => overPreset(event, column.preset)}
							ondragleave={(event) => {
								if (
									externalPresetDrop === column.preset.node_id &&
									(!(event.relatedTarget instanceof Node) ||
										!event.currentTarget.contains(event.relatedTarget))
								) externalPresetDrop = null;
							}}
							ondrop={(event) => dropOnPreset(event, column.preset)}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'preset',
								uuid: column.preset.uuid,
								hover: true
							}}>
							{#if relationship}
								<span id={`${domId}-branch-${column.index}`} hidden>{relationship}</span>
							{/if}
							<div
								class="column-header-label"
								role="group"
								draggable={canDrag(column.preset)}
								ondragstart={(event) => startHierarchyDrag(presetDrag, event, column.preset)}>
								<PresetNodeLabel node={column.preset} />
							</div>
							<PresetLoadButtons preset={column.preset} />
							<PresetLoadProgress preset={column.preset.uuid} />
							{#if hoverPreview?.target.aspect === NODE_ENABLED_ASPECT}
								<PresetPreviewValue row={hoverPreview} overlay />
							{/if}
						</div>
					{/each}
				</div>
			{#each shownRows as row (matrixRowKey(row))}
					{@const rowHeight = rowGeometry.height(row.index)}
					{@const clipped = rowHeight - (rowGeometry.offset(row.index + 1) - rowGeometry.offset(row.index))}
					{@const rowNode = 'folder' in row ? row.folder : row.slotIndex === null ? row.member : null}
					<!-- svelte-ignore a11y_interactive_supports_focus -->
					<div
						class="matrix-row"
						role="row"
						aria-rowindex={row.index + 2}
						data-drop={rowNode && memberDrag.target?.hoverNodeId === rowNode.node_id ? memberDrag.target.zone : undefined}
						inert={!!(closingFolder && animatedSpan && row.index > animatedSpan.start && row.index < animatedSpan.end)}
						style:--row={`${rowHeight}px`}
						style:clip-path={clipped > 0.01 ? `inset(0 0 ${clipped}px)` : undefined}
						style:top={`${headerHeight + rowGeometry.offset(row.index)}px`}
						ondragover={(event) => {
							if (rowNode) overHierarchy(memberDrag, event, rowNode, dropZone(event, false, 'folder' in row));
						}}
						ondrop={(event) => {
							if (rowNode) void memberDrag.drop(rowNode, event, dropZone(event, false, 'folder' in row));
						}}>
					{#if 'folder' in row}
						{@const folder = row.folder}
						{@const open = !collapsedFolders.has(folder.uuid)}
						<div
							class="folder-band"
							class:active-folder={row.index === active.row}
							style:--folder-color={customNodeColor(folder)}
							style:--folder-inset={`${folderInset(row.depth)}px`}
							id={id(row.index, 0)}
							role="rowheader"
							aria-label={folder.meta.label}
							aria-colindex={1}
							aria-colspan={columns.length + 1}
							tabindex="-1"
							data-local-context-menu
							oncontextmenu={(event) => {
								event.preventDefault();
								event.stopPropagation();
								openNodeContextMenu(folder.node_id, event.clientX, event.clientY);
							}}>
							<div
								class="folder-caption"
								role="group"
								draggable={canDrag(folder)}
								ondragstart={(event) => startHierarchyDrag(memberDrag, event, folder)}>
								{#if graph?.childrenById.get(folder.node_id)?.length}
									<button
										class="expand"
										type="button"
										tabindex="-1"
										aria-expanded={open}
										aria-label={`${open ? 'Collapse' : 'Expand'} ${folder.meta.label}`}
										onclick={() => {
											select(row.index, active.column);
											toggleFolder(folder);
											viewport?.focus();
										}}>
										<Arrow direction={open ? 'down' : 'right'} color="currentColor" />
									</button>
								{/if}
								<img src={getIconURLForNode(folder)} alt="" draggable="false" />
								<span title={folder.meta.label}>{folder.meta.label}</span>
							</div>
						</div>
					{:else}
						{@const sourceUuid = sourceForRow(row)}
						{@const source = graph?.nodesById.getByUuid(sourceUuid)}
						{@const liveParameter = source?.data.kind === 'parameter' && !row.slot?.target.aspect
							? source
							: null}
						{@const memberLabel = row.slotIndex === null
							? row.member.meta.label
							: (row.slot?.label ?? 'Loading…')}
						<div
							class="row-header"
							role="rowheader"
							aria-label={memberLabel}
							aria-colindex={1}
							use:observePresetPreview={{
								preview: session?.presetPreview,
								kind: 'target',
								uuid: sourceUuid,
								hover: true
							}}>
							<div
								class="member-name pinned-card"
								role="group"
								draggable={!!rowNode && canDrag(rowNode)}
								ondragstart={(event) => {
									if (rowNode) startHierarchyDrag(memberDrag, event, rowNode);
								}}
								style:margin-inline-start={row.depth ? `${folderInset(row.depth)}px` : undefined}
								style:margin-inline-end={row.depth > 1 ? `${folderEndInset(row.depth - 1)}px` : undefined}
								style:padding-inline-start={row.slotIndex !== null ? '0.95rem' : undefined}>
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
							{#if renderLiveValues}
								<div class="live-column" inert={!showLiveValues || clipLiveValues}>
									{#if liveParameter}
										<div class="live-value pinned-card" role="group" aria-label={`Live value for ${memberLabel}`}>
											<div class="cell-content" use:measureCell={{ row, column: null }}>
												<PresetValueControl
													node={liveParameter}
													readOnly={!canEditParameterValue(liveParameter)}
													showPresetPreview={false} />
											</div>
										</div>
									{:else}
										<div class="pinned-card" aria-hidden="true"></div>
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
								origin && value?.target
									? presetValueControl(graph, origin, row.member.uuid, value.target)
									: null}
							<div
								class="matrix-cell-shell"
								role="gridcell"
								aria-colindex={columnIndex + 2}
								aria-selected={selected}
								id={id(row.index, columnIndex)}
								style:left={`calc(var(--heading) + ${columnIndex * matrixColumnWidth}px)`}>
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
									<div class="cell-content" use:measureCell={{ row, column: column.preset.uuid }}>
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
											{:else if value.state === 'excluded'}
												<span>Excluded</span>
											{:else if (value.valueSlots ?? value.destinations) > 0}
												{@const count = value.valueSlots ?? value.destinations}
												{@const label = count === 1 ? '1 value' : count + ' values'}
												{#if value.valueSlots != null}
													<button
														type="button"
														class="value-count"
														aria-expanded={expanded.get(row.member.uuid)?.preset === column.preset.uuid}
														onclick={() => toggleMember(row, column.preset.uuid)}>{label}</button>
												{:else}
													<span>{label}</span>
												{/if}
											{:else if value.declared && !value.destinations}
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
							</div>
						{/each}
					{/if}
					</div>
				{/each}
			{#each folderWraps as folder (folder.node.uuid)}
				<div
					class="folder-wrap"
					aria-hidden="true"
					style:--folder-color={getContainerColorForNode(folder.node)}
					style:--folder-inset={`${folderInset(folder.depth)}px`}
					style:--folder-end-inset={`${folderEndInset(folder.depth)}px`}
					style:top={`${headerHeight + rowGeometry.offset(folder.start) + 2}px`}
					style:height={`${Math.max(0, rowGeometry.offset(folder.end) - rowGeometry.offset(folder.start) - 4)}px`}>
					<div class="folder-frame"></div>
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
		--preset-matrix-rail: var(--gc-preset-preview-local, #65d6e1);
		--preset-matrix-branch: var(--gc-preset-preview-inherited, #bd9cf2);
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
		overflow-anchor: none;
	}
	.viewport:focus {
		outline: none;
	}
	.canvas {
		--heading: calc(var(--member-width) + var(--live-extent));
		position: relative;
	}
	.column-headers,
	.matrix-row {
		inline-size: 100%;
		block-size: var(--row);
	}
	.column-headers {
		block-size: var(--header);
		position: sticky;
		inset-block-start: 0;
		z-index: 3;
		background: var(--preset-matrix-bed);
	}
	.matrix-row {
		position: absolute;
	}
	.matrix-row:is([data-drop='before'], [data-drop='after'])::after,
	.column-header:is([data-drop='before'], [data-drop='after'])::after {
		content: '';
		position: absolute;
		z-index: 2;
		pointer-events: none;
		background: var(--gc-color-focus);
	}
	.matrix-row[data-drop]::after {
		inset-inline: calc(var(--column-gap) / 2);
		block-size: 2px;
	}
	.matrix-row[data-drop='before']::after {
		inset-block-start: 0;
	}
	.matrix-row[data-drop='after']::after {
		inset-block-end: 0;
	}
	.column-header[data-drop]::after {
		inset-block: 0.15rem;
		inline-size: 2px;
	}
	.column-header[data-drop='before']::after {
		inset-inline-start: 0;
	}
	.column-header[data-drop='after']::after {
		inset-inline-end: 0;
	}
	.matrix-row[data-drop='inside'] .folder-band,
	.column-header[data-drop='inside'],
	.corner[data-drop='inside'] {
		outline: 1px solid var(--gc-color-focus);
		outline-offset: -1px;
	}
	.column-header,
	.matrix-cell-shell {
		position: absolute;
		top: 0;
		inline-size: var(--column);
	}
	.column-wrap,
	.column-header {
		--wrap-color: var(--preset-color, var(--preset-matrix-branch));
		--top-line: inset 0 2px var(--line-color, var(--preset-matrix-rail));
	}
	.column-wrap {
		--line-color: var(--wrap-color);
		position: absolute;
		inset-block: var(--branch-inset);
		box-sizing: border-box;
		border: 1px solid color-mix(in srgb, var(--wrap-color) 45%, transparent);
		border-block-start-color: transparent;
		border-radius: 0.44rem;
		box-shadow: var(--top-line);
		background: color-mix(in srgb, var(--wrap-color) 7%, transparent);
		pointer-events: none;
	}
	.column-header {
		box-sizing: border-box;
		top: var(--rail-inset);
		inline-size: calc(var(--column) - var(--column-gap));
		block-size: var(--row);
		padding-inline: 0.45rem;
		border-radius: 0.44rem;
		border: 1px solid var(--preset-matrix-edge);
		background: var(--preset-matrix-card);
		box-shadow: var(--preset-matrix-shadow);
		display: flex;
		align-items: center;
		gap: 0.25rem;
		overflow: hidden;
	}
	.column-header-label {
		flex: 1;
		min-inline-size: 0;
	}
	:is(.column-header-label, .folder-caption, .member-name)[draggable='true'] {
		cursor: grab;
	}
	.column-header.branch-parent {
		top: var(--lead-top);
		inline-size: calc(var(--column) - var(--column-gap) + 1px);
		block-size: calc(var(--row) + var(--rail-inset) - var(--lead-top));
		border-block-start-color: transparent;
		border-inline-start-color: transparent;
		border-start-end-radius: 0.22rem;
		background: color-mix(in srgb, var(--wrap-color) 19%, var(--preset-matrix-card));
		box-shadow: none;
		font-weight: 600;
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
		grid-template-columns: calc(var(--member-width) - var(--column-gap)) var(--live-extent);
		align-items: center;
		padding-inline: calc(var(--column-gap) / 2);
		background: var(--preset-matrix-bed);
	}
	.live-column .pinned-card {
		inline-size: calc(var(--live-width) - var(--column-gap));
		margin-inline-start: var(--column-gap);
	}
	.clip-live .live-column {
		overflow: clip;
	}
	.pinned-card {
		box-sizing: border-box;
		display: flex;
		align-items: center;
		min-inline-size: 0;
		block-size: calc(var(--row) - 4px);
		padding-inline: 0.45rem;
		border: 1px solid var(--preset-matrix-edge);
		border-radius: 0.36rem;
		background: color-mix(in srgb, var(--gc-color-text) 5%, var(--gc-color-panel));
	}
	.corner .pinned-card {
		color: color-mix(in srgb, var(--gc-color-text) 85%, transparent);
	}
	.member-heading {
		justify-content: space-between;
	}
	.live-toggle {
		display: grid;
		flex: none;
		place-items: center;
		padding: 0.12rem;
		border: 0;
		border-radius: 0.25rem;
		background: transparent;
	}
	.live-toggle:hover,
	.live-toggle:focus-visible {
		background: color-mix(in srgb, var(--gc-color-text) 12%, transparent);
		color: var(--gc-color-focus);
	}
	.member-name {
		gap: 0.2rem;
	}
	.folder-band {
		--folder-band-bg: color-mix(in srgb, var(--gc-color-text) 5%, var(--preset-matrix-bed));
		block-size: calc(var(--row) - 4px);
		margin: 2px calc(var(--column-gap) / 2);
		margin-inline-start: calc(var(--column-gap) / 2 + var(--folder-inset));
		border-radius: 0.36rem;
		background-color: color-mix(in srgb, var(--folder-color, var(--folder-band-bg)) 16%, var(--folder-band-bg));
	}
	.folder-caption {
		position: sticky;
		inset-inline-start: calc(var(--column-gap) / 2 + var(--folder-inset));
		box-sizing: border-box;
		inline-size: max-content;
		max-inline-size: max(var(--heading), 12rem);
		block-size: 100%;
		display: flex;
		align-items: center;
		gap: 0.35rem;
		padding-inline-start: 0.45rem;
		font-weight: 600;
	}
	.folder-caption img {
		inline-size: 0.9rem;
		block-size: 0.9rem;
		flex: none;
	}
	.viewport:focus-visible .active-folder .folder-caption > span {
		text-decoration: underline;
		text-underline-offset: 0.16rem;
	}
	.folder-wrap {
		position: absolute;
		inset-inline: 0;
		z-index: 2;
		pointer-events: none;
	}
	.folder-frame {
		--start-inset: calc(var(--column-gap) / 2 + var(--folder-inset));
		position: sticky;
		inset-inline-start: var(--start-inset);
		margin-inline-start: var(--start-inset);
		box-sizing: border-box;
		inline-size: calc(var(--member-width) - var(--column-gap) - var(--folder-inset) - var(--folder-end-inset));
		block-size: 100%;
		border-inline-start: 2px solid color-mix(in srgb, var(--folder-color) 70%, transparent);
		border-block-end: 1px solid color-mix(in srgb, var(--folder-color) 35%, transparent);
		border-radius: 0.45rem;
		background: linear-gradient(
			to bottom,
			color-mix(in srgb, var(--folder-color) 10%, transparent) 0 calc(var(--row) - 4px),
			color-mix(in srgb, var(--folder-color) 6%, transparent) var(--row)
		);
	}
	@media (prefers-reduced-motion: reduce) {
		.folder-caption :global(.arrow) {
			transition-duration: 0s;
		}
	}
	.member-name > span,
	.folder-caption > span {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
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
		padding: 2px calc(var(--column-gap) / 2);
	}
	.matrix-cell {
		display: flex;
		align-items: center;
		min-width: 0;
		height: 100%;
		padding: 0 0.25rem;
		border: 0;
		border-radius: 0.44rem;
		background: var(--preset-matrix-card);
		box-shadow: var(--preset-matrix-shadow);
	}
	.cell-content {
		display: flex;
		align-items: center;
		gap: 0.2rem;
		inline-size: 100%;
		min-inline-size: 0;
		padding-block: 2px;
	}
	.value-count {
		padding: 0 0.2rem;
		border: 0;
		border-radius: 0.25rem;
		background: transparent;
		font: inherit;
	}
	.value-count:hover,
	.value-count:focus-visible {
		background: color-mix(in srgb, var(--gc-color-text) 12%, transparent);
	}
	.matrix-cell :global(.number-property-container) {
		--gc-number-field-inline-size: 4rem;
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
	.column-header.custom-colored:not(.branch-parent, .last-loaded) {
		--line-color: var(--preset-color);
		background: color-mix(in srgb, var(--preset-color) 17%, var(--preset-matrix-card));
		box-shadow: var(--top-line), var(--preset-matrix-shadow);
	}
	.column-header.last-loaded {
		box-shadow: var(--top-line), var(--preset-matrix-shadow);
	}
	.column-header.branch-parent.last-loaded,
	.column-header.custom-colored.last-loaded {
		background: color-mix(in srgb, var(--wrap-color) 30%, var(--preset-matrix-card));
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
