<script lang="ts">
	import { untrack } from 'svelte';
	import type { ExtensionDevelopmentPhase } from '../../generated/extension_contracts/ExtensionDevelopmentPhase';
	import type { ExtensionDevelopmentStatus } from '../../generated/extension_contracts/ExtensionDevelopmentStatus';
	import type { ActiveExtension } from '../../generated/extension_contracts/ActiveExtension';
	import type { Diagnostic } from '../../generated/extension_contracts/Diagnostic';
	import type { PermissionScope } from '../../generated/extension_contracts/PermissionScope';

	const {
		development,
		active,
		runtimeIssue,
		reviewedPackage,
		permissions,
		busy,
		start,
		stop
	}: {
		development: ExtensionDevelopmentStatus | null;
		active: ActiveExtension | undefined;
		runtimeIssue: Diagnostic | undefined;
		reviewedPackage?: string;
		permissions: PermissionScope[];
		busy: boolean;
		start: (packageId: string, permissions: PermissionScope[]) => void;
		stop: () => void;
	} = $props();

	let packageId = $state(untrack(() => reviewedPackage ?? ''));
	let approved = $state<PermissionScope[]>([]);
	const matchingReview = $derived(packageId.trim() === reviewedPackage);
	const labels: Record<ExtensionDevelopmentPhase, string> = {
		waiting: 'Waiting for the author tool',
		connected: 'Author tool connected',
		building: 'Building source',
		preparing: 'Preparing extension',
		applied: 'Development revision applied',
		failed: 'Development revision failed'
	};
</script>

{#if development}
	<section aria-label="Development session">
		<h3>{development.package}</h3>
		<label>
			Connection address
			<input readonly value={development.address} onclick={(event) => event.currentTarget.select()} />
		</label>
		<p>Connect with <code>golden_extension dev PROJECT --connect ADDRESS</code>.</p>
		<p role="status" aria-label="Development status">
			{labels[development.phase]}
			{development.revision === null ? '' : ` · Build ${development.revision}`}
		</p>
		{#if active}
			<p>
				Active {active.origin.kind === 'development' ? 'development' : 'installed'} archive
				<code>{active.selection.digest.slice(0, 12)}</code>
			</p>
		{/if}
		{#if development.diagnostics.length}
			<p role="alert">{development.diagnostics[0].message}</p>
			{#if development.diagnostics[0].details.recovery}
				<p>{development.diagnostics[0].details.recovery}</p>
			{/if}
			<details>
				<summary>Diagnostic details</summary>
				<ul>
					{#each development.diagnostics as issue}
						<li>
							{#if issue.details.source}
								<code>{issue.details.source.file}:{issue.details.source.line}:{issue.details.source.column}</code>
							{/if}
							{issue.message}
						</li>
					{/each}
				</ul>
			</details>
		{/if}
		{#if runtimeIssue}
			<div role="alert" aria-label="Extension runtime error">
				<p>{runtimeIssue.message}</p>
				{#if runtimeIssue.details.recovery}<p>{runtimeIssue.details.recovery}</p>{/if}
			</div>
			{#if runtimeIssue.details.source}
				<details>
					<summary>Runtime source location</summary>
					<code>{runtimeIssue.details.source.file}:{runtimeIssue.details.source.line}:{runtimeIssue.details.source.column}</code>
				</details>
			{/if}
		{/if}
		<button type="button" disabled={busy} onclick={stop}>Stop Development</button>
	</section>
{:else}
	<form onsubmit={(event) => {
		event.preventDefault();
		start(packageId.trim(), matchingReview ? approved : []);
	}}>
		<label>
			Package ID
			<input bind:value={packageId} placeholder="studio.levels" required disabled={busy} />
		</label>
		{#if matchingReview && permissions.length}
			<fieldset disabled={busy}>
				<legend>Approve for this development session</legend>
				{#each permissions as permission (`${permission.kind}:${permission.scope}`)}
					<label class="scope">
						<input type="checkbox" value={permission} bind:group={approved} />
						{permission.kind.replace(/[A-Z]/g, (letter) => ' ' + letter.toLowerCase())}
						· {permission.scope}
					</label>
				{/each}
			</fieldset>
		{/if}
		<button type="submit" disabled={busy || !packageId.trim()}>Start Development</button>
	</form>
{/if}

<style>
	form,
	section,
	label {
		display: grid;
		gap: 0.55rem;
	}
	h3,
	p {
		margin: 0;
	}
	button {
		justify-self: start;
		padding: 0.35rem 0.6rem;
	}
	button, input {
		font: inherit;
		color: inherit;
		background: rgb(from var(--gc-color-text) r g b / 6%);
		border: 1px solid var(--extension-border);
		border-radius: 0.3rem;
		transition: background-color var(--extension-motion), border-color var(--extension-motion);
	}
	button:hover:enabled {
		border-color: rgb(from var(--gc-color-focus) r g b / 43%);
		background: rgb(from var(--gc-color-accent) r g b / 18%);
	}
	input {
		padding: 0.35rem 0.55rem;
	}
	.scope {
		display: flex;
		align-items: center;
	}
	summary {
		cursor: pointer;
	}
	code,
	[role='alert'] {
		overflow-wrap: anywhere;
	}
</style>
