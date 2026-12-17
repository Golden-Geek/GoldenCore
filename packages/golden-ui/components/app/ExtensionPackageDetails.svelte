<script lang="ts">
	import type { Contribution } from '../../generated/extension_contracts/Contribution';
	import type { PackageManifest } from '../../generated/extension_contracts/PackageManifest';
	import type { Participation } from '../../generated/extension_contracts/Participation';

	const { manifest }: { manifest: PackageManifest } = $props();
	const actions: Record<Participation, string> = {
		contribute: 'Adds',
		observe: 'Observes',
		modify: 'Can modify',
		provide: 'Provides',
		replace: 'Can replace',
		publish: 'Publishes'
	};
	const hasContent = $derived(Boolean(manifest.views?.length || manifest.authoredTypes.length ||
		manifest.contributes.length || manifest.publishes.length || manifest.publishesServices?.length));

	function contributionName({ data, id }: Contribution) {
		return data && typeof data === 'object' && !Array.isArray(data) &&
			typeof data.label === 'string' && data.label.trim() ? data.label : id;
	}

	function contractName(contract: string) {
		return contract.split('.').slice(1).join(' ').replaceAll('-', ' ') || contract;
	}
</script>

{#if manifest.description}
	<p class="description">{manifest.description}</p>
{/if}
<section aria-label="Package contents">
	<h4>Package contents</h4>
	{#if hasContent}
		<ul>
			{#each manifest.views ?? [] as panel (panel.id)}
				<li>
					<span>Adds panel <strong>{panel.label}</strong></span>
					<small>{panel.category?.trim() || 'Extensions'} · {panel.surface === 'viewport' ? 'Viewport' : 'Text view'} · {manifest.authoredTypes.find((type) => type.id === panel.target)?.label ?? panel.target}</small>
				</li>
			{/each}
			{#each manifest.contributes as contribution (contribution.id)}
				<li>
					<span>{actions[contribution.kind]} {contractName(contribution.contract)} <strong>{contributionName(contribution)}</strong></span>
					<small>{contribution.contract}@{contribution.major}{contribution.gatedBy ? ' · Optional' : ''}</small>
				</li>
			{/each}
			{#each manifest.authoredTypes as type (type.id)}
				<li>Declares authored type <strong>{type.label}</strong></li>
			{/each}
			{#each manifest.publishes as feature (feature.key)}
				<li>Publishes feature <strong>{feature.key}</strong></li>
			{/each}
			{#each manifest.publishesServices ?? [] as service (service.key)}
				<li>Publishes service <strong>{service.key}</strong></li>
			{/each}
		</ul>
	{:else}
		<p>No panels, authored types, or contributions declared.</p>
	{/if}
</section>

<style>
	.description {
		white-space: pre-line;
	}
	section, .description {
		margin-block: 0.6rem;
		overflow-wrap: anywhere;
	}
	h4, p {
		margin: 0.35rem 0;
	}
	ul {
		margin: 0;
		padding-inline-start: 1.15rem;
	}
	li + li {
		margin-block-start: 0.3rem;
	}
	small {
		display: block;
		color: rgb(from var(--gc-color-text) r g b / 73%);
	}
</style>
