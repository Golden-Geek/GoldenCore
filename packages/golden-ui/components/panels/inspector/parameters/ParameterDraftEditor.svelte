<script lang="ts">
	import { untrack } from 'svelte';
	import { CSS_UNIT_OPTIONS } from '../../../../css-value';
	import type { CssUnit, ParamValue, UiNodeDto } from '../../../../types';
	import type { Color } from '../../../common/Color.svelte';
	import ColorPicker from '../../../common/ColorPicker.svelte';
	import FileInput from '../../../common/FileInput.svelte';
	import Slider from '../../../common/Slider.svelte';
	import ReferenceTreeEditor from './ReferenceTreeEditor.svelte';

	let {
		value,
		node,
		disabled = false,
		oncommit,
		oncancel
	}: {
		value: ParamValue;
		node: UiNodeDto;
		disabled?: boolean;
		oncommit(value: ParamValue): void;
		oncancel(): void;
	} = $props();
	let draft = $state(untrack(() => value));
	const constraints = $derived(node.data.kind === 'parameter' ? node.data.param.constraints : null);
	const range = $derived(constraints?.range?.kind === 'uniform' ? constraints.range : null);
	let bytesText = $state(untrack(() => (value.kind === 'bytes' ? value.value.join(' ') : '')));
	const bytes = $derived(
		bytesText.trim()
			? bytesText
					.trim()
					.split(/[\s,]+/)
					.map(Number)
			: []
	);
	const bytesValid = $derived(
		bytes.every((byte) => Number.isInteger(byte) && byte >= 0 && byte <= 255)
	);
	const valid = $derived(draft.kind !== 'trigger' && (draft.kind !== 'bytes' || bytesValid));

	function numberInput(event: Event, update: (next: number) => void) {
		const value = (event.currentTarget as HTMLInputElement).valueAsNumber;
		if (Number.isFinite(value)) update(value);
	}

	function setScalar(next: number) {
		if (draft.kind === 'int' || draft.kind === 'float')
			draft = { kind: draft.kind, value: draft.kind === 'int' ? Math.trunc(next) : next };
	}

	function setComponent(index: number, next: number) {
		if (draft.kind === 'vec2' || draft.kind === 'vec3') draft.value[index] = next;
	}
</script>

<form
	aria-label="Edit stored preset value"
	onsubmit={(event) => {
		event.preventDefault();
		if (!disabled && valid)
			oncommit(draft.kind === 'bytes' ? { kind: 'bytes', value: bytes } : draft);
	}}>
	<fieldset {disabled}>
		{#if draft.kind === 'int' || draft.kind === 'float'}
			<input
				aria-label="Stored value"
				type="number"
				step={draft.kind === 'int' ? 1 : 'any'}
				value={draft.value}
				oninput={(event) => numberInput(event, setScalar)} />
			{#if range?.min !== undefined && range.max !== undefined && range.min < range.max}
				<div class="slider">
					<Slider
						accessibleLabel="Adjust stored value"
						value={draft.value}
						min={range.min}
						max={range.max}
						step={draft.kind === 'int' ? 1 : constraints?.step}
						stepBase={constraints?.step_base}
						onValueChange={setScalar} />
				</div>
			{/if}
		{:else if draft.kind === 'enum'}
			{@const options = constraints?.enum_options ?? []}
			{@const authored = draft.value}
			{@const enumValue = options.find(({ value }) => value.kind === 'enum' && value.value === authored)?.variant_id ?? authored}
			<select
				aria-label="Stored value"
				value={enumValue}
				onchange={(event) => {
					const selected = event.currentTarget.value;
					const option = options.find(({ variant_id }) => variant_id === selected);
					draft = { kind: 'enum', value: option?.value.kind === 'enum' ? option.value.value : selected };
				}}>
				{#each options as option (option.variant_id)}
					<option value={option.variant_id}>{option.label}</option>
				{/each}
				{#if !options.some((option) => option.variant_id === enumValue)}
					<option value={enumValue}>{enumValue || 'None'}</option>
				{/if}
			</select>
		{:else if draft.kind === 'bool'}
			<label
				><input
					type="checkbox"
					checked={draft.value}
					onchange={(event) => (draft = { kind: 'bool', value: event.currentTarget.checked })} /> Stored
				value</label>
		{:else if draft.kind === 'vec2' || draft.kind === 'vec3'}
			{#each draft.value as component, index (index)}
				<input
					aria-label={['X', 'Y', 'Z'][index]}
					type="number"
					step="any"
					value={component}
					oninput={(event) => numberInput(event, (next) => setComponent(index, next))} />
			{/each}
		{:else if draft.kind === 'color'}
			<div class="color">
				<ColorPicker
					color={draft.value}
					previewIsSwitch
					onchange={(color: Color) =>
						(draft = { kind: 'color', value: [color.r, color.g, color.b, color.a] })} />
			</div>
		{:else if draft.kind === 'file'}
			<FileInput
				label="Stored file"
				value={draft.value}
				fileConstraints={constraints?.file}
				oncommit={(next) => (draft = { kind: 'file', value: next })} />
		{:else if draft.kind === 'css_value'}
			<input
				aria-label="Stored value"
				type="number"
				step="any"
				value={draft.value}
				oninput={(event) =>
					numberInput(event, (next) => {
						if (draft.kind === 'css_value') draft.value = next;
					})} />
			<select
				aria-label="Unit"
				value={draft.unit}
				onchange={(event) => {
					if (draft.kind === 'css_value') draft.unit = event.currentTarget.value as CssUnit;
				}}>
				{#each CSS_UNIT_OPTIONS as { unit, label } (unit)}<option value={unit}>{label}</option
					>{/each}
			</select>
		{:else if draft.kind === 'reference'}
			<ReferenceTreeEditor
				{node}
				readOnly={disabled}
				draft={{
					value: draft,
					change: (next) => {
						draft = next;
					}
				}} />
		{:else if draft.kind === 'str'}
			<input
				aria-label="Stored value"
				value={draft.value}
				oninput={(event) => (draft = { kind: 'str', value: event.currentTarget.value })} />
		{:else if draft.kind === 'bytes'}
			<input aria-label="Stored bytes" bind:value={bytesText} aria-invalid={!bytesValid} />
		{/if}
		<button type="submit" disabled={!valid}>Save value</button>
		<button type="button" onclick={oncancel}>Cancel</button>
	</fieldset>
</form>

<style>
	fieldset {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
		border: 0;
		margin: 0;
		padding: 0;
	}
	input[type='number'] {
		width: 7rem;
	}
	.slider {
		min-inline-size: 7rem;
		min-block-size: 1.5rem;
		display: flex;
	}
	.color {
		inline-size: min(12rem, 100%);
	}
</style>
