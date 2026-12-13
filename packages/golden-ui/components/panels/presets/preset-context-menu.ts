import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
import type { UiPresetMembershipDestination } from '../../../generated/rust_protocol/UiPresetMembershipDestination';
import type { GraphState } from '../../../store/graph.svelte';
import { requestRemoveNodesById } from '../../../store/node-removal';
import { getPanelByType, showPanel } from '../../../store/ui-panels';
import type { UiNodeDto } from '../../../types';
import type { ContextMenuItem } from '../../common/context-menu';
import type { NodeContextMenuContributorEntry } from '../../common/node-context-menu-registry';
import managerIcon from '../../../style/icons/node/manager.svg';
import {
	isPresetNode,
	presetChildren,
	presetManagerNode,
	PRESET_GROUP_TYPE,
	PRESET_MANAGER_PANEL
} from './preset-model';
import { currentPresetProject, editPreset } from './preset-operations';

export const presetContextMenu: NodeContextMenuContributorEntry = {
	items({ node, graphState, session, closeMenu, presetSource }) {
		if (
			!graphState ||
			!session ||
			!presetSource ||
			(!presetSource.eligible && !presetSource.memberships.length)
		)
			return [];
		const manager = presetManagerNode(graphState);
		if (!manager) return [];
		const generation = session.projectGeneration;
		const sameSource = () =>
			currentPresetProject(session, generation) &&
			session.getNodeData(node.node_id)?.uuid === node.uuid;
		const current = () => sameSource() && !session.hasActiveEditSession;
		const groupNodes = presetChildren(graphState, manager).filter(
			(candidate) => candidate.node_type === PRESET_GROUP_TYPE
		);
		const action = (run: () => void | Promise<void>) => async () => {
			closeMenu();
			if (!current()) return;
			try {
				await run();
			} catch (error) {
				if (current())
					session.appendUiLogRecord(
						'error',
						'preset',
						error instanceof Error ? error.message : String(error)
					);
			}
		};
		const focusManager = () => {
			const panel =
				getPanelByType(PRESET_MANAGER_PANEL) ?? showPanel({ panelType: PRESET_MANAGER_PANEL });
			panel?.setActive();
		};
		const navigate = (uuid: string) => {
			const target = session.graph.state.nodesById.getByUuid(uuid);
			if (!target) return;
			focusManager();
			session.selectNode(target.node_id, 'REPLACE');
		};
		const apply = (edit: UiPresetEdit) =>
			action(async () => {
				const result = await editPreset(session, edit);
				if (!sameSource()) return;
				if (result.kind === 'addedMember') {
					focusManager();
					session.requestNodeSelection([
						{ node_id: result.memberNode, uuid: result.membership.member }
					]);
				}
				if (result.kind === 'captured' || result.kind === 'recalled') {
					for (const warning of result.warnings)
						session.appendUiLogRecord('warning', 'preset', warning);
				}
			});
		const add = (destination: UiPresetMembershipDestination) =>
			apply({ kind: 'addMember', source: node.uuid, destination });
		const items: ContextMenuItem[] = [];
		if (presetSource.eligible) {
			const existing = groupNodes.filter(
				(group) => !presetSource.memberships.some((membership) => membership.group === group.uuid)
			);
			if (existing.length) {
				items.push({
					id: 'presets-add-existing',
					label: 'Add to Group',
					submenu: existing.map((group) => ({
						id: group.uuid,
						label: group.meta.label,
						action: add({ kind: 'existingGroup', group: group.uuid })
					}))
				});
			}
			items.push({
				id: 'presets-add-new',
				label: 'Add to New Group',
				action: add({ kind: 'newGroup', label: 'Preset Group' })
			});
		}
		for (const { group, member } of presetSource.memberships) {
			const groupNode = graphState.nodesById.getByUuid(group);
			const membership = graphState.nodesById.getByUuid(member);
			if (!groupNode || !membership) continue;
			const presets = presetChildren(graphState, groupNode).find(
				(candidate) => candidate.decl_id === 'presets'
			);
			const related = presetItems(graphState, presets, (preset) => [
				{
					label: 'Capture This Element',
					action: apply({
						kind: 'capture',
						preset,
						mode: { kind: 'manualSelection', members: [member], slots: [] }
					})
				},
				{
					label: 'Update This Element',
					action: apply({ kind: 'capture', preset, mode: { kind: 'updateMember', member } })
				},
				{
					label: 'Recall This Element Now',
					action: apply({
						kind: 'recall',
						preset,
						mode: 'immediate',
						scope: { kind: 'member', member }
					})
				},
				{
					label: 'Timed Recall of This Element',
					action: apply({
						kind: 'recall',
						preset,
						mode: 'timed',
						scope: { kind: 'member', member }
					})
				},
				{ label: 'Go to Preset', action: action(() => navigate(preset)) }
			]);
			items.push({
				id: member,
				label: groupNode.meta.label,
				submenu: [
					{ label: 'Go to Membership', action: action(() => navigate(member)) },
					{
						label: 'Remove from Group',
						action: action(async () => {
							const target = session.graph.state.nodesById.getByUuid(member);
							if (!target) return;
							await requestRemoveNodesById([target.node_id], {
								graph: session.graph.state,
								sendIntent: (intent) => (current() ? session.sendIntent(intent) : Promise.resolve())
							});
						})
					},
					...(related.length ? [{ separator: true }, ...related] : [])
				]
			});
		}
		return items.length
			? [
					{
						id: 'node-presets',
						label: 'Presets',
						icon: managerIcon,
						disabled: !current(),
						submenu: items
					}
				]
			: [];
	}
};

function presetItems(
	graph: GraphState,
	parent: UiNodeDto | undefined,
	actions: (preset: string) => ContextMenuItem[]
): ContextMenuItem[] {
	return presetChildren(graph, parent)
		.filter(isPresetNode)
		.map((preset) => {
			const nested = presetItems(graph, preset, actions);
			return {
				id: preset.uuid,
				label: preset.meta.label,
				submenu: [
					...actions(preset.uuid),
					...(nested.length ? [{ separator: true }, ...nested] : [])
				]
			};
		});
}
