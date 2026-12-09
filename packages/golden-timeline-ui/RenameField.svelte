<script lang="ts">
	import { onMount } from 'svelte';
	let {
		label,
		value,
		onclose,
		onrename
	}: {
		label: string;
		value: string;
		onclose: () => void;
		onrename: (value: string) => void;
	} = $props();
	let field: HTMLInputElement;
	let finished = false;
	onMount(() => {
		field.focus();
		field.select();
	});
	function finish(save: boolean) {
		if (finished) return;
		finished = true;
		const next = field.value.trim();
		if (save && next && next !== value) onrename(next);
		onclose();
	}
</script>

<input
	bind:this={field}
	aria-label={label}
	{value}
	onblur={() => finish(true)}
	onkeydown={(event) => {
		event.stopPropagation();
		if (event.key === 'Enter' || event.key === 'Escape') {
			event.preventDefault();
			finish(event.key === 'Enter');
		}
	}} />

<style>
	input {
		box-sizing: border-box;
		width: 100%;
		min-width: 0;
		border: 1px solid #8da6b6;
		border-radius: 4px;
		padding: 2px 5px;
		color: inherit;
		background: var(--panel-bg, #292b30);
		font: inherit;
	}
</style>
