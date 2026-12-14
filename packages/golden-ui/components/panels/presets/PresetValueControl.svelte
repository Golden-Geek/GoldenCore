<script lang="ts">
	import { resolveParameterEditor } from '../inspector/inspector.svelte';
	import type { UiNodeDto } from '../../../types';

	let { node, readOnly = false }: { node: UiNodeDto; readOnly?: boolean } = $props();
	const Editor = $derived(resolveParameterEditor(node, null)?.component ?? null);
</script>

{#if Editor}
	<div class="preset-parameter">
		<Editor {node} {readOnly} presentation={{ compact: true }} />
	</div>
{/if}

<style>
	.preset-parameter {
		flex: 1;
		min-inline-size: 0;
		inline-size: 100%;
	}
	.preset-parameter :global(.number-property-container) {
		min-inline-size: 0;
	}
</style>
