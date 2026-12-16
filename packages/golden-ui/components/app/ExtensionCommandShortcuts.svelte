<script lang="ts">
	import { onMount } from 'svelte';
	import type { CommandShortcut } from '../../generated/extension_contracts/CommandShortcut';
	import {
		extensionShortcutConflict,
		extensionShortcutLabel,
		getExtensionShortcut,
		setExtensionShortcut,
		shortcutFromEvent,
		type ExtensionCommandId
	} from '../../store/commands.svelte';

	type ShortcutChoice = {
		id: ExtensionCommandId;
		label: string;
		suggestedShortcut: CommandShortcut | null;
	};
	const { commands, close }: { commands: ShortcutChoice[]; close: () => void } = $props();
	let dialog: HTMLDialogElement;
	let selectedId = $state<ExtensionCommandId>();
	let draft = $state<CommandShortcut | null>(null);
	const command = $derived(commands.find(({ id }) => id === selectedId));
	const assigned = $derived(command ? getExtensionShortcut(command.id) : undefined);
	const conflict = $derived(command && draft ? extensionShortcutConflict(command.id, draft) : null);

	const choose = (id: string) => {
		const selected = commands.find((entry) => entry.id === id);
		selectedId = selected?.id;
		draft = selected ? (getExtensionShortcut(selected.id) ?? selected.suggestedShortcut) : null;
	};

	const capture = (event: KeyboardEvent) => {
		const shortcut = shortcutFromEvent(event);
		if (!shortcut) return;
		event.preventDefault();
		draft = shortcut;
	};

	const clear = () => {
		if (command && setExtensionShortcut(command.id, null)) draft = null;
	};

	onMount(() => {
		choose(commands[0]?.id ?? '');
		dialog.showModal();
	});
</script>

<dialog bind:this={dialog} aria-labelledby="extension-shortcuts-title" onclose={close}>
	<h2 id="extension-shortcuts-title">Command Shortcuts</h2>
	<label>
		Command
		<select value={selectedId} onchange={(event) => choose(event.currentTarget.value)}>
			{#each commands as item (item.id)}
				<option value={item.id}>{item.label}</option>
			{/each}
		</select>
	</label>
	<label>
		Shortcut
		<input
			readonly
			placeholder="Press a shortcut"
			value={draft ? extensionShortcutLabel(draft) : ''}
			onkeydown={capture} />
	</label>
	<p>Assigned {assigned ? extensionShortcutLabel(assigned) : 'None'}</p>
	{#if conflict && draft}
		<p role="alert">{extensionShortcutLabel(draft)} is assigned to {conflict}.</p>
	{/if}
	<div class="actions">
		<button
			type="button"
			disabled={!command || !draft || Boolean(conflict)}
			onclick={() => {
				if (command && draft) setExtensionShortcut(command.id, draft);
			}}>Save Shortcut</button>
		<button type="button" disabled={!assigned} onclick={clear}>Clear Shortcut</button>
		<button type="button" onclick={() => dialog.close()}>Close</button>
	</div>
</dialog>

<style>
	dialog {
		inline-size: min(24rem, calc(100vw - 2rem));
		padding: 1.15rem;
		color: var(--gc-color-text);
		background: var(--gc-color-background);
		border: 1px solid rgb(from var(--gc-color-text) r g b / 22%);
		border-radius: 0.65rem;
	}

	dialog::backdrop {
		background: rgb(0 0 0 / 55%);
	}

	h2 {
		margin: 0 0 1rem;
		font-size: 1rem;
	}

	label {
		display: grid;
		gap: 0.25rem;
		margin: 0.75rem 0;
	}

	input,
	select,
	button {
		padding: 0.3rem 0.5rem;
	}

	p {
		margin: 0.5rem 0;
	}

	.actions {
		display: flex;
		justify-content: flex-end;
		gap: 0.4rem;
		margin-top: 1rem;
	}
</style>
