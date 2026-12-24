<script lang="ts">
	import type { ExtensionManagerReply } from '../../generated/extension_contracts/ExtensionManagerReply';
	import type { OfficialRelease } from '../../generated/extension_contracts/OfficialRelease';
	import type { InstallTarget } from '../../generated/extension_contracts/InstallTarget';
	import { extensionSearchTerms, extensionSearchScore } from './extension-search';
	import extensionIcon from '../../style/icons/extension.svg?raw';

	const {
		catalog,
		query,
		busy,
		install
	}: {
		catalog: Extract<ExtensionManagerReply, { kind: 'officialCatalog' }> | null;
		query: string;
		busy: boolean;
		install: (target: InstallTarget) => void;
	} = $props();

	let versions = $state<Record<string, string>>({});
	const groups = $derived.by(() => {
		const packages = new Map<string, OfficialRelease[]>();
		for (const release of catalog?.releases ?? []) {
			const list = packages.get(release.package) ?? [];
			list.push(release);
			packages.set(release.package, list);
		}
		const terms = extensionSearchTerms(query);
		return [...packages.entries()]
			.map(([id, releases]) => {
				const stable = releases.find((r) => !r.prerelease);
				const version = versions[id] ?? (stable ? '' : releases[0].version);
				const current = releases.find((r) => r.version === version) ?? stable ?? releases[0];
				const words = extensionSearchTerms(
					[id, current.name, current.description, current.publisher, ...current.tags].join(' ')
				);
				return {
					id,
					releases,
					current,
					version,
					stable,
					score: extensionSearchScore(words, terms)
				};
			})
			.filter((row) => row.score >= 0)
			.sort((a, b) => b.score - a.score || a.current.name.localeCompare(b.current.name));
	});
</script>

<section aria-label="Official extensions">
	{#if !catalog}
		<p role="status">Loading official extensions…</p>
	{:else if !catalog.configured}
		<p>
			No official catalog is configured for this application. Choose a file or Git URL to review an
			extension.
		</p>
	{:else}
		{#if !catalog.fresh}<p role="status">
				This signed catalog is out of date. Release information may have changed.
			</p>{/if}
		<div class="grid">
			{#each groups as group (group.id)}
				<article>
					<h3><span aria-hidden="true">{@html extensionIcon}</span>{group.current.name}</h3>
					<small>{group.current.publisher} · {group.id}</small>
					<p>{group.current.description ?? ''}</p>
					<div class="actions">
						<select
							aria-label={'Release of ' + group.id}
							disabled={busy}
							value={group.version}
							onchange={(event) => (versions[group.id] = event.currentTarget.value)}>
							{#if group.stable}<option value="">Latest compatible</option>{/if}
							{#each group.releases as release}
								<option value={release.version}
									>{release.version}{release.prerelease ? ' · Prerelease' : ''}</option>
							{/each}
						</select>
						<button
							class="extension-action primary"
							type="button"
							disabled={busy}
							onclick={() =>
								install({
									kind: 'official',
									package: group.id,
									version: group.version || undefined
								})}>Review install…</button>
					</div>
				</article>
			{:else}
				<p>{catalog.releases.length ? 'No matching extensions' : 'No published releases'}</p>
			{/each}
		</div>
	{/if}
</section>

<style>
	section {
		margin-block-start: 1rem;
		font-size: 0.85rem;
	}
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(100%, 20rem), 1fr));
		gap: 0.75rem;
	}
	article {
		border: 1px solid var(--extension-border);
		padding: 1rem;
		border-radius: 0.65rem;
		overflow-wrap: anywhere;
		display: flex;
		flex-direction: column;
		gap: 0.4rem;
	}
	h3,
	p {
		margin: 0;
	}
	h3,
	.actions {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}
	span :global(svg) {
		width: 1rem;
		fill: var(--gc-color-focus);
	}
	small,
	p {
		color: var(--extension-muted);
	}
	.actions {
		margin-block-start: auto;
		padding-block-start: 0.65rem;
		flex-wrap: wrap;
	}
	select {
		flex: 1;
		min-inline-size: 0;
		padding: 0.3rem;
		background: var(--gc-color-panel);
		color: inherit;
		border: 1px solid var(--extension-border);
		border-radius: 0.35rem;
	}
</style>
