<script lang="ts">
	import { appState } from '../../../store/workbench.svelte';
	import type { NodeInspectorComponentProps } from '../inspector/node-inspector-registry';
	import PresetMember from './PresetMember.svelte';
	import PresetMemberList from './PresetMemberList.svelte';
	import {
		presetAncestor,
		presetChildren,
		PRESET_GROUP_TYPE,
		PRESET_MEMBER_TYPE,
		PRESET_TYPE
	} from './preset-model';

	let {
		node,
		collapsed,
		defaultHeader,
		defaultContent,
		defaultChildren
	}: NodeInspectorComponentProps = $props();
	const graph = $derived(appState.session?.graph.state ?? null);
	const group = $derived(presetAncestor(graph, node, PRESET_GROUP_TYPE));
	const root = $derived(presetChildren(graph, group).find((child) => child.decl_id === 'members'));
	const preset = $derived(node.node_type === PRESET_TYPE ? node : null);
</script>

{@render defaultHeader?.()}
{#if !collapsed}
	{#if node.node_type === PRESET_MEMBER_TYPE}
		{@render defaultContent?.(selectedMember)}
	{:else}
		{@render defaultChildren?.(undefined, (child) =>
			['transition', 'load', 'direct_load'].includes(child.decl_id)
		)}
		{#if root && group}
			{@render defaultContent?.(members)}
		{/if}
	{/if}
{/if}

{#snippet selectedMember()}
	<PresetMember member={node} mode="group" />
{/snippet}

{#snippet members()}
	{#if root && group}
		<PresetMemberList {root} {group} {preset} mode={preset ? 'preset' : 'group'} />
	{/if}
{/snippet}
