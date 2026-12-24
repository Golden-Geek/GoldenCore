<script lang="ts">
	import { onMount } from 'svelte';
	import type { RemovalImpact } from '../../generated/extension_contracts/RemovalImpact';
	import type { InstallPlanReview } from '../../generated/extension_contracts/InstallPlanReview';
	import type { ExtensionManagerRequest } from '../../generated/extension_contracts/ExtensionManagerRequest';
	import type { Commit } from './installation-review';

	const {
		review,
		impact,
		busy,
		stale,
		revise,
		commit,
		cancel
	}: {
		review: InstallPlanReview;
		impact: RemovalImpact;
		busy: boolean;
		stale: boolean;
		revise: (request: Extract<ExtensionManagerRequest, { kind: 'planRemove' }>) => void;
		commit: (request: Commit) => void;
		cancel: () => void;
	} = $props();

	let now = $state(Date.now());
	const verb = $derived(impact.disableOnly ? 'Disable' : 'Remove');
	const dependents = $derived(
		impact.entries.filter((e) => !e.orphan && e.package !== impact.package)
	);
	const orphans = $derived(impact.entries.filter((e) => e.orphan));
	const blocked = $derived(dependents.length > 0 && !impact.cascade);
	const expired = $derived(stale || now >= Number(review.expiresAtMs));
	const count = $derived(1 + dependents.length + (impact.removeOrphans ? orphans.length : 0));
	onMount(() => {
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	function change(cascade: boolean, removeOrphans: boolean) {
		revise({
			kind: 'planRemove',
			package: impact.package,
			disableOnly: impact.disableOnly,
			cascade,
			removeOrphans
		});
	}
</script>

<section aria-label="Review affected extensions">
	<h3>{verb} {impact.package}?</h3>
	<p>
		{impact.disableOnly
			? 'Installed revisions and permissions will be kept.'
			: 'Removal deletes every installed revision and its permissions. Project data stays in place.'}
	</p>
	{#if dependents.length}
		<label>
			<input
				type="checkbox"
				checked={impact.cascade}
				disabled={busy || expired}
				onchange={() => change(!impact.cascade, impact.removeOrphans)} />
			{verb}
			{dependents.length === 1
				? 'the dependent extension'
				: 'all ' + dependents.length + ' dependent extensions'} first
		</label>
	{/if}
	{#if orphans.length}
		<label>
			<input
				type="checkbox"
				checked={impact.removeOrphans}
				disabled={busy || expired}
				onchange={() => change(impact.cascade, !impact.removeOrphans)} />
			Also remove unused dependencies ({orphans.length})
		</label>
	{/if}
	<ol>
		{#each impact.entries as entry (entry.package)}
			<li>
				<span class:keep={entry.orphan && !impact.removeOrphans}>
					{entry.orphan && !impact.removeOrphans ? 'Keep' : verb}
				</span>
				<div>
					<strong>{entry.package}</strong>
					{entry.version ?? ''}
					{#if !entry.enabled}
						· Disabled{/if}
					{#if entry.direct}
						· Direct{/if}
					{#if entry.pinned}
						· Pinned{/if}
					{#if entry.project}
						· Used in the current project{/if}
					{#if entry.orphan}<small>No remaining consumer</small>
					{:else if entry.requiredBy.length}<small>Required by {entry.requiredBy.join(', ')}</small
						>{/if}
				</div>
			</li>
		{/each}
	</ol>
	{#if expired}
		<p role="alert">This review is out of date. Start a new review.</p>
	{:else if blocked}
		<p role="status">
			Other extensions require this package. Approve the dependent changes to continue.
		</p>
	{/if}
	<div class="actions">
		<button class="extension-action" type="button" disabled={busy} onclick={cancel}
			>Cancel changes</button>
		<button
			class="extension-action danger"
			type="button"
			disabled={busy || expired || blocked}
			onclick={() => commit({ kind: 'commitPlan', plan: review.plan, approvals: [], native: [] })}>
			{verb}
			{count}
			{count === 1 ? 'extension' : 'extensions'}
		</button>
	</div>
</section>

<style>
	section {
		max-inline-size: 45rem;
		margin-inline: auto;
		overflow-wrap: anywhere;
		font-size: 0.9rem;
	}
	h3 {
		font-size: 1.1rem;
	}
	p,
	small {
		color: var(--extension-muted);
	}
	label,
	.actions,
	li {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		padding-block: 0.45rem;
	}
	ol {
		list-style: none;
		padding: 0;
		border-block-end: 1px solid var(--extension-border);
	}
	li {
		border-block-start: 1px solid var(--extension-border);
		padding-block: 0.85rem;
	}
	li span {
		flex: 0 0 5rem;
		color: #ffba97;
	}
	small {
		display: block;
		margin-block-start: 0.25rem;
	}
	li span.keep {
		color: var(--extension-muted);
	}
	.actions {
		justify-content: flex-end;
		flex-wrap: wrap;
	}
</style>
