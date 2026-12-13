<script lang="ts">
	import { onMount } from 'svelte';
	import {
		extensionLibrary,
		type ExtensionLibraryAction,
		type ExtensionLibrarySnapshot
	} from '../../host/desktop';

	const { onclose }: { onclose: () => void } = $props();
	let dialog: HTMLDialogElement;
	let library = $state<ExtensionLibrarySnapshot>();
	let busy = $state(false);
	let error = $state('');

	async function run(action: ExtensionLibraryAction): Promise<void> {
		if (busy) return;
		busy = true;
		error = '';
		try {
			const snapshot = await extensionLibrary(action);
			if (snapshot) library = snapshot;
		} catch (failure) {
			error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			busy = false;
		}
	}

	onMount(() => {
		dialog.showModal();
		void run({ kind: 'list' });
	});
</script>

<dialog
	bind:this={dialog}
	aria-labelledby="gc-extension-library-title"
	{onclose}
	oncancel={(event) => {
		if (busy) event.preventDefault();
	}}>
	<header>
		<h2 id="gc-extension-library-title">Extensions</h2>
		<button type="button" disabled={busy} onclick={() => dialog.close()}>Close</button>
	</header>
	<div class="packages" aria-busy={busy}>
		{#if library && library.packages.length > 0}
			<ul aria-label="Installed extensions">
				{#each library.packages as packageEntry (packageEntry.id)}
					<li>
						<div>
							<strong>{packageEntry.name}</strong>
							<small>{packageEntry.id} · {packageEntry.version}</small>
						</div>
						<button
							type="button"
							aria-label={`Remove ${packageEntry.name}`}
							disabled={busy}
							onclick={() => void run({ kind: 'uninstall', id: packageEntry.id })}>Remove</button>
					</li>
				{/each}
			</ul>
		{:else if library}
			<p>No extensions installed.</p>
		{:else if busy}
			<p>Loading extensions…</p>
		{/if}
		{#each library?.issues ?? [] as issue}
			<p class="issue">{issue}</p>
		{/each}
	</div>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	{#if library?.restartRequired}
		<p role="status">Save your project and reopen the app to apply your extension changes.</p>
	{/if}
	<footer>
		{#if library}<p class="folder" title={library.folder}>{library.folder}</p>{/if}
		<div class="actions">
			<button type="button" disabled={busy} onclick={() => void run({ kind: 'openFolder' })}
				>Open Folder</button>
			<button
				class="primary"
				type="button"
				disabled={busy}
				onclick={() => void run({ kind: 'install' })}>Install from File…</button>
		</div>
	</footer>
</dialog>

<style>
	dialog {
		box-sizing: border-box;
		width: min(34rem, calc(100vw - 2rem));
		max-height: calc(100vh - 2rem);
		padding: 1.15rem;
		border: 1px solid rgb(from var(--gc-color-text) r g b / 18%);
		border-radius: 0.6rem;
		background: var(--gc-color-panel, #1d232c);
		color: var(--gc-color-text);
	}
	dialog::backdrop {
		background: rgb(0 0 0 / 55%);
	}
	header,
	li,
	.actions {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 0.65rem;
	}
	h2 {
		margin: 0;
		font-size: 1.15rem;
	}
	.packages {
		margin: 0.85rem 0;
		max-height: 48vh;
		overflow: auto;
	}
	ul {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	li {
		padding: 0.55rem 0;
		border-bottom: 1px solid rgb(from var(--gc-color-text) r g b / 12%);
	}
	li > div {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	small {
		display: block;
		margin-top: 0.16rem;
		opacity: 0.8;
	}
	p {
		margin: 0.55rem 0;
		overflow-wrap: anywhere;
	}
	.folder {
		font: 0.72rem monospace;
		opacity: 0.8;
		user-select: text;
	}
	.actions {
		justify-content: flex-end;
		flex-wrap: wrap;
	}
	button {
		flex-shrink: 0;
		padding: 0.36rem 0.6rem;
		border: 1px solid rgb(from var(--gc-color-text) r g b / 20%);
		border-radius: 0.28rem;
		background: rgb(from var(--gc-color-text) r g b / 8%);
		color: inherit;
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.5;
		cursor: default;
	}
	button:focus-visible {
		outline: 2px solid var(--gc-color-focus);
		outline-offset: 2px;
	}
	.primary {
		background: rgb(from var(--gc-color-focus) r g b / 24%);
	}
	.error,
	.issue {
		color: var(--gc-color-error, #ff876f);
	}
</style>
