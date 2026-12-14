import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
import type { UiPresetQueryResult } from '../../../generated/rust_protocol/UiPresetQueryResult';
import type { GraphState } from '../../../store/graph.svelte';
import { requestRemoveNodesById } from '../../../store/node-removal';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import type { UiNodeDto } from '../../../types';
import type { ContextMenuItem } from '../../common/context-menu';
import type { NodeContextMenuContributorEntry } from '../../common/node-context-menu-registry';
import managerIcon from '../../../style/icons/node/manager.svg';
import playIcon from '../../../style/icons/play.svg';
import {
	isPresetNode,
	presetChildren,
	presetManagerNode,
	PRESET_GROUP_TYPE,
	PRESET_TYPE
} from './preset-model';
import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';
import { openPresetSave } from './preset-save.svelte';

export async function presetParticipation(
	session: WorkbenchSession,
	graph: GraphState,
	source: Extract<UiPresetQueryResult, { kind: 'forSource' }>,
	isCurrent: () => boolean
): Promise<Set<string>> {
	const participating = new Set<string>();
	for (const { group, member } of source.memberships) {
		const folder = presetChildren(graph, graph.nodesById.getByUuid(group)).find(
			(node) => node.decl_id === 'presets'
		);
		const pending = presetChildren(graph, folder).filter(isPresetNode).reverse();
		while (pending.length && isCurrent()) {
			const batch: string[] = [];
			while (pending.length && batch.length < 128) {
				const preset = pending.pop()!;
				batch.push(preset.uuid);
				pending.push(...presetChildren(graph, preset).filter(isPresetNode).reverse());
			}
			const result = await inspectPreset(session, {
				kind: 'participation',
				member,
				presets: batch
			});
			for (const preset of result.presets) participating.add(preset);
		}
	}
	return participating;
}

export const presetContextMenu: NodeContextMenuContributorEntry = {
	items({ node, graphState: graph, session, closeMenu, presetSource, participatingPresets }) {
		if (!graph || !session) return [];
		const generation = session.projectGeneration;
		const current = () =>
			currentPresetProject(session, generation) &&
			session.getNodeData(node.node_id)?.uuid === node.uuid &&
			!session.hasActiveEditSession;
		const action = (run: () => void | Promise<void>) => async () => {
			closeMenu();
			if (!current()) return;
			try {
				await run();
			} catch (error) {
				if (currentPresetProject(session, generation))
					session.appendUiLogRecord('error', 'preset', String(error));
			}
		};
		const apply = (edit: UiPresetEdit) =>
			action(async () => {
				const result = await editPreset(session, edit);
				if (!currentPresetProject(session, generation)) return;
				if (result.kind === 'captured' || result.kind === 'recalled')
					for (const warning of result.warnings)
						session.appendUiLogRecord('warning', 'preset', warning);
			});

		if (node.node_type === PRESET_TYPE) {
			return [
				{
					id: 'preset-save',
					label: 'Save',
					icon: managerIcon,
					action: action(() => openPresetSave(session, node.uuid))
				},
				{
					id: 'preset-load',
					label: 'Load',
					icon: playIcon,
					action: apply({
						kind: 'recall',
						preset: node.uuid,
						mode: 'timed',
						scope: { kind: 'all' }
					})
				},
				{
					id: 'preset-set',
					label: 'Set',
					action: apply({
						kind: 'recall',
						preset: node.uuid,
						mode: 'immediate',
						scope: { kind: 'all' }
					})
				},
				{
					id: 'preset-update',
					label: 'Update',
					action: apply({ kind: 'capture', preset: node.uuid, mode: { kind: 'update' } })
				}
			];
		}
		if (!presetSource) return [];
		const manager = presetManagerNode(graph);
		if (!manager) return [];

		const groups = presetChildren(graph, manager).filter(
			(node) => node.node_type === PRESET_GROUP_TYPE
		);
		const memberByGroup = new Map(
			presetSource.memberships.map(({ group, member }) => [group, member])
		);
		const groupItems = (choose: (group: UiNodeDto, preset: UiNodeDto) => ContextMenuItem | null) =>
			groups.flatMap((group) => {
				const root = presetChildren(graph, group).find((child) => child.decl_id === 'presets');
				const items = presetItems(graph, root, (preset) => choose(group, preset));
				return items.length ? [{ id: group.uuid, label: group.meta.label, submenu: items }] : [];
			});
		const save = (group: UiNodeDto, preset: UiNodeDto): ContextMenuItem | null => {
			const addToGroup = !memberByGroup.has(group.uuid);
			if (addToGroup && !presetSource.eligible) return null;
			const run = apply({
				kind: 'saveSource',
				preset: preset.uuid,
				source: node.uuid,
				add_to_group: addToGroup
			});
			return addToGroup
				? {
						submenu: [
							{
								id: 'confirm-add-and-save',
								label: 'Add to ' + group.meta.label + ' and Save',
								action: run
							}
						]
					}
				: { action: run };
		};
		const remove = (group: UiNodeDto, preset: UiNodeDto): ContextMenuItem | null => {
			const member = memberByGroup.get(group.uuid);
			if (!member || !participatingPresets?.has(preset.uuid)) return null;
			return {
				action: apply({ kind: 'excludeMember', preset: preset.uuid, member, excluded: true })
			};
		};
		const withLast = (
			list: ContextMenuItem[],
			choose: (group: UiNodeDto, preset: UiNodeDto) => ContextMenuItem | null
		): ContextMenuItem[] => {
			const last = presetSource.lastLoaded
				? graph.nodesById.getByUuid(presetSource.lastLoaded)
				: null;
			if (!last) return list;
			let owner = last;
			while (owner.node_type !== PRESET_GROUP_TYPE) {
				const parent = graph.parentById.get(owner.node_id);
				const next = parent === undefined ? null : graph.nodesById.get(parent);
				if (!next) return list;
				owner = next;
			}
			const choice = choose(owner, last);
			return choice
				? [
						{ ...choice, id: 'last-loaded', label: 'Last Loaded', title: last.meta.label },
						{ separator: true },
						...list
					]
				: list;
		};
		const removeGroups = (ids: string[]) =>
			action(async () => {
				const targets = ids.flatMap((id) => {
					const member = session.graph.state.nodesById.getByUuid(id);
					return member ? [member.node_id] : [];
				});
				if (targets.length)
					await requestRemoveNodesById(targets, {
						graph: session.graph.state,
						sendIntent: (intent) => (current() ? session.sendIntent(intent) : Promise.resolve())
					});
			});
		const saveList = withLast(groupItems(save), save);
		const removeList = withLast(groupItems(remove), remove);
		const groupList = groups.flatMap((group) => {
			const member = memberByGroup.get(group.uuid);
			return member
				? [{ id: group.uuid, label: group.meta.label, action: removeGroups([member]) }]
				: [];
		});
		const disabled = !current();
		return [
			...(saveList.length
				? [
						{
							id: 'save-to-preset',
							label: 'Save to Preset',
							icon: managerIcon,
							disabled,
							submenu: saveList
						}
					]
				: []),
			...(removeList.length
				? [{ id: 'remove-from-preset', label: 'Remove from Preset', disabled, submenu: removeList }]
				: []),
			...(groupList.length
				? [
						{ id: 'remove-from-group', label: 'Remove from Group', disabled, submenu: groupList },
						{
							id: 'remove-from-all-presets',
							label: 'Remove from All',
							disabled,
							action: removeGroups([...memberByGroup.values()])
						}
					]
				: [])
		];
	}
};

function presetItems(
	graph: GraphState,
	parent: UiNodeDto | undefined,
	choose: (preset: UiNodeDto) => ContextMenuItem | null
): ContextMenuItem[] {
	return presetChildren(graph, parent)
		.filter(isPresetNode)
		.flatMap((preset) => {
			const nested = presetItems(graph, preset, choose);
			const operation = choose(preset);
			if (!nested.length && !operation) return [];
			if (!nested.length) return [{ ...operation, id: preset.uuid, label: preset.meta.label }];
			return [
				{
					id: preset.uuid,
					label: preset.meta.label,
					submenu: operation
						? [{ ...operation, label: preset.meta.label }, { separator: true }, ...nested]
						: nested
				}
			];
		});
}
