<script lang="ts">
	import { Channel, invoke } from '@tauri-apps/api/core';
	import MarkdownIt from 'markdown-it';
	import { onMount } from 'svelte';
	import type { DesktopUpdateProgress } from '../../generated/rust_protocol/DesktopUpdateProgress';
	import type { DesktopUpdateRelease } from '../../generated/rust_protocol/DesktopUpdateRelease';
	import {
		attemptSaveProjectFile,
		hasPendingProjectChanges,
		projectFileState
	} from '../../store/project-files.svelte';
	import { windowExitState } from '../../store/window-exit.svelte';
	import type { WorkbenchSession } from '../../store/workbench.svelte';

	type Phase = 'idle' | 'checking' | 'downloading' | 'ready' | 'installing';
	const {
		session,
		appName,
		installed
	}: { session: WorkbenchSession; appName: string; installed: string } = $props();
	const checkInterval = 4 * 60 * 60 * 1000;
	const titleId = $props.id();
	const markdown = new MarkdownIt({ html: false, linkify: false });
	// Release notes are read-only inside the native workbench.
	markdown.renderer.rules.link_open = () => '';
	markdown.renderer.rules.link_close = () => '';
	markdown.renderer.rules.image = () => '';

	let dialog: HTMLDialogElement;
	let release = $state<DesktopUpdateRelease | null>(null);
	let phase = $state<Phase>('idle');
	let error = $state<string | null>(null);
	let progress = $state<DesktopUpdateProgress | null>(null);
	let saving = $state(false);
	let openingDownload = $state(false);
	let dirty = $derived(hasPendingProjectChanges(session.currentHistoryStateId));
	let notes = $derived(release?.notes.trim() ? markdown.render(release.notes) : '');
	let cancellable = $derived(phase === 'downloading' && progress?.event !== 'verifying');
	let percent = $derived(
		progress?.event === 'downloading' && progress.total
			? Math.min(100, Math.floor((100 * progress.bytes) / progress.total))
			: undefined
	);

	$effect(() => {
		if (windowExitState.open && phase !== 'installing') dialog?.close();
	});

	function show() {
		if (!dialog.open) dialog.showModal();
	}

	export function openCheck() {
		show();
		if (phase === 'idle') void check(true);
	}

	async function check(interactive: boolean) {
		if (phase !== 'idle' || (!interactive && dialog.open)) return;
		phase = 'checking';
		if (interactive) error = null;
		try {
			release = await invoke<DesktopUpdateRelease | null>('check_app_update');
			error = null;
		} catch (cause) {
			if (interactive || dialog.open) error = String(cause);
		} finally {
			phase = 'idle';
		}
	}

	async function download() {
		if (phase !== 'idle' || !release?.can_install) return;
		error = null;
		phase = 'downloading';
		progress = null;
		const channel = new Channel<DesktopUpdateProgress>((event) => (progress = event));
		try {
			phase = (await invoke<boolean>('download_app_update', {
				version: release.version,
				progress: channel
			}))
				? 'ready'
				: 'idle';
		} catch (cause) {
			error = String(cause);
			phase = 'idle';
		}
	}

	async function cancelDownload() {
		try {
			await invoke('cancel_app_update_download');
		} catch (cause) {
			error = String(cause);
		}
	}

	async function install() {
		if (
			phase !== 'ready' ||
			!release ||
			saving ||
			projectFileState.busy ||
			session.status !== 'connected'
		)
			return;
		error = null;
		if (dirty) {
			saving = true;
			try {
				const result = await attemptSaveProjectFile();
				if (!result.ok) {
					if (!result.cancelled) error = result.message ?? 'Could not save your project.';
					return;
				}
			} catch (cause) {
				error = String(cause);
				return;
			} finally {
				saving = false;
			}
			if (dirty || session.status !== 'connected') {
				error = 'Save your latest project changes before installing the update.';
				return;
			}
		}
		phase = 'installing';
		try {
			await invoke('install_app_update', { version: release.version });
		} catch (cause) {
			error = String(cause);
			phase = 'ready';
		}
	}

	async function openDownload() {
		if (openingDownload) return;
		openingDownload = true;
		try {
			await invoke('open_app_update_download', { version: release?.version ?? null });
		} catch (cause) {
			error = String(cause);
		} finally {
			openingDownload = false;
		}
	}

	function formatSize(bytes: number) {
		return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
	}

	onMount(() => {
		const startup = window.setTimeout(() => void check(false), 1_500);
		const periodic = window.setInterval(() => void check(false), checkInterval);
		const checkOnline = () => void check(false);
		window.addEventListener('online', checkOnline);
		return () => {
			window.clearTimeout(startup);
			window.clearInterval(periodic);
			window.removeEventListener('online', checkOnline);
		};
	});
</script>

{#if release}
	<button class="update-badge" type="button" onclick={show} aria-haspopup="dialog">
		{phase === 'ready' ? 'Update ready' : 'Update available'}
	</button>
{/if}

<dialog
	bind:this={dialog}
	aria-labelledby={titleId}
	oncancel={(event) => {
		if (phase === 'installing' || saving) event.preventDefault();
	}}>
	<header>
		<div>
			<h2 id={titleId}>{release ? `${appName} ${release.version}` : 'Software update'}</h2>
			{#if release}<p class="version">Installed version {installed}</p>{/if}
		</div>
		<button
			class="close"
			type="button"
			aria-label="Close update dialog"
			disabled={phase === 'installing' || saving}
			onclick={() => dialog.close()}>×</button>
	</header>
	{#if release}
		<!-- svelte-ignore a11y_no_noninteractive_tabindex (keyboard scrolling for long changelogs) -->
		<section class="notes" aria-label="Release notes" tabindex="0">
			{#if notes}{@html notes}{:else}<p>Release notes are unavailable for this version.</p>{/if}
		</section>
	{/if}
	{#if phase === 'downloading'}
		<div class="transfer">
			<div class="transfer-label" id={`${titleId}-progress`}>
				<span
					>{progress?.event === 'verifying'
						? 'Verifying the update…'
						: 'Downloading the update…'}</span>
				{#if progress?.event === 'downloading'}
					<span
						>{formatSize(progress.bytes)}{#if progress.total}
							/ {formatSize(progress.total)} ({percent}%){/if}</span>
				{/if}
			</div>
			<progress max="100" value={percent} aria-labelledby={`${titleId}-progress`}></progress>
		</div>
	{/if}
	<div class="status" role="status">
		{#if phase === 'checking'}<p>Checking for updates…</p>
		{:else if phase === 'installing'}<p>Installing the update. {appName} will restart.</p>
		{:else if saving}<p>Saving your project…</p>
		{:else if phase === 'ready'}<p>
				{dirty
					? 'Save your project before installing and restarting.'
					: 'The verified update is ready to install.'}
			</p>
		{:else if release && !release.can_install}<p>
				Download and install the new version from your browser.
			</p>
		{:else if !release && !error}<p>You’re running the latest version for this installation.</p>
		{/if}
	</div>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<footer>
		{#if (release || error) && phase !== 'installing' && phase !== 'checking'}
			<button
				class:primary={!!release && !release.can_install}
				type="button"
				disabled={openingDownload || saving}
				onclick={openDownload}
				>{release ? 'Download in Browser' : 'Open Releases in Browser'}</button>
		{/if}
		<div class="actions">
			{#if cancellable}
				<button type="button" onclick={cancelDownload}>Cancel Download</button>
			{:else if phase === 'ready'}
				<button
					class="primary"
					type="button"
					disabled={saving || projectFileState.busy || session.status !== 'connected'}
					onclick={install}>
					{dirty ? 'Save, Install & Restart' : 'Install & Restart'}
				</button>
			{:else if phase === 'idle' && release?.can_install}
				<button class="primary" type="button" onclick={download}
					>{error ? 'Retry Update' : 'Download Update'}</button>
			{:else if phase === 'idle' && !release && error}
				<button class="primary" type="button" onclick={() => check(true)}>Retry Check</button>
			{/if}
		</div>
	</footer>
</dialog>

<style>
	.update-badge {
		white-space: nowrap;
		padding: 0.3rem 0.65rem;
		border-radius: 0.35rem;
		border: 1px solid rgb(from var(--gc-color-focus) r g b / 50%);
		background: rgb(from var(--gc-color-focus) r g b / 22%);
		color: var(--gc-color-text);
		font-size: 0.72rem;
		font-weight: 650;
	}
	dialog {
		width: min(36rem, calc(100vw - 2rem));
		max-height: calc(100vh - 2rem);
		box-sizing: border-box;
		padding: 1.3rem;
		border: 1px solid rgb(from var(--gc-color-text) r g b / 18%);
		border-radius: 0.8rem;
		background: var(--gc-color-panel, #1d232c);
		color: var(--gc-color-text);
		box-shadow: 0 1.25rem 3rem #0008;
	}
	dialog::backdrop {
		background: #080c13b8;
	}
	header,
	footer,
	.transfer-label {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
	}
	header {
		align-items: flex-start;
	}
	h2 {
		font-size: 1.2rem;
		line-height: 1.35;
		margin: 0;
	}
	p {
		margin: 0;
	}
	.version {
		font-size: 0.75rem;
		margin-top: 0.3rem;
		opacity: 0.7;
	}
	.notes {
		max-height: min(23rem, 45vh);
		overflow: auto;
		overflow-wrap: anywhere;
		margin: 1rem 0;
		padding: 0.75rem 1rem;
		border: 1px solid rgb(from var(--gc-color-text) r g b / 14%);
		border-radius: 0.5rem;
		font-size: 0.84rem;
		line-height: 1.55;
	}
	.notes :global(h1),
	.notes :global(h2),
	.notes :global(h3),
	.notes :global(h4) {
		font-size: 0.98rem;
	}
	.notes :global(:first-child) {
		margin-top: 0;
	}
	.notes :global(:last-child) {
		margin-bottom: 0;
	}
	.notes :global(ul),
	.notes :global(ol) {
		padding-inline-start: 1.25rem;
	}
	.notes :global(pre) {
		white-space: pre-wrap;
	}
	.status p,
	.error,
	.transfer {
		font-size: 0.82rem;
		margin-top: 0.75rem;
	}
	.error {
		color: var(--gc-color-error, #ff876f);
		overflow-wrap: anywhere;
	}
	progress {
		width: 100%;
		margin-top: 0.4rem;
		accent-color: var(--gc-color-focus);
	}
	footer {
		flex-wrap: wrap;
		margin-top: 1rem;
	}
	.actions {
		margin-left: auto;
	}
	dialog button {
		min-height: 2rem;
		padding: 0.35rem 0.7rem;
		border: 1px solid rgb(from var(--gc-color-text) r g b / 20%);
		border-radius: 0.4rem;
		background: rgb(from var(--gc-color-text) r g b / 8%);
		color: var(--gc-color-text);
		font-size: 0.8rem;
	}
	dialog .primary {
		background: rgb(from var(--gc-color-focus) r g b / 32%);
		border-color: var(--gc-color-focus);
	}
	dialog .close {
		font-size: 1.15rem;
		line-height: 1;
		padding-inline: 0.5rem;
	}
	button:hover:not(:disabled) {
		filter: brightness(1.22);
	}
	button:focus-visible,
	.notes:focus-visible {
		outline: 2px solid var(--gc-color-focus);
		outline-offset: 2px;
	}
	button:disabled {
		opacity: 0.55;
	}
</style>
