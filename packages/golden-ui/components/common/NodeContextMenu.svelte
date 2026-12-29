<script lang="ts">
	import { onMount } from 'svelte';
	import ContextMenu from './ContextMenu.svelte';
	import NodeColorMenu from './NodeColorMenu.svelte';
	import { nodeColorMenuItems, nodeColorTarget } from './node-color-menu';
	import NodeConstraintMenu from './NodeConstraintMenu.svelte';
	import { appState } from '../../store/workbench.svelte';
	import { createUserItemAndSelect, sendPatchMetaIntent } from '../../store/ui-intents';
	import { requestRemoveNodesById } from '../../store/node-removal';
	import { executeCommand } from '../../store/commands.svelte';
	import type { ContextMenuAnchor, ContextMenuItem } from './context-menu';
	import {
		closeNodeContextMenu,
		nodeContextMenuState,
		openNodeContextMenu
	} from '../../store/node-context-menu.svelte';
	import { resolveNodeContextMenuItems } from './node-context-menu-registry';
	import type { NodeId, UiCreatableUserItem, UiNodeDto } from '../../types';
	import { getMainViewportBounds, remToPx } from './floating-panel';
	import { buildCreatableItemMenu } from './creatable-item-menu';
	import { getPanelByType, showPanel } from '../../store/ui-panels';
	import { PERSISTED_PANEL_STATE_KEY } from '../../dockview/panel-persistence';
	import { copyTextToClipboard } from '../../utils/clipboard';
	import { requestOscAddress } from '../../store/session/osc-address';
	import addIcon from '../../style/icons/node/add.svg';
	import copyPathIcon from '../../style/icons/copy.svg';
	import settingsIcon from '../../style/icons/settings.svg';
	import duplicateIcon from '../../style/icons/duplicate.svg';
	import deleteIcon from '../../style/icons/delete.svg';
	import { resolveActionIcon } from './action-icons';
	import watchIcon from '../../style/icons/watch.svg';
	import type { UiPresetQueryResult } from '../../generated/rust_protocol/UiPresetQueryResult';
	import {
		presetAncestor,
		presetChildren,
		PRESET_GROUP_TYPE,
		presetManagerNode,
		PRESET_MANAGER_TYPE
	} from '../panels/presets/preset-model';
	import { presetParticipation } from '../panels/presets/preset-context-menu';
	import { currentPresetProject, inspectPreset } from '../panels/presets/preset-operations';

	interface ResolvedNodeTarget {
		nodeId: NodeId;
		host: HTMLElement;
	}

	interface InspectorPanelPersistedState {
		inspectorLocked: boolean;
		inspectorLockedNodeId: NodeId;
	}

	let session = $derived(appState.session);
	let graphState = $derived(session?.graph.state ?? null);
	let contextNodeId = $derived(nodeContextMenuState.nodeId);
	let contextPosition = $derived(nodeContextMenuState.position);
	let menuTreeDiv: HTMLDivElement | null = $state(null);
	let constraints = $state<ReturnType<typeof NodeConstraintMenu>>();
	let colors = $state<ReturnType<typeof NodeColorMenu>>();

	const closeMenu = (): void => {
		constraints?.close();
		closeNodeContextMenu();
	};

	const resolveNodeTarget = (target: EventTarget | null): ResolvedNodeTarget | null => {
		if (!(target instanceof Element)) {
			return null;
		}
		const host = target.closest<HTMLElement>('[data-node-id]');
		if (!host) {
			return null;
		}
		const rawNodeId = host.dataset.nodeId;
		if (!rawNodeId) {
			return null;
		}
		const parsed = Number(rawNodeId);
		if (!Number.isFinite(parsed)) {
			return null;
		}
		return {
			nodeId: parsed,
			host
		};
	};

	const applyPanelPosition = (node: HTMLElement, anchorElement: HTMLElement | null): void => {
		if (!anchorElement) {
			return;
		}

		const bounds = getMainViewportBounds();
		const paddingPx = remToPx(0.45);
		const gapPx = remToPx(0.35);
		const viewportMaxInlineSize = Math.max(1, bounds.width - paddingPx * 2);
		const maxBlockSize = Math.max(1, bounds.height - paddingPx * 2);
		node.style.setProperty('--gc-node-context-panel-max-inline-size', `${viewportMaxInlineSize}px`);
		node.style.maxInlineSize = `${viewportMaxInlineSize}px`;
		node.style.maxBlockSize = `${maxBlockSize}px`;

		const anchorRect = anchorElement.getBoundingClientRect();
		const menuRect =
			anchorElement.closest<HTMLElement>('.gc-context-menu')?.getBoundingClientRect() ?? anchorRect;
		const initialRect = node.getBoundingClientRect();

		const minLeft = bounds.left + paddingPx;
		const maxRight = bounds.right - paddingPx;
		const minTop = bounds.top + paddingPx;

		const rightSpace = Math.max(1, maxRight - menuRect.right - gapPx);
		const leftSpace = Math.max(1, menuRect.left - minLeft - gapPx);
		const minimumComfortWidth = remToPx(16);
		const preferredWidth = Math.max(initialRect.width, minimumComfortWidth);
		const shouldOpenLeft = rightSpace < preferredWidth;
		const sideSpace = shouldOpenLeft ? leftSpace : rightSpace;
		const availablePanelWidth =
			sideSpace >= minimumComfortWidth
				? Math.min(preferredWidth, sideSpace)
				: Math.min(preferredWidth, viewportMaxInlineSize);

		node.style.setProperty('--gc-node-context-panel-max-inline-size', `${availablePanelWidth}px`);
		node.style.maxInlineSize = `${availablePanelWidth}px`;

		const rect = node.getBoundingClientRect();
		const maxTop = Math.max(minTop, bounds.bottom - rect.height - paddingPx);

		if (shouldOpenLeft) {
			const viewportRight = typeof window === 'undefined' ? bounds.right : window.innerWidth;
			node.style.left = 'auto';
			node.style.right = `${Math.max(0, viewportRight - (menuRect.left - gapPx))}px`;
		} else {
			node.style.right = 'auto';
			node.style.left = `${Math.min(maxRight - rect.width, menuRect.right + gapPx)}px`;
		}
		node.style.top = `${Math.min(Math.max(minTop, anchorRect.top), maxTop)}px`;
	};

	const captureMenuTree = (node: HTMLDivElement | null): void => {
		menuTreeDiv = node;
	};

	const isInsideCurrentMenuTree = (target: EventTarget | null): boolean => {
		if (!(target instanceof Node)) {
			return false;
		}
		return menuTreeDiv?.contains(target) === true;
	};

	const handleWindowContextMenu = (event: MouseEvent): void => {
		if (event.target instanceof Element && event.target.closest('[data-local-context-menu]')) {
			return;
		}
		event.preventDefault();
		event.stopPropagation();

		if (isInsideCurrentMenuTree(event.target)) {
			return;
		}

		const target = resolveNodeTarget(event.target);
		if (!target || !graphState?.nodesById.has(target.nodeId)) {
			closeMenu();
			return;
		}

		event.preventDefault();
		event.stopPropagation();

		let nextX = event.clientX;
		let nextY = event.clientY;
		if (nextX === 0 && nextY === 0) {
			const rect = target.host.getBoundingClientRect();
			nextX = rect.left + rect.width / 2;
			nextY = rect.top + rect.height / 2;
		}

		openNodeContextMenu(target.nodeId, nextX, nextY, {
			creationSelection: target.host.closest('[data-catalog-creation-selection]')
				? 'catalog'
				: 'created',
			showChildCreation:
				target.host.closest<HTMLElement>('[data-node-context-child-creation]')?.dataset
					.nodeContextChildCreation !== 'false'
		});
	};

	const handleWindowViewportChange = (): void => {
		constraints?.reposition();
	};

	onMount(() => {
		window.addEventListener('contextmenu', handleWindowContextMenu, true);
		window.addEventListener('resize', handleWindowViewportChange);
		window.addEventListener('scroll', handleWindowViewportChange, true);

		return () => {
			window.removeEventListener('contextmenu', handleWindowContextMenu, true);
			window.removeEventListener('resize', handleWindowViewportChange);
			window.removeEventListener('scroll', handleWindowViewportChange, true);
		};
	});

	let activeNode = $derived.by((): UiNodeDto | null => {
		if (contextNodeId === null || !graphState) {
			return null;
		}
		return graphState.nodesById.get(contextNodeId) ?? null;
	});

	$effect(() => {
		if (contextNodeId === null) {
			return;
		}
		if (activeNode !== null) {
			return;
		}
		closeMenu();
	});

	let parentNode = $derived.by((): UiNodeDto | null => {
		if (!activeNode || !graphState) {
			return null;
		}
		const parentId = graphState.parentById.get(activeNode.node_id);
		if (parentId === undefined) {
			return null;
		}
		return graphState.nodesById.get(parentId) ?? null;
	});

	let isRoot = $derived(Boolean(activeNode && graphState?.rootId === activeNode.node_id));
	let canDelete = $derived(
		Boolean(activeNode && activeNode.meta.user_permissions.can_remove_and_duplicate && !isRoot)
	);
	let canCopy = $derived(
		Boolean(activeNode && activeNode.meta.user_permissions.can_remove_and_duplicate && !isRoot)
	);
	let canDuplicate = $derived.by((): boolean => {
		if (!activeNode || !parentNode || isRoot) {
			return false;
		}
		if (!activeNode.meta.user_permissions.can_remove_and_duplicate) {
			return false;
		}
		return (
			parentNode.accepted_user_item_kinds.includes('*') ||
			parentNode.accepted_user_item_kinds.includes(activeNode.user_item_kind)
		);
	});
	let canSetColor = $derived(Boolean(activeNode?.meta.user_permissions.can_edit_color));
	let canSetConstraints = $derived(
		Boolean(
			activeNode?.meta.user_permissions.can_edit_constraints && activeNode.data.kind === 'parameter'
		)
	);
	let presetCandidate = $derived(
		presetManagerNode(graphState) && !presetAncestor(graphState, activeNode, PRESET_MANAGER_TYPE)
			? (activeNode?.uuid ?? null)
			: null
	);
	let activePresetSource = $state.raw<{
		source: string;
		value: Extract<UiPresetQueryResult, { kind: 'forSource' }>;
		participating?: Set<string>;
	} | null>(null);
	let presetLookupPending = $state(false);
	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const source = presetCandidate;
		const aspect = nodeContextMenuState.presetAspect;
		void owner?.currentHistoryStateId;
		let cancelled = false;
		activePresetSource = null;
		presetLookupPending = false;
		if (owner && source && owner.status === 'connected' && !owner.loading.visible) {
			presetLookupPending = true;
			void inspectPreset<'forSource'>(owner, { kind: 'forSource', source }).then(
				async (result) => {
					const current = () => !cancelled && currentPresetProject(owner, generation);
					if (!current()) return;
					presetLookupPending = false;
					activePresetSource = { source, value: result };
					try {
						const participating = await presetParticipation(
							owner,
							owner.graph.state,
							result,
							current,
							aspect ? { node: source, aspect } : undefined
						);
						if (current()) activePresetSource = { source, value: result, participating };
					} catch {
						/* Save remains available if participation lookup fails. */
					}
				},
				() => {
					if (!cancelled) presetLookupPending = false;
				}
			);
		}
		return () => {
			cancelled = true;
		};
	});
	let customNodeContextMenuItems = $derived.by((): ContextMenuItem[] => {
		if (!activeNode) {
			return [];
		}
		return resolveNodeContextMenuItems({
			node: activeNode,
			parentNode,
			graphState,
			session,
			presetSource:
				activePresetSource?.source === activeNode.uuid ? activePresetSource.value : null,
			participatingPresets: activePresetSource?.participating,
			presetAspect: nodeContextMenuState.presetAspect,
			closeMenu,
			patchMeta: sendPatchMetaIntent
		});
	});
	const creationNode = $derived(
		activeNode?.node_type === PRESET_GROUP_TYPE
			? presetChildren(graphState, activeNode).find((child) => child.decl_id === 'presets')
			: activeNode
	);
	let creatableItems = $derived(creationNode?.creatable_user_items ?? []);

	const relativeDeclPath = (targetNodeId: NodeId): string => {
		if (!graphState || graphState.rootId === null) {
			return '';
		}
		if (targetNodeId === graphState.rootId) {
			return '';
		}

		const reversed: string[] = [];
		let current: NodeId | undefined = targetNodeId;
		while (current !== undefined && current !== graphState.rootId) {
			const currentNode = graphState.nodesById.get(current);
			if (!currentNode) {
				return '';
			}
			reversed.push(currentNode.decl_id);
			current = graphState.parentById.get(current);
		}

		if (current !== graphState.rootId) {
			return '';
		}

		reversed.reverse();
		return reversed.join('/');
	};

	let scriptControlPath = $derived(activeNode ? relativeDeclPath(activeNode.node_id) : '');

	const copyScriptControlPath = (): void => {
		const value = scriptControlPath.length > 0 ? scriptControlPath : '.';
		void copyTextToClipboard(value);
	};

	const duplicateNode = (): void => {
		if (!session || !activeNode || !canDuplicate || !parentNode) {
			return;
		}
		void session
			.sendIntent({
				kind: 'duplicateNode',
				source: activeNode.node_id,
				new_parent: parentNode.node_id
			})
			.catch(() => {});
	};

	const deleteNode = (): void => {
		if (!session || !activeNode || !canDelete) {
			return;
		}
		void requestRemoveNodesById([activeNode.node_id]).catch(() => {});
	};

	const selectCopyScriptControlPath = (_event: MouseEvent): void => {
		copyScriptControlPath();
		closeMenu();
	};

	const selectCopyOscAddress = (): void => {
		const current = session;
		const node = activeNode;
		closeMenu();
		if (!current || !node) return;
		void requestOscAddress(current, node.node_id)
			.then((address) => {
				if (address && appState.session === current) return copyTextToClipboard(address);
			})
			.catch((error) => console.warn('[ui] OSC address copy failed', error));
	};

	const selectCopyNode = (_event: MouseEvent): void => {
		if (!activeNode) {
			return;
		}
		session?.selectNode(activeNode.node_id, 'REPLACE');
		void executeCommand('edit.copy', { source: 'menu' });
		closeMenu();
	};

	const selectCutNode = (): void => {
		if (!activeNode || !canCopy || !canDelete) return;
		session?.selectNode(activeNode.node_id, 'REPLACE');
		void executeCommand('edit.cut', { source: 'menu' });
		closeMenu();
	};

	const selectPasteNode = (_event: MouseEvent): void => {
		if (!creationNode) {
			return;
		}
		session?.selectNode(creationNode.node_id, 'REPLACE');
		void executeCommand('edit.paste', { source: 'menu' });
		closeMenu();
	};

	const createUserItem = (item: UiCreatableUserItem): void => {
		if (!activeNode) {
			return;
		}
		if (creationNode)
			void createUserItemAndSelect(
				creationNode.node_id,
				item,
				nodeContextMenuState.creationSelection
			);
		closeMenu();
	};

	const selectDuplicateNode = (_event: MouseEvent): void => {
		duplicateNode();
		closeMenu();
	};

	const selectDeleteNode = (_event: MouseEvent): void => {
		deleteNode();
		closeMenu();
	};

	const spawnLockedInspector = (targetNode: UiNodeDto): void => {
		const firstInspectorPanel = getPanelByType('inspector');
		const panelId = `inspector-watch-${targetNode.node_id}-${Date.now().toString(36)}-${Math.floor(
			Math.random() * 0x100000
		).toString(36)}`;

		showPanel({
			panelType: 'inspector',
			panelId,
			title: `Inspector: ${targetNode.meta.label}`,
			params: {
				[PERSISTED_PANEL_STATE_KEY]: {
					inspectorLocked: true,
					inspectorLockedNodeId: targetNode.node_id
				} satisfies InspectorPanelPersistedState
			},
			position: firstInspectorPanel
				? {
						referencePanelId: firstInspectorPanel.panelId,
						direction: 'within'
					}
				: undefined
		});
	};

	let rootMenuItems = $derived.by((): ContextMenuItem[] => {
		if (!activeNode) {
			return [];
		}
		if (nodeContextMenuState.presetAspect) {
			return customNodeContextMenuItems.length ? customNodeContextMenuItems : [{
				label: presetLookupPending ? 'Finding presets…' : 'No preset destinations',
				disabled: true
			}];
		}
		const showChildCreation = nodeContextMenuState.showChildCreation;
		const canPaste =
			showChildCreation &&
			(activeNode.accepted_user_item_kinds.length > 0 || creatableItems.length > 0);

		const items: ContextMenuItem[] = [];
		const section = (entries: ContextMenuItem[]) => {
			if (!entries.length) return;
			if (items.length) items.push({ separator: true });
			items.push(...entries);
		};
		section(nodeContextMenuState.additionalItems);
		if (showChildCreation && creatableItems.length === 1) {
			const item = creatableItems[0];
			section([
				{
					id: 'create-child',
					label: 'Add ' + item.label,
					icon: addIcon,
					action: () => createUserItem(item)
				}
			]);
		} else if (showChildCreation && creatableItems.length) {
			section([
				{
					id: 'create-child',
					label: 'Add',
					icon: addIcon,
					submenu: buildCreatableItemMenu(creatableItems, createUserItem)
				}
			]);
		}
		const edits: ContextMenuItem[] = [];
		if (canCopy)
			edits.push({
				id: 'copy',
				label: 'Copy',
				commandId: 'edit.copy',
				icon: copyPathIcon,
				action: selectCopyNode
			});
		if (canCopy && canDelete)
			edits.push({ id: 'cut', label: 'Cut', commandId: 'edit.cut', action: selectCutNode });
		if (canPaste)
			edits.push({
				id: 'paste',
				label: 'Paste',
				commandId: 'edit.paste',
				icon: copyPathIcon,
				action: selectPasteNode
			});
		if (canDuplicate)
			edits.push({
				id: 'duplicate',
				label: 'Duplicate',
				commandId: 'edit.duplicate',
				icon: duplicateIcon,
				action: selectDuplicateNode
			});
		if (canDelete)
			edits.push({
				id: 'delete',
				label: 'Delete',
				commandId: 'edit.deleteSelection',
				color: 'color-mix(in srgb, #ff8b8b 82%, white 18%)',
				hoverColor: 'color-mix(in srgb, #ff5c5b 23%, transparent)',
				icon: resolveActionIcon('remove', deleteIcon),
				action: selectDeleteNode
			});
		section(edits);
		if (canSetColor && session)
			section(
				nodeColorMenuItems(
					nodeColorTarget(session, activeNode),
					(target, point) => colors?.open(target, point),
					closeMenu
				)
			);
		const presetIds = new Set([
			'save-to-preset',
			'remove-from-preset',
			'remove-from-group',
			'remove-from-all-presets',
			'preset-save',
			'preset-load',
			'preset-set',
			'preset-update'
		]);
		section(customNodeContextMenuItems.filter((item) => item.id && presetIds.has(item.id)));
		section([
			...(session?.client.oscAddress
				? [
						{
							id: 'copy-osc-address',
							label: 'Copy OSC Address',
							icon: copyPathIcon,
							action: selectCopyOscAddress
						}
					]
				: []),
			{
				id: 'copy-script-control-path',
				label: 'Copy Script Address',
				icon: copyPathIcon,
				action: selectCopyScriptControlPath
			}
		]);
		section([
			...(canSetConstraints
				? [
						{
							id: 'set-constraints',
							label: 'Set Constraints',
							icon: settingsIcon,
							submenu: constraints?.menuItems(activeNode) ?? []
						}
					]
				: []),
			...customNodeContextMenuItems.filter((item) => !item.id || !presetIds.has(item.id))
		]);
		items.push({ separator: true });
		items.push({
			id: 'watch',
			label: 'Watch in Inspector',
			icon: watchIcon,
			action: () => {
				if (!activeNode) {
					return;
				}
				session?.selectNode(activeNode.node_id);
				closeMenu();
			}
		});
		items.push({
			id: 'watch-locked-inspector',
			label: 'Watch in Locked Inspector',
			icon: watchIcon,
			action: () => {
				if (!activeNode) {
					return;
				}
				spawnLockedInspector(activeNode);
				closeMenu();
			}
		});

		return items;
	});

	let menuAnchor = $derived.by((): ContextMenuAnchor | null => {
		if (contextNodeId === null) {
			return null;
		}
		return {
			kind: 'point',
			x: contextPosition.x,
			y: contextPosition.y
		};
	});
	let menuItems = $derived(rootMenuItems);
	let showMenu = $derived(contextNodeId !== null && activeNode !== null && menuItems.length > 0);

	$effect(() => {
		if (contextNodeId === null) {
			return;
		}
		if (menuItems.length > 0) {
			return;
		}
		closeMenu();
	});
</script>

<ContextMenu
	open={showMenu}
	items={menuItems}
	anchor={menuAnchor}
	insideElements={[menuTreeDiv, ...(constraints?.insideElements() ?? [])]}
	closeOnContextMenuOutside={false}
	closeOnSelect={false}
	minWidthRem={12}
	zIndex={1300}
	menuClassName="gc-node-context-menu"
	onOpenChange={(nextOpen) => {
		if (!nextOpen) {
			closeMenu();
		}
	}}
	onMenuTreeMount={captureMenuTree} />

<NodeColorMenu bind:this={colors} />

<NodeConstraintMenu
	bind:this={constraints}
	visible={showMenu}
	resolveNode={(id) => graphState?.nodesById.get(id) ?? null}
	positionPanel={applyPanelPosition}
	onclose={closeMenu} />

<style>
	:global(.gc-node-context-menu) {
		min-inline-size: 12rem;
	}

	:global(.gc-node-context-menu .gc-context-item) {
		font-size: 0.78rem;
	}

	:global(.gc-node-context-menu .gc-context-item.gc-node-context-item-open) {
		background: color-mix(in srgb, var(--gc-color-selection) 24%, transparent);
	}
</style>
