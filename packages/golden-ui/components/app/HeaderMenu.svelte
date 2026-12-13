<script lang="ts">
	import ContextMenu from '../common/ContextMenu.svelte';
	import type { ContextMenuAnchor, ContextMenuItem } from '../common/context-menu';

	const {
		label,
		items,
		disabled = false
	}: {
		label: string;
		items: readonly ContextMenuItem[];
		disabled?: boolean;
	} = $props();
	let open = $state(false);
	let trigger = $state<HTMLButtonElement | null>(null);
	const anchor: ContextMenuAnchor = $derived({
		kind: 'element',
		element: trigger,
		placement: 'bottom-start',
		offsetRem: 0.12
	});
</script>

<button
	bind:this={trigger}
	type="button"
	aria-label={`Open ${label} menu`}
	aria-haspopup="menu"
	aria-expanded={open}
	{disabled}
	onclick={() => (open = !open)}>
	{label}
</button>
<ContextMenu
	bind:open
	{items}
	{anchor}
	insideElements={[trigger]}
	minWidthRem={11}
	maxWidthCss="min(18rem, calc(100vw - 2rem))"
	zIndex={30} />

<style>
	button {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: 3.3rem;
		block-size: 1.45rem;
		padding: 0 0.75rem;
		border-radius: 999rem;
		border: 0.05rem solid rgb(from var(--gc-color-text) r g b / 14%);
		background: linear-gradient(
			180deg,
			rgb(from var(--gc-color-text) r g b / 10%),
			rgb(from var(--gc-color-text) r g b / 4%)
		);
		font-size: 0.68rem;
		font-weight: 700;
		letter-spacing: 0.08em;
		text-transform: uppercase;
		color: rgb(from var(--gc-color-text) r g b / 88%);
	}

	button:hover {
		border-color: rgb(from var(--gc-color-focus) r g b / 34%);
		color: var(--gc-color-text);
	}
</style>
