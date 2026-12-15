<script lang="ts">
	import { tick } from 'svelte';
	import { sendPatchMetaIntent } from '../../../store/ui-intents';
	import { appState, type WorkbenchSession } from '../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../types';

	let {
		node,
		icon,
		oncontextmenu
	}: {
		node: UiNodeDto;
		icon?: string;
		oncontextmenu?: (event: MouseEvent) => void;
	} = $props();
	const session = $derived(appState.session);
	const writable = $derived(node.meta.user_permissions.can_edit_name);
	let edit = $state.raw<{ session: WorkbenchSession; snapshot: number } | null>(null);
	let draft = $state('');
	let button = $state<HTMLButtonElement>();
	const editing = $derived(
		edit && edit.session === session && edit.snapshot === session?.snapshotGeneration
	);

	function begin() {
		if (!writable || !session || session.status !== 'connected' || session.loading.visible) return;
		draft = node.meta.label;
		edit = { session, snapshot: session.snapshotGeneration };
	}

	function finish(save: boolean, returnFocus: boolean) {
		const shouldSave = save && editing && writable;
		const label = draft.trim();
		edit = null;
		if (shouldSave && label && label !== node.meta.label)
			void sendPatchMetaIntent(node.node_id, { label });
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
		aria-label={`Rename ${node.meta.label}`}
		class:with-icon={icon !== undefined}
		use:focusInput
		ondragstart={(event) => {
			event.preventDefault();
			event.stopPropagation();
		}}
		onblur={() => finish(true, false)}
		onkeydown={(event) => {
			if (event.key !== 'Enter' && event.key !== 'Escape') return;
			event.preventDefault();
			event.stopPropagation();
			finish(event.key === 'Enter', true);
		}} />
{:else if writable || oncontextmenu}
	<button
		bind:this={button}
		class:with-icon={icon !== undefined}
		type="button"
		aria-keyshortcuts={writable ? 'F2' : undefined}
		title={writable && icon ? 'Double-click to rename' : undefined}
		data-local-context-menu={oncontextmenu ? '' : undefined}
		data-node-id={oncontextmenu ? node.node_id : undefined}
		{oncontextmenu}
		ondblclick={begin}
		onclick={(event) => {
			if (event.detail === 0) begin();
		}}
		onkeydown={(event) => {
			if (event.key !== 'F2') return;
			event.preventDefault();
			begin();
		}}>{@render label()}</button>
{:else}
	<span class:with-icon={icon !== undefined}>{@render label()}</span>
{/if}

{#snippet label()}
	{#if icon}<img src={icon} alt="" />{/if}{node.meta.label}
{/snippet}

<style>
	:not(.with-icon):is(button, input, span) {
		display: block;
		box-sizing: border-box;
		inline-size: 100%;
		min-inline-size: 0;
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	button:not(.with-icon) {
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
		min-inline-size: 0;
		padding: 0 0.18rem;
		font: inherit;
	}
	button.with-icon,
	span.with-icon {
		display: flex;
		align-items: center;
		gap: 0.35rem;
	}
	img {
		width: 0.9rem;
		height: 0.9rem;
	}
</style>
