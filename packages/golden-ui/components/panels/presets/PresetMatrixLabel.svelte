<script lang="ts">
	import { tick } from 'svelte';
	import { sendPatchMetaIntent } from '../../../store/ui-intents';
	import { appState, type WorkbenchSession } from '../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../types';

	let { preset }: { preset: UiNodeDto } = $props();
	const session = $derived(appState.session);
	const writable = $derived(preset.meta.user_permissions.can_edit_name);
	let edit = $state.raw<{ session: WorkbenchSession; snapshot: number } | null>(null);
	let draft = $state('');
	let button = $state<HTMLButtonElement>();
	const editing = $derived(
		edit && edit.session === session && edit.snapshot === session?.snapshotGeneration
	);

	function begin() {
		if (!writable || !session || session.status !== 'connected' || session.loading.visible) return;
		draft = preset.meta.label;
		edit = { session, snapshot: session.snapshotGeneration };
	}

	function finish(save: boolean, returnFocus: boolean) {
		const shouldSave = save && editing && writable;
		const label = draft.trim();
		edit = null;
		if (shouldSave && label && label !== preset.meta.label)
			void sendPatchMetaIntent(preset.node_id, { label });
		if (returnFocus) void tick().then(() => button?.focus({ preventScroll: true }));
	}

	function focusInput(element: HTMLInputElement) {
		element.focus();
		element.select();
	}
</script>

{#if editing}
	<input
		type="text"
		bind:value={draft}
		aria-label={`Rename ${preset.meta.label}`}
		use:focusInput
		onblur={() => finish(true, false)}
		onkeydown={(event) => {
			if (event.key !== 'Enter' && event.key !== 'Escape') return;
			event.preventDefault();
			event.stopPropagation();
			finish(event.key === 'Enter', true);
		}} />
{:else if writable}
	<button
		bind:this={button}
		type="button"
		aria-keyshortcuts="F2"
		ondblclick={begin}
		onclick={(event) => {
			if (event.detail === 0) begin();
		}}
		onkeydown={(event) => {
			if (event.key !== 'F2') return;
			event.preventDefault();
			begin();
		}}>{preset.meta.label}</button>
{:else}
	<span>{preset.meta.label}</span>
{/if}

<style>
	button,
	input,
	span {
		display: block;
		box-sizing: border-box;
		inline-size: 100%;
		min-inline-size: 0;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	button {
		padding: 0;
		border: 0;
		border-radius: 0.15rem;
		background: transparent;
		font: inherit;
		color: inherit;
		text-align: start;
		cursor: text;
	}
	button:focus-visible {
		outline: 1px solid var(--gc-color-focus);
	}
	input {
		padding: 0 0.18rem;
		font: inherit;
	}
</style>
