<script lang="ts">
	import { onMount } from 'svelte';
	import type { WorkbenchSession } from '../../store/workbench.svelte';
	import {
		extensionViews,
		openExtensionView,
		updateExtensionViews
	} from '../../store/extension-views.svelte';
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
						icon: view.icon,
						disabled: !session.isNodeEnabledInHierarchy(node.node_id),
						action: () => openExtensionView(session, view, node)
					}));
			}
		});
		return () => {
			unregisterNodeContextMenuContributor(contributor);
			updateExtensionViews(session, []);
		};
	});
</script>
