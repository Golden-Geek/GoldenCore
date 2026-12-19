<script lang="ts">
	import type { ExtensionRegistryReport } from '../../generated/extension_contracts/ExtensionRegistryReport';
	import type { ExtensionProjectChoice } from '../../generated/extension_contracts/ExtensionProjectChoice';

	const {
		report,
		busy,
		choose
	}: {
		report: ExtensionRegistryReport;
		busy: boolean;
		choose: (selection: ExtensionProjectChoice, requested: string | null) => Promise<void>;
	} = $props();
	let filter = $state('');
	let selected = $state('');
	const contracts = $derived.by(() => {
		const byKey = new Map(report.contracts.map((entry) => [entry.descriptor.key, entry]));
		for (const feature of report.plan?.features ?? []) {
			if (feature.publisher) {
				byKey.set(feature.descriptor.key, {
					descriptor: feature.descriptor,
					availability: { kind: 'available' }
				});
			}
		}
		const query = filter.trim().toLowerCase();
		return [...byKey.values()]
			.filter(({ descriptor }) =>
				`${descriptor.key} ${descriptor.owner}`.toLowerCase().includes(query)
			)
			.sort((left, right) => left.descriptor.key.localeCompare(right.descriptor.key));
	});
	const entry = $derived(
		contracts.find(({ descriptor }) => descriptor.key === selected) ?? contracts[0]
	);
	const projectChoice = $derived(
		report.projectChoices.find((choice) => choice.contract === entry?.descriptor.key)
	);
	const candidates = $derived(
		projectChoice?.candidates ??
			[
				...report.builtins
					.filter((item) => item.contract === entry?.descriptor.key)
					.map((item) => item.implementation),
				...(report.plan?.contributions ?? [])
					.filter(
						(item) =>
							item.key.contract === entry?.descriptor.key && item.declaration.kind === 'provide'
					)
					.map((item) => item.key.implementation)
			].sort()
	);
	const modifiers = $derived(
		report.plan?.modifiers.filter((chain) => chain.contract === entry?.descriptor.key) ?? []
	);
	const missingProvider = $derived(
		projectChoice?.choice.requested &&
			!projectChoice.candidates.includes(projectChoice.choice.requested)
			? projectChoice.choice.requested
			: null
	);
</script>

<section aria-label="Registry explorer">
	<p>
		{Object.keys(report.status.active).length} active · {report.status.retiring.length} retiring
	</p>
	<label>
		Filter contracts
		<input type="search" bind:value={filter} />
	</label>
	<div class="registry">
		<nav aria-label="Contracts">
			{#each contracts as contract (contract.descriptor.key)}
				<button
					type="button"
					aria-pressed={entry === contract}
					onclick={() => (selected = contract.descriptor.key)}>
					{contract.descriptor.key}
				</button>
			{:else}
				<p>{filter ? 'No matching contracts.' : 'No registered contracts.'}</p>
			{/each}
		</nav>
		{#if entry}
			<div>
				<h3>{entry.descriptor.key}</h3>
				<p>{entry.descriptor.documentation}</p>
				<dl>
					<dt>Owner</dt>
					<dd>{entry.descriptor.owner}</dd>
					<dt>Availability</dt>
					<dd>
						{entry.availability.kind === 'available' ? 'Available' : entry.availability.reason}
					</dd>
					<dt>Default implementation</dt>
					<dd>{entry.descriptor.defaultImplementation ?? 'None'}</dd>
					{#if projectChoice}
						<dt>Effective provider</dt>
						<dd>{projectChoice.choice.effective ?? 'Unavailable'}</dd>
					{/if}
				</dl>
				{#if projectChoice}
					<label>
						Requested provider
						<select
							title={projectChoice.label}
							value={projectChoice.choice.requested ?? ''}
							disabled={busy || !projectChoice.editable}
							onchange={(event) => {
								if (projectChoice) void choose(projectChoice, event.currentTarget.value || null);
							}}>
							<option value="">Default</option>
							{#each projectChoice.candidates as candidate (candidate)}
								<option value={candidate}>{candidate}</option>
							{/each}
							{#if missingProvider}
								<option value={missingProvider} disabled>{missingProvider} (unavailable)</option>
							{/if}
						</select>
					</label>
					{#if projectChoice.choice.status === 'fallback'}
						<p role="status">The requested provider is unavailable. Using the default.</p>
					{:else if projectChoice.choice.status === 'unavailable'}
						<p role="status">No provider can serve the current choice.</p>
					{/if}
				{/if}
				<h4>Available implementations</h4>
				{#if candidates.length}
					<ul aria-label="Available implementations">
						{#each candidates as candidate (candidate)}<li>{candidate}</li>{/each}
					</ul>
				{:else}
					<p>No available implementations.</p>
				{/if}
				{#if modifiers.length}
					<h4>Modifier chains</h4>
					{#each modifiers as chain}
						<p>{chain.stage} · {chain.ordered.join(' → ')}</p>
					{/each}
				{/if}
			</div>
		{/if}
	</div>
	{#if report.status.diagnostics.length}
		<details>
			<summary>Registry diagnostics</summary>
			<ul>
				{#each report.status.diagnostics as diagnostic}
					<li>{diagnostic.package ? diagnostic.package + ' · ' : ''}{diagnostic.message}</li>
				{/each}
			</ul>
		</details>
	{/if}
</section>

<style>
	.registry {
		display: grid;
		grid-template-columns: minmax(12rem, 0.9fr) minmax(16rem, 1.4fr);
		gap: 1rem;
		margin-block: 0.65rem;
	}
	label {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}
	nav {
		display: grid;
		align-content: start;
		gap: 0.35rem;
		max-block-size: 45vh;
		overflow: auto;
	}
	button,
	input,
	select {
		padding: 0.35rem 0.6rem;
		font: inherit;
		color: inherit;
		background: rgb(from var(--gc-color-text) r g b / 6%);
		border: 1px solid var(--extension-border);
		border-radius: 0.35rem;
		transition: background-color var(--extension-motion), border-color var(--extension-motion);
	}
	button {
		text-align: start;
		overflow-wrap: anywhere;
	}
	button:hover:enabled,
	button[aria-pressed='true'] {
		border-color: rgb(from var(--gc-color-focus) r g b / 43%);
		background: rgb(from var(--gc-color-accent) r g b / 18%);
	}
	h3,
	h4,
	p {
		margin: 0.35rem 0;
		overflow-wrap: anywhere;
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
	ul {
		padding-inline-start: 1.35rem;
		overflow-wrap: anywhere;
	}
	@media (max-width: 46rem) {
		.registry {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
