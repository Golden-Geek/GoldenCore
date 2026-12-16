<script lang="ts">
	import { onMount } from 'svelte';
	import type { WorkbenchSession } from '../../store/workbench.svelte';
	import {
		extensionViews,
		EXTENSION_VIEW_PANEL,
		updateExtensionViews
	} from '../../store/extension-views.svelte';
	import { getPanelByType, showPanel } from '../../store/ui-panels';
	import {
		registerNodeContextMenuContributor,
		unregisterNodeContextMenuContributor
	} from '../common/node-context-menu-registry';

	const { session }: { session: WorkbenchSession } = $props();
	const contributor = 'golden.extension-views';

	$effect(() => {
		void session.getCustomEventPayload('golden.extension_catalog_changed');
		if (session.status !== 'connected' || !session.client.extensionViews) {
			updateExtensionViews(session, []);
			return;
		}
		let current = true;
		void session.client
			.extensionViews()
			.then((items) => {
				if (current) updateExtensionViews(session, items);
			})
			.catch((error) => {
				if (current) {
					updateExtensionViews(session, []);
					console.error('[extension-views] Could not load editors', error);
				}
			});
		return () => {
			current = false;
		};
	});

	onMount(() => {
		registerNodeContextMenuContributor(contributor, {
			items: ({ node, session: owner }) => {
				if (owner !== session || !node.authored_type) return [];
				return extensionViews(session)
					.filter((view) => view.target === node.authored_type)
					.map((view) => ({
						id: `extension-view:${view.id}`,
						label: `Open ${view.label}`,
						disabled: !session.isNodeEnabledInHierarchy(node.node_id),
						action: () => {
							const anchor = getPanelByType(EXTENSION_VIEW_PANEL) ?? getPanelByType('outliner');
							showPanel({
								panelType: EXTENSION_VIEW_PANEL,
								panelId: `${EXTENSION_VIEW_PANEL}:${view.id}:${node.uuid}`,
								title: `${view.label} · ${node.meta.label}`,
								position: anchor
									? {
											referencePanelId: anchor.panelId,
											direction: anchor.panelType === EXTENSION_VIEW_PANEL ? 'within' : 'right'
										}
									: undefined,
								params: { editor: view.id, targetUuid: node.uuid }
							});
						}
					}));
			}
		});
		return () => {
			unregisterNodeContextMenuContributor(contributor);
			updateExtensionViews(session, []);
		};
	});
</script>
