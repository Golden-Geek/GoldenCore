<script lang="ts">
	import { invoke } from '@tauri-apps/api/core';
	import { onMount } from 'svelte';
	import { appState } from '../../store/workbench.svelte';
	import type { ExtensionManagerReply } from '../../generated/extension_contracts/ExtensionManagerReply';
	import type { ExtensionManagerRequest } from '../../generated/extension_contracts/ExtensionManagerRequest';
	import type { ExtensionActivationReview } from '../../generated/extension_contracts/ExtensionActivationReview';
	import type { ExtensionDevelopmentStatus } from '../../generated/extension_contracts/ExtensionDevelopmentStatus';
	import type { ExtensionStatus } from '../../generated/extension_contracts/ExtensionStatus';
	import type { ExtensionRegistryReport } from '../../generated/extension_contracts/ExtensionRegistryReport';
	import type { ExtensionProjectChoice } from '../../generated/extension_contracts/ExtensionProjectChoice';
	import type { PackageSelection } from '../../generated/extension_contracts/PackageSelection';
	import type { PermissionScope } from '../../generated/extension_contracts/PermissionScope';
	import type { Diagnostic } from '../../generated/extension_contracts/Diagnostic';
	import ExtensionRegistry from './ExtensionRegistry.svelte';
	import ExtensionDevelopment from './ExtensionDevelopment.svelte';
	import ExtensionPackageDetails from './ExtensionPackageDetails.svelte';

	const { close }: { close: () => void } = $props();
	let dialog: HTMLDialogElement;
	let status = $state<ExtensionStatus | null>(null);
	let development = $state<ExtensionDevelopmentStatus | null>(null);
	let registry = $state<ExtensionRegistryReport | null>(null);
	let view = $state<'packages' | 'registry' | 'development'>('packages');
	let selection = $state<PackageSelection | null>(null);
	let review = $state<ExtensionActivationReview | null>(null);
	let approvals = $state<string[]>([]);
	let confirmation = $state<{
		request: ExtensionManagerRequest;
		label: string;
		question: string;
	} | null>(null);
	let failure = $state<Diagnostic | string | null>(null);
	let message = $state('');
	let busy = $state(false);
	let refreshPending = false;
	let operationVersion = 0;
	let registryHistory: number | null = null;

	const invokeManager = (request: ExtensionManagerRequest) =>
		invoke<ExtensionManagerReply>('manage_extensions', { request });
	const scopeKey = ({ kind, scope }: PermissionScope) => kind + ':' + scope;
	const permissionLabel = ({ kind, scope }: PermissionScope) =>
		kind.replace(/[A-Z]/g, (letter) => ' ' + letter.toLowerCase()) + ' · ' + scope;

	const packages = $derived(Object.keys(status?.installed ?? {}).sort());
	const digestOptions = $derived(selection ? (status?.installed[selection.package] ?? []) : []);
	const active = $derived(selection && status?.active[selection.package]);
	const runtimeIssue = $derived(
		development && status?.active[development.package]?.origin.kind === 'development'
			? status?.diagnostics.find((item) => item.phase === 'invoke' && item.package === development?.package)
			: undefined
	);
	const enabled = $derived(selection && status?.desiredEnabled[selection.package]);
	const approved = $derived(new Set((review?.approved ?? []).map(scopeKey)));
	const previousPermissions = $derived(review?.current?.manifest.permissions ?? []);
	const proposedPermissions = $derived(review?.proposed.manifest.permissions ?? []);
	const developmentPermissions = $derived(
		proposedPermissions
			.filter(({ kind }) => kind !== 'nativeHelper')
			.map(({ kind, scope }) => ({ kind, scope }))
	);
	const removedPermissions = $derived(
		previousPermissions.filter(
			(previous) =>
				!proposedPermissions.some((proposed) => scopeKey(previous) === scopeKey(proposed))
		)
	);
	const requiredUnapproved = $derived(
		proposedPermissions.some(
			(permission) => permission.required && !approved.has(scopeKey(permission))
		)
	);
	const stale = $derived(Boolean(review && status && status.epoch !== review.epoch));
	const candidate = $derived(status?.candidate);
	const issue = $derived(
		failure ??
			(view === 'development'
				? null
				: candidate?.diagnostic ?? status?.diagnostics.find((item) => item.package === selection?.package))
	);

	function keepStatus(next: ExtensionStatus) {
		status = next;
		if (selection && !next.installed[selection.package]?.includes(selection.digest)) {
			selection = null;
			review = null;
			approvals = [];
		}
	}

	async function refresh() {
		if (busy || refreshPending) return;
		refreshPending = true;
		const version = operationVersion;
		try {
			const session = appState.session;
			const reply = await invokeManager({ kind: 'status' });
			if (busy || version !== operationVersion) return;
			if (reply.kind === 'status') {
				keepStatus(reply.status);
				development = reply.development;
			}
			if (
				!busy &&
				view === 'registry' &&
				status &&
				(status.epoch !== registry?.status.epoch ||
					(session?.projectGeneration != null &&
						String(session.projectGeneration) !== registry?.projectGeneration) ||
					(registry?.projectChoices.length && registryHistory !== session?.currentHistoryStateId))
			) {
				const history = session?.currentHistoryStateId ?? null;
				const result = await invokeManager({ kind: 'registry' });
				if (!busy && result.kind === 'registry') {
					registry = result.report;
					registryHistory = history;
				}
			}
		} catch (error) {
			if (!status) failure = diagnostic(error);
		} finally {
			refreshPending = false;
		}
	}

	async function chooseProvider(selection: ExtensionProjectChoice, requested: string | null) {
		const session = appState.session;
		const report = registry;
		if (!session || !report || busy) return;
		busy = true;
		failure = null;
		try {
			await session.sendIntent({
				kind: 'setExtensionProjectChoice',
				contract: selection.contract,
				project_generation: report.projectGeneration,
				registry_epoch: report.status.epoch,
				expected: selection.choice.requested,
				requested
			});
		} catch (error) {
			failure = diagnostic(error);
		} finally {
			try {
				const history = session.currentHistoryStateId;
				const result = await invokeManager({ kind: 'registry' });
				if (result.kind === 'registry') {
					registry = result.report;
					registryHistory = history;
				}
			} catch (error) {
				failure ??= diagnostic(error);
			} finally {
				busy = false;
			}
		}
	}

	function diagnostic(error: unknown): Diagnostic | string {
		if (error && typeof error === 'object' && 'details' in error && 'message' in error) {
			return error as Diagnostic;
		}
		return error instanceof Error ? error.message : String(error);
	}

	async function run(request: ExtensionManagerRequest) {
		if (busy) return;
		operationVersion += 1;
		busy = true;
		failure = null;
		message = '';
		confirmation = null;
		const history = appState.session?.currentHistoryStateId ?? null;
		try {
			const reply = await invokeManager(request);
			switch (reply.kind) {
				case 'status':
					keepStatus(reply.status);
					development = reply.development;
					if (request.kind === 'revoke' && selection) await loadReview(selection);
					else if (request.kind !== 'startDevelopment' && request.kind !== 'stopDevelopment')
						review = null;
					break;
				case 'installed':
					keepStatus(reply.status);
					await loadReview(reply.selection);
					message = 'Installed. Review the revision before applying it.';
					break;
				case 'review':
					review = reply.review;
					approvals = [];
					if (request.kind === 'approve') message = 'Approvals saved.';
					break;
				case 'registry':
					registry = reply.report;
					registryHistory = history;
					keepStatus(reply.report.status);
					break;
				case 'exported':
					message = reply.directory;
					break;
				case 'cancelled':
					break;
			}
		} catch (error) {
			failure = diagnostic(error);
		} finally {
			busy = false;
			await refresh();
		}
	}

	async function loadReview(next: PackageSelection) {
		selection = next;
		review = null;
		approvals = [];
		const reply = await invokeManager({ kind: 'review', selection: next });
		if (reply.kind === 'review') review = reply.review;
	}

	function inspect(next: PackageSelection) {
		selection = next;
		review = null;
		approvals = [];
		void run({ kind: 'review', selection: next });
	}

	function choosePackage(packageId: string) {
		const digest = status?.desiredEnabled[packageId] ?? status?.installed[packageId]?.[0];
		if (digest) inspect({ package: packageId, digest });
	}

	function requestRemoval(packageId: string) {
		confirmation = {
			request: { kind: 'remove', package: packageId },
			label: 'Remove Extension',
			question: `Remove all installed revisions of ${packageId}?`
		};
	}

	function requestRevocation(selection: PackageSelection, permission: PermissionScope) {
		confirmation = {
			request: {
				kind: 'revoke',
				selection,
				permission: { kind: permission.kind, scope: permission.scope }
			},
			label: 'Revoke Approval',
			question: `Revoke ${permissionLabel(permission)} for this revision?`
		};
	}

	onMount(() => {
		dialog.showModal();
		void refresh();
		const timer = setInterval(() => void refresh(), 1200);
		return () => clearInterval(timer);
	});
</script>

<dialog
	bind:this={dialog}
	aria-labelledby="gc-extension-manager-title"
	aria-busy={busy}
	oncancel={(event) => {
		event.preventDefault();
		if (!busy) close();
	}}>
	<header>
		<h2 id="gc-extension-manager-title">Extensions</h2>
		<button type="button" disabled={busy} onclick={close}>Close</button>
	</header>
	<div class="toolbar view-switch" role="group" aria-label="Extension manager view">
		<button
			type="button"
			aria-pressed={view === 'packages'}
			disabled={busy}
			onclick={() => (view = 'packages')}>Packages</button>
		<button
			type="button"
			aria-pressed={view === 'registry'}
			disabled={busy}
			onclick={() => {
				view = 'registry';
				void run({ kind: 'registry' });
			}}>Registry</button>
		<button
			type="button"
			aria-pressed={view === 'development'}
			disabled={busy}
			onclick={() => {
				view = 'development';
				void refresh();
			}}>Development</button>
	</div>
	{#if view === 'registry'}
		{#if registry}<ExtensionRegistry report={registry} {busy} choose={chooseProvider} />{:else}<p>
				Loading registry…
			</p>{/if}
	{:else if view === 'development'}
		<ExtensionDevelopment
			{development}
			active={development ? status?.active[development.package] : undefined}
			{runtimeIssue}
			reviewedPackage={review?.proposed.manifest.id}
			permissions={developmentPermissions}
			{busy}
			start={(packageId, permissions) => run({ kind: 'startDevelopment', package: packageId, permissions })}
			stop={() => run({ kind: 'stopDevelopment' })} />
	{:else}
		<div class="toolbar">
			<button type="button" disabled={busy} onclick={() => run({ kind: 'install' })}
				>Install…</button>
			<button type="button" disabled={busy} onclick={() => run({ kind: 'exportHostSdk' })}
				>Export Host SDK…</button>
			{#if status?.activeButUnsaved}
				<button type="button" disabled={busy} onclick={() => run({ kind: 'retryConfirmation' })}
					>Retry Saving</button>
			{/if}
		</div>
		<div class="content">
			<nav aria-label="Installed extensions">
				{#each packages as packageId (packageId)}
					<button
						type="button"
						disabled={busy}
						aria-pressed={selection?.package === packageId}
						onclick={() => choosePackage(packageId)}>
						<strong>{packageId}</strong>
						<span
							>{status?.active[packageId]
								? status.active[packageId].origin.kind === 'development'
									? 'Development active'
									: 'Active'
								: status?.desiredEnabled[packageId]
									? 'Enabled · Unavailable'
									: 'Installed · Disabled'}</span>
					</button>
				{:else}
					<p>{status ? 'No extensions installed.' : 'Loading extensions…'}</p>
				{/each}
			</nav>
			<section aria-label="Extension revision">
				{#if selection}
					<div class="toolbar">
						<label>
							Installed revision
							<select
								disabled={busy}
								value={selection.digest}
								onchange={(event) =>
									selection &&
									inspect({ package: selection.package, digest: event.currentTarget.value })}>
								{#each digestOptions as digest (digest)}
									<option value={digest}
										>{digest.slice(0, 12)}{digest === enabled ? ' · Enabled' : ''}</option>
								{/each}
							</select>
						</label>
						{#if enabled}
							<button
								type="button"
								disabled={busy}
								onclick={() => selection && run({ kind: 'disable', package: selection.package })}>
								Disable
							</button>
						{/if}
						<button
							type="button"
							disabled={busy}
							onclick={() => selection && requestRemoval(selection.package)}>Remove…</button>
					</div>
				{/if}
				{#if selection && review}
					<h3>{review.proposed.manifest.name} {review.proposed.manifest.version}</h3>
					<ExtensionPackageDetails manifest={review.proposed.manifest} />
					<dl>
						<dt>Source</dt>
						<dd>Local archive</dd>
						<dt>Selected archive</dt>
						<dd>{review.proposed.digest}</dd>
						<dt>Enabled release</dt>
						<dd>
							{review.current?.manifest.version ??
								(review.currentDigest ? 'Archive unavailable' : 'None')}
						</dd>
						{#if active}
							<dt>Active archive</dt>
							<dd>{active.selection.digest}</dd>
						{/if}
						{#if review.affectedDependents.length}
							<dt>Required dependents</dt>
							<dd>{review.affectedDependents.join(', ')}</dd>
						{/if}
					</dl>
					<h4>Requested permissions</h4>
					{#each proposedPermissions as permission (scopeKey(permission))}
						{@const previous = previousPermissions.find(
							(item) => scopeKey(item) === scopeKey(permission)
						)}
						<div class="permission">
							<label>
								{#if approved.has(scopeKey(permission))}
									<input type="checkbox" checked disabled />
								{:else}
									<input
										type="checkbox"
										value={scopeKey(permission)}
										disabled={busy ||
											review.currentDigest === selection.digest ||
											permission.kind === 'nativeHelper'}
										bind:group={approvals} />
								{/if}
								{permissionLabel(permission)}
								<small
									>{permission.required ? 'Required' : 'Optional'}{review.current && !previous
										? ' · Added'
										: previous?.required !== permission.required && previous
											? ' · Changed'
											: ''}</small>
							</label>
							{#if approved.has(scopeKey(permission))}
								<button
									type="button"
									disabled={busy}
									onclick={() => selection && requestRevocation(selection, permission)}
									>Revoke…</button>
							{/if}
						</div>
					{:else}
						<p>No permissions requested.</p>
					{/each}
					{#if removedPermissions.length}
						<p>Removed requests: {removedPermissions.map(permissionLabel).join(', ')}</p>
					{/if}
					{#if proposedPermissions.some((permission) => permission.kind === 'nativeHelper')}
						<p>Native helper trust requires separate approval.</p>
					{/if}
					<div class="toolbar">
						{#if stale}
							<button type="button" disabled={busy} onclick={() => selection && inspect(selection)}
								>Review Again</button>
						{:else}
							{#if approvals.length}
								<button
									type="button"
									disabled={busy}
									onclick={() =>
										selection &&
										review &&
										run({
											kind: 'approve',
											selection,
											epoch: review.epoch,
											permissions: proposedPermissions
												.filter((permission) => approvals.includes(scopeKey(permission)))
												.map(({ kind, scope }) => ({ kind, scope }))
										})}>Save Approvals</button>
							{/if}
							<button
								type="button"
								disabled={busy ||
									requiredUnapproved ||
									active?.selection.digest === selection.digest}
								onclick={() =>
									selection && review && run({ kind: 'apply', selection, epoch: review.epoch })}>
								{enabled && enabled !== selection.digest ? 'Apply Update' : 'Apply'}
							</button>
						{/if}
					</div>
				{/if}
				{#if confirmation}
					<div class="confirmation">
						<p>{confirmation.question}</p>
						<div class="toolbar">
							<button
								type="button"
								disabled={busy}
								onclick={() => confirmation && run(confirmation.request)}
								>{confirmation.label}</button>
							<button type="button" onclick={() => (confirmation = null)}>Cancel</button>
						</div>
					</div>
				{/if}
			</section>
		</div>
	{/if}
	{#if candidate && (view !== 'development' || !development)}
		<p class="notice">
			Candidate {candidate.phase}{candidate.change && 'selection' in candidate.change
				? ` · ${candidate.change.selection.digest.slice(0, 12)}`
				: ''}
		</p>
	{/if}
	{#if issue}
		<div class="notice error" role="alert">
			{typeof issue === 'string' ? issue : issue.message}
			{#if typeof issue !== 'string' && issue.details.source}
				<small
					>{issue.details.source.file}:{issue.details.source.line}:{issue.details.source
						.column}</small>
			{/if}
			{#if typeof issue !== 'string' && issue.details.recovery}<small
					>{issue.details.recovery}</small
				>{/if}
		</div>
	{/if}
	{#if message}<p class="notice" role="status">{message}</p>{/if}
</dialog>

<style>
	dialog {
		inline-size: min(58rem, calc(100vw - 3rem));
		max-block-size: calc(100dvh - 3rem);
		padding: 1.15rem;
		color: var(--gc-color-text);
		background: rgb(24 30 39);
		border: 1px solid rgb(from var(--gc-color-text) r g b / 22%);
		border-radius: 0.75rem;
	}
	dialog::backdrop {
		background: rgb(9 14 21 / 74%);
	}
	header,
	.toolbar,
	.permission {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.55rem;
	}
	header {
		justify-content: space-between;
		margin-block-end: 0.7rem;
	}
	.view-switch {
		margin-block-end: 0.8rem;
	}
	h2,
	h3,
	h4,
	p {
		margin: 0.35rem 0;
	}
	.content {
		display: grid;
		grid-template-columns: minmax(12rem, 0.7fr) minmax(16rem, 1.7fr);
		gap: 1rem;
		margin-block-start: 1rem;
	}
	nav {
		display: grid;
		align-content: start;
		gap: 0.35rem;
	}
	nav button {
		display: grid;
		gap: 0.2rem;
		text-align: start;
		overflow-wrap: anywhere;
	}
	nav span,
	small,
	dt {
		color: rgb(from var(--gc-color-text) r g b / 73%);
	}
	button,
	select {
		padding: 0.35rem 0.6rem;
		font: inherit;
		color: inherit;
		background: rgb(32 40 51);
		border: 1px solid rgb(from var(--gc-color-text) r g b / 18%);
		border-radius: 0.35rem;
	}
	button:hover:enabled,
	button[aria-pressed='true'] {
		border-color: var(--gc-color-focus);
		background: rgb(49 64 84);
	}
	button:disabled,
	select:disabled {
		opacity: 0.55;
	}
	dl {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		gap: 0.25rem 0.6rem;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.permission {
		justify-content: space-between;
		padding-block: 0.2rem;
	}
	.permission label {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem;
	}
	.confirmation,
	.notice {
		margin-block-start: 0.8rem;
	}
	.notice {
		overflow-wrap: anywhere;
	}
	.error {
		color: rgb(255 184 161);
	}
	.error small {
		display: block;
	}
	@media (max-width: 46rem) {
		.content {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
