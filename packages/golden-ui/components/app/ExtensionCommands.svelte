<script lang="ts">
	import { onMount } from 'svelte';
	import type { ExtensionItemCommand } from '../../generated/extension_contracts/ExtensionItemCommand';
	import {
		executeCommand,
		getCommandShortcutHint,
		isExtensionCommandId,
		registerExtensionCommand,
		restoreExtensionShortcuts,
		type ExtensionCommandId
	} from '../../store/commands.svelte';
	import type { WorkbenchSession } from '../../store/workbench.svelte';
	import type { ContextMenuItem } from '../common/context-menu';
	import {
		registerNodeContextMenuContributor,
		unregisterNodeContextMenuContributor
	} from '../common/node-context-menu-registry';
	import ExtensionCommandShortcuts from './ExtensionCommandShortcuts.svelte';
	import HeaderMenu from './HeaderMenu.svelte';

	type ItemCommand = ExtensionItemCommand & { id: ExtensionCommandId };
	const { session }: { session: WorkbenchSession } = $props();
	let commands = $state<ItemCommand[]>([]);
	let shortcutsOpen = $state(false);

	const matchesTarget = (command: ItemCommand, node: { node_type: string; authored_type?: string | null }) =>
		command.targetAuthoredType
			? node.authored_type === command.targetAuthoredType
			: node.node_type === command.targetNodeType;

	const canInvoke = (command: ItemCommand, uuid: string | null): boolean => {
		if (session.status !== 'connected' || !uuid) return false;
		const node = session.graph.state.nodesById.getByUuid(uuid);
		return Boolean(
			node &&
			matchesTarget(command, node) &&
			session.isNodeEnabledInHierarchy(node.node_id)
		);
	};

	const menuItem = (command: ItemCommand, targetUuid?: string): ContextMenuItem => ({
		id: command.id,
		commandId: command.id,
		label: command.label,
		disabled: !canInvoke(command, targetUuid ?? session.selectedNodeUuid),
		action: () => {
			void executeCommand(command.id, { source: 'menu', targetUuid });
		}
	});

	const menuItems = $derived<ContextMenuItem[]>([
		...commands
			.filter((command) => command.placements.includes('menu'))
			.map((command) => menuItem(command)),
		{ separator: true },
		{
			id: 'command-shortcuts',
			label: 'Command Shortcuts…',
			action: () => {
				shortcutsOpen = true;
			}
		}
	]);
	const toolbar = $derived(commands.filter((command) => command.placements.includes('toolbar')));

	$effect(() => {
		void session.getCustomEventPayload('golden.extension_catalog_changed');
		if (session.status !== 'connected' || !session.client.extensionCommands) {
			commands = [];
			return;
		}
		let current = true;
		void session.client
			.extensionCommands()
			.then((items) => {
				if (current)
					commands = items.filter((item): item is ItemCommand => isExtensionCommandId(item.id));
			})
			.catch((error) => {
				if (current) console.error('[extension-commands] Could not load commands', error);
			});
		return () => {
			current = false;
		};
	});

	$effect(() => {
		const unregister = commands.map((command) =>
			registerExtensionCommand(command.id, command.label, async ({ targetUuid }) => {
				const target = targetUuid ?? session.selectedNodeUuid;
				if (!target || !canInvoke(command, target)) return false;
				await session
					.sendIntent({
						kind: 'invokeAppOperation',
						namespace: 'golden.extension-command',
						operation: 'invoke',
						payload: { id: command.id, target }
					})
					.catch((error) => console.error(`[extension-commands] ${command.label} failed`, error));
				return true;
			})
		);
		return () => {
			unregister.forEach((remove) => remove());
		};
	});

	onMount(() => {
		restoreExtensionShortcuts();
		const contributor = 'golden.extension-commands';
		registerNodeContextMenuContributor(contributor, {
			items: ({ node, session: contextSession }) =>
				contextSession === session
					? commands
							.filter(
								(command) =>
									matchesTarget(command, node) &&
									command.placements.includes('nodeContext')
							)
							.map((command) => menuItem(command, node.uuid))
					: []
		});
		return () => unregisterNodeContextMenuContributor(contributor);
	});
</script>

{#if commands.length > 0}
	<HeaderMenu label="Commands" items={menuItems} />
	{#if toolbar.length > 0}
		<div class="toolbar" role="group" aria-label="Extension commands">
			{#each toolbar as command (command.id)}
				{@const shortcut = getCommandShortcutHint(command.id)}
				<button
					type="button"
					title={shortcut ? `${command.label} (${shortcut})` : command.label}
					disabled={!canInvoke(command, session.selectedNodeUuid)}
					onclick={() => void executeCommand(command.id, { source: 'api' })}>
					{command.label}
				</button>
			{/each}
		</div>
	{/if}
	{#if shortcutsOpen}
		<ExtensionCommandShortcuts
			{commands}
			close={() => {
				shortcutsOpen = false;
			}} />
	{/if}
{/if}

<style>
	.toolbar {
		display: flex;
		gap: 0.25rem;
		max-inline-size: 30vw;
		overflow-x: auto;
		scrollbar-width: thin;
	}

	button {
		padding: 0.18rem 0.5rem;
		white-space: nowrap;
	}
</style>
