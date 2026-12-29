<script lang="ts">
	import type { UiPresetPreviewRow } from '../../../generated/rust_protocol/UiPresetPreviewRow';
	import { fromRustParamValue } from '../../../transport/codecs/values';
	import { formatParamValue } from '../dashboard/dashboard-model';
	import { NODE_ENABLED_ASPECT } from './preset-model';

	let {
		row,
		showLabel = false,
		overlay = false,
		fill = false,
		maximumFractionDigits
	}: {
		row: UiPresetPreviewRow;
		showLabel?: boolean;
		overlay?: boolean;
		fill?: boolean;
		maximumFractionDigits?: number;
	} = $props();
	const inherited = $derived(row.origin.preset !== row.preset);
	const value = $derived(
		row.target.aspect === NODE_ENABLED_ASPECT && row.value && 'Bool' in row.value
			? row.value.Bool ? 'Enabled' : 'Disabled'
			: row.value ? formatParamValue(fromRustParamValue(row.value), maximumFractionDigits) : ''
	);
	const text = $derived([value, row.summary].filter(Boolean).join(' · '));
	const tooltip = $derived(
		`${inherited ? 'Inherited from' : 'From'} ${row.originLabel} · ${row.providerLabel}`
	);
</script>

{#if text}
	<span
		class="preset-preview-value"
		class:inherited
		class:overlay
		class:fill
		title={tooltip}
		aria-label={`Preset preview. ${tooltip}. ${text}`}>
		{#if showLabel}<small>Preset</small>{/if}
		<span>{text}</span>
	</span>
{/if}

<style>
	.preset-preview-value {
		--preset-preview-accent: var(--gc-preset-preview-local, #65d6e1);
		min-inline-size: 0;
		max-inline-size: 100%;
		padding: 0.1rem 0.35rem;
		border-inline-start: 2px solid var(--preset-preview-accent);
		background: color-mix(in srgb, var(--preset-preview-accent) 9%, transparent);
		border-radius: 0.2rem;
		display: inline-flex;
		align-items: baseline;
		gap: 0.35rem;
		font-size: 0.78rem;
		color: var(--gc-color-text);
	}
	.inherited {
		--preset-preview-accent: var(--gc-preset-preview-inherited, #bd9cf2);
		border-inline-start-style: dashed;
	}
	.fill {
		position: absolute;
		inset: 0;
		box-sizing: border-box;
		inline-size: 100%;
		block-size: 100%;
		align-items: center;
		pointer-events: none;
		background: color-mix(
			in srgb,
			var(--preset-preview-accent) 15%,
			var(--gc-color-background, #20232a)
		);
		z-index: 1;
	}
	.overlay {
		position: absolute;
		pointer-events: none;
		inset-block-end: 0.25rem;
		inset-inline-start: 0.25rem;
		max-inline-size: calc(100% - 0.5rem);
		background: var(--gc-color-background);
		z-index: 1;
	}
	small {
		color: var(--preset-preview-accent);
	}
	span > span {
		min-inline-size: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
</style>
