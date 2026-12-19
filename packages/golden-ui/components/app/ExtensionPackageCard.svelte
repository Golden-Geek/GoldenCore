<script lang="ts">
	import type { ExtensionListing } from '../../generated/extension_contracts/ExtensionListing';
	import extensionIcon from '../../style/icons/extension.svg?raw';
	import websiteIcon from '../../style/icons/open-external.svg?raw';
	import removeIcon from '../../style/icons/delete.svg?raw';
	import arrowIcon from '../../style/icons/arrow_down.svg?raw';

	const {
		id,
		listing,
		status,
		expanded,
		busy,
		action,
		toggle,
		choose,
		openWebsite,
		remove
	}: {
		id: string;
		listing: ExtensionListing | undefined;
		status: 'Active' | 'Disabled' | 'Unavailable' | 'Development';
		expanded: boolean;
		busy: boolean;
		action: string;
		toggle: () => void;
		choose: () => void;
		openWebsite: () => void;
		remove: () => void;
	} = $props();
	let failedIcon = $state<string | null>(null);

	const name = $derived(listing?.name ?? id);
	const summary = $derived(
		listing?.presentation?.summary ?? listing?.description?.trim().split(/\r?\n/, 1)[0]
	);
</script>

<button
	id={'gc-extension-card-' + id}
	type="button"
	class="card-main"
	aria-label={'Details for ' + name}
	aria-expanded={expanded}
	aria-disabled={busy}
	aria-controls={'gc-extension-details-' + id}
	onclick={toggle}>
	<span class="card-header">
		<span class="extension-icon" aria-hidden="true">
			{#if listing?.icon && listing.icon !== failedIcon}
				<img
					src={listing.icon}
					alt=""
					draggable="false"
					onerror={() => (failedIcon = listing?.icon ?? null)} />
			{:else}
				{@html extensionIcon}
			{/if}
		</span>
		<span class="identity">
			<strong>{name}</strong>
			<span class="author">{listing?.presentation?.author ?? id}</span>
		</span>
		<span class="chevron" aria-hidden="true">{@html arrowIcon}</span>
	</span>
	{#if summary}<span class="summary">{summary}</span>{/if}
</button>
<div class="card-actions">
	<span
		class="status"
		class:live={status === 'Active' || status === 'Development'}
		title={'Installed · ' + status}>
		{status}
	</span>
	<div class="actions">
		<button class="extension-action primary" type="button" disabled={busy} onclick={choose}
			>{action}</button>
		{#if listing?.presentation?.website}
			<button
				class="extension-action icon-button"
				type="button"
				disabled={busy}
				aria-label={'Open website for ' + name}
				title={'Open ' + listing.presentation.website}
				onclick={openWebsite}>
				{@html websiteIcon}
			</button>
		{/if}
		<button
			class="extension-action icon-button danger"
			type="button"
			disabled={busy}
			aria-label={'Remove ' + name}
			title="Remove extension"
			onclick={remove}>
			{@html removeIcon}
		</button>
	</div>
</div>

<style>
	.card-main {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		align-content: start;
		justify-items: stretch;
		gap: 0.75rem;
		min-inline-size: 0;
		flex: 1;
		padding: 0.85rem;
		border: 0;
		border-radius: 0.55rem 0.55rem 0 0;
		background: transparent;
		color: inherit;
		font: inherit;
		text-align: start;
	}
	.card-main[aria-disabled='true'] {
		cursor: default;
	}
	.card-header,
	.card-actions,
	.actions {
		display: flex;
		align-items: center;
	}
	.card-header {
		gap: 0.65rem;
	}
	.extension-icon {
		display: grid;
		place-items: center;
		flex: 0 0 2.6rem;
		block-size: 2.6rem;
		border-radius: 0.55rem;
		background: rgb(from var(--gc-color-accent) r g b / 14%);
		color: var(--gc-color-focus);
		overflow: hidden;
	}
	.extension-icon :global(svg) {
		inline-size: 1.4rem;
		fill: currentColor;
	}
	.extension-icon img {
		inline-size: 100%;
		block-size: 100%;
		object-fit: contain;
	}
	.identity {
		flex: 1;
		min-inline-size: 0;
	}
	.identity strong,
	.author {
		display: block;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.identity strong {
		font-size: 0.96rem;
	}
	.author {
		margin-block-start: 0.15rem;
		color: var(--extension-muted);
		font-size: 0.76rem;
	}
	.chevron {
		display: flex;
		color: var(--extension-muted);
		transition: transform var(--extension-motion) ease;
	}
	.chevron :global(svg) {
		inline-size: 0.8rem;
		block-size: 0.8rem;
		fill: currentColor;
	}
	.card-main[aria-expanded='true'] .chevron {
		transform: rotate(180deg);
	}
	.summary {
		display: -webkit-box;
		-webkit-box-orient: vertical;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		overflow: hidden;
		overflow-wrap: anywhere;
		color: var(--extension-muted);
		font-size: 0.82rem;
		line-height: 1.45;
	}
	.card-actions {
		min-block-size: 2.65rem;
		padding: 0.45rem 0.65rem;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 0.4rem;
		border-block-start: 1px solid var(--extension-border);
	}
	.actions {
		flex-wrap: wrap;
		gap: 0.3rem;
	}
	.actions .primary {
		max-inline-size: 14rem;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.status {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		font-size: 0.73rem;
		color: var(--extension-muted);
	}
	.status::before {
		content: '';
		inline-size: 0.38rem;
		block-size: 0.38rem;
		border-radius: 50%;
		background: currentColor;
	}
	.status.live {
		color: var(--gc-color-focus);
	}
	.icon-button :global(svg) {
		inline-size: 0.85rem;
		block-size: 0.85rem;
		fill: currentColor;
	}
</style>
