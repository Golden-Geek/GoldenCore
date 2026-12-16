<script lang="ts">
	import { invoke } from '@tauri-apps/api/core';
	import ConfirmationDialog from '../common/ConfirmationDialog.svelte';

	let { close }: { close: () => void } = $props();
	let packageId = $state('');
	let busy = $state(false);
	let error = $state<string | null>(null);
	let created = $state<string | null>(null);

	async function create() {
		if (!packageId.trim() || busy) return;
		busy = true;
		error = null;
		try {
			const reply = await invoke<{ created: string } | null>('create_extension', {
				package: packageId.trim()
			});
			created = reply?.created ?? null;
		} catch (reason) {
			error = reason instanceof Error ? reason.message : String(reason);
		} finally {
			busy = false;
		}
	}
</script>

<ConfirmationDialog
	open
	title={created ? 'Extension Created' : 'Create Extension'}
	titleId="gc-create-extension-title"
	message={created ?? ''}
	errorMessage={error}
	actions={created
		? [{ id: 'done', label: 'Done', defaultFocus: true, tone: 'primary', action: close }]
		: [
				{
					id: 'create',
					label: 'Choose Folder…',
					disabled: busy || !packageId.trim(),
					defaultFocus: true,
					tone: 'primary',
					action: create
				},
				{ id: 'cancel', label: 'Cancel', disabled: busy, action: close }
			]}>
	{#if !created}
		<label>
			Package ID
			<input
				data-dialog-focus
				placeholder="studio.greeting"
				autocomplete="off"
				spellcheck={false}
				disabled={busy}
				bind:value={packageId} />
		</label>
	{/if}
</ConfirmationDialog>

<style>
	label {
		display: grid;
		gap: 0.4rem;
		font-size: 0.86rem;
	}

	input {
		inline-size: 100%;
		box-sizing: border-box;
		padding: 0.5rem 0.65rem;
		color: var(--gc-color-text);
		background: rgb(from var(--gc-color-text) r g b / 7%);
		border: 1px solid rgb(from var(--gc-color-text) r g b / 16%);
		border-radius: 0.35rem;
		font: inherit;
	}
</style>
