<script lang="ts">
	import { onDestroy } from 'svelte';
	import { hasDesktopHost } from '../../host/desktop';
	import { platform } from '../../store/platform.svelte';
	import { constrainSliderValue, sliderDragDelta } from './slider-value';
	let {
		value = $bindable(),
		min = undefined,
		max = undefined,
		step = 0,
		stepBase = undefined,
		dragStep = undefined,
		sensitivity = 1,
		orientation = 'horizontal',
		disabled = false,
		readOnly = false,
		onStartEdit = null,
		onEndEdit = null,
		onValueChange = null,
		bgColor = 'var(--gc-color-slider-bg)',
		fgColor = 'var(--gc-color-slider-fg)',
		label = '',
		accessibleLabel = 'Adjust value',
		showValue = false,
		forceInfinite = false,
		preview = null as { value: number; inherited: boolean; label: string } | null
	} = $props();

	let infiniteMode = $derived(min === undefined || max === undefined || forceInfinite);
	let sliderDiv = $state(null as HTMLDivElement | null);

	let isHorizontal = $derived(orientation === 'horizontal');
	let isDragging = $state(false);
	let displayPreview = $derived(!infiniteMode && !isDragging && max > min ? preview : null);
	const previewDescriptionId = $props.id();
	let initialValue = 0;
	let rawValue = 0;
	let lastPosition = 0;
	let pointer: number | null = null;
	let owner: HTMLElement | null = null;
	let releaseMouse: (() => void) | null = null;

	let midZero = $derived(min < 0 && max > 0);
	let relativeValue = $derived(
		midZero ? (value >= 0 ? value / max : value / min) : (value - min) / (max - min)
	);
	let relativeZero = $derived(midZero ? Math.abs(min) / (max - min) : 0);

	let targetLeft = $derived(
		!midZero ? 0 : value >= 0 ? relativeZero : relativeZero * (1 - relativeValue)
	);

	let targetRight = $derived(
		1 -
			(!midZero
				? relativeValue
				: value >= 0
					? relativeZero + relativeValue * (1 - relativeZero)
					: relativeZero)
	);
	const markerPosition = (sample: number) =>
		100 * Math.max(0, Math.min(1, (sample - min) / (max - min)));

	function publish(candidate: number) {
		const next = constrainSliderValue(candidate, { min, max, step, stepBase });
		if (!Number.isFinite(next) || next === value) return;
		value = next;
		onValueChange?.(next);
	}
	function begin() {
		isDragging = true;
		initialValue = rawValue = value;
		onStartEdit?.();
	}
	function finish(cancel = false) {
		if (!isDragging) return;
		isDragging = false;
		const element = owner,
			id = pointer,
			release = releaseMouse;
		owner = null;
		pointer = null;
		releaseMouse = null;
		release?.();
		if (id !== null && element?.hasPointerCapture(id)) element.releasePointerCapture(id);
		if (cancel) publish(initialValue);
		onEndEdit?.();
	}
	function dragPosition(event: PointerEvent) {
		return isHorizontal ? event.clientX : -event.clientY;
	}
	function hideMouse(element: HTMLElement) {
		const doc = element.ownerDocument;
		const cursorClasses = doc.documentElement.classList;
		cursorClasses.add('slider-hide-cursor');
		const showCursor = () => cursorClasses.remove('slider-hide-cursor');
		// WebView2 shows a native prompt for pointer lock. Keep the existing pointer capture there.
		if ((platform.isWindows && hasDesktopHost()) || !element.requestPointerLock) {
			releaseMouse = showCursor;
			return;
		}
		const listeners = new AbortController();
		let acquired = false;
		function unlock() {
			listeners.abort();
			doc.exitPointerLock();
		}
		function release() {
			showCursor();
			if (doc.pointerLockElement === element) {
				unlock();
			} else if (acquired) {
				listeners.abort();
			}
			// A pending request can still succeed after mouseup. Keep listening until it settles.
		}
		releaseMouse = release;

		doc.addEventListener(
			'pointerlockchange',
			() => {
				if (doc.pointerLockElement === element) {
					acquired = true;
					if (releaseMouse !== release) unlock();
				} else if (acquired) {
					listeners.abort();
					finish(true);
				}
			},
			{ signal: listeners.signal }
		);
		function requestLock(options?: PointerLockOptions) {
			function lockFailed(error?: unknown) {
				if (
					options?.unadjustedMovement &&
					error instanceof DOMException &&
					error.name === 'NotSupportedError' &&
					releaseMouse === release
				) {
					requestLock();
				} else {
					listeners.abort();
				}
			}
			try {
				const request = element.requestPointerLock(options);
				if (request) {
					void request.catch(lockFailed);
				} else {
					// Legacy browsers return void and report failure only through the event.
					doc.addEventListener('pointerlockerror', lockFailed, { signal: listeners.signal });
				}
			} catch (error) {
				lockFailed(error);
			}
		}
		// Chromium on Windows can reposition the cursor for adjusted pointer lock.
		// Raw input keeps the slider's movement independent of that repositioning.
		requestLock({ unadjustedMovement: true });
	}
	function startDrag(event: PointerEvent) {
		if (disabled || readOnly || event.button !== 0 || isDragging) return;
		const element = event.currentTarget as HTMLElement;
		if (element.ownerDocument.pointerLockElement) return;
		event.preventDefault();
		event.stopPropagation();
		owner = element;
		element.focus();
		pointer = event.pointerId;
		lastPosition = dragPosition(event);
		begin();
		element.setPointerCapture(pointer);
		if (event.pointerType === 'mouse') hideMouse(element);
	}
	function dragUpdate(event: PointerEvent) {
		if (!isDragging || event.pointerId !== pointer) return;
		const position = dragPosition(event);
		const movement = isHorizontal ? event.movementX : -event.movementY;
		const delta =
			owner?.ownerDocument.pointerLockElement === owner ? movement : position - lastPosition;
		lastPosition = position;
		if (delta === 0) return;
		const bounds = sliderDiv?.getBoundingClientRect();
		rawValue += sliderDragDelta(delta, {
			min,
			max,
			step,
			dragStep,
			span: (isHorizontal ? bounds?.width : bounds?.height) ?? 1,
			relative: infiniteMode,
			sensitivity: sensitivity * (event.altKey ? 0.1 : event.shiftKey ? 10 : 1)
		});
		// Clamp the accumulator at bounds while retaining fractional steps between moves.
		rawValue = Math.max(min ?? -Infinity, Math.min(max ?? Infinity, rawValue));
		publish(rawValue);
	}
	function keydown(event: KeyboardEvent) {
		if (event.key === 'Escape' && isDragging) {
			event.preventDefault();
			event.stopPropagation();
			finish(true);
			return;
		}
		if (disabled || readOnly || pointer !== null) return;
		const direction = ['ArrowRight', 'ArrowUp', 'PageUp'].includes(event.key)
			? 1
			: ['ArrowLeft', 'ArrowDown', 'PageDown'].includes(event.key)
				? -1
				: 0;
		if (!direction && !['Home', 'End'].includes(event.key)) return;
		event.preventDefault();
		event.stopPropagation();
		if (!isDragging) begin();
		const unit = step || dragStep || (infiniteMode ? 0.1 : (max - min) / 100);
		const amount =
			unit * (event.key.startsWith('Page') || event.shiftKey ? 10 : event.altKey ? 0.1 : 1);
		publish(
			event.key === 'Home'
				? (min ?? value)
				: event.key === 'End'
					? (max ?? value)
					: value + direction * amount
		);
	}
	function pointerFinish(event: PointerEvent, cancel = false) {
		if (event.pointerId === pointer) finish(cancel);
	}
	function lostPointerCapture(event: PointerEvent) {
		// Taking pointer lock releases any previous pointer capture.
		if (owner?.ownerDocument.pointerLockElement !== owner) pointerFinish(event, true);
	}
	$effect(() => {
		if (disabled || readOnly) finish();
	});
	onDestroy(() => finish());
</script>

{#if infiniteMode}
	<button
		class="button infinite-slider {isDragging ? 'dragging' : ''}"
		role="slider"
		aria-label={accessibleLabel}
		aria-valuenow={value}
		aria-valuemin={min}
		aria-valuemax={max}
		aria-orientation={isHorizontal ? 'horizontal' : 'vertical'}
		disabled={disabled || readOnly}
		onpointerdown={startDrag}
		onpointermove={dragUpdate}
		onpointerup={(event) => pointerFinish(event)}
		onpointercancel={(event) => pointerFinish(event, true)}
		onlostpointercapture={lostPointerCapture}
		onkeydown={keydown}
		onkeyup={() => {
			if (pointer === null) finish();
		}}
		onblur={() => finish()}
		onclick={(event) => event.stopPropagation()}>
		↔
	</button>
{:else}
	<div
		class="slider"
		class:disabled
		class:vertical={!isHorizontal}
		class:readonly={readOnly}
		bind:this={sliderDiv}
		onpointerdown={startDrag}
		onpointermove={dragUpdate}
		onpointerup={(event) => pointerFinish(event)}
		onpointercancel={(event) => pointerFinish(event, true)}
		onlostpointercapture={lostPointerCapture}
		onkeydown={keydown}
		onkeyup={() => {
			if (pointer === null) finish();
		}}
		onblur={() => finish()}
		onclick={(event) => event.stopPropagation()}
		role="slider"
		aria-label={accessibleLabel}
		aria-valuenow={value}
		aria-valuemin={min}
		aria-valuemax={max}
		aria-disabled={disabled || readOnly}
		aria-orientation={isHorizontal ? 'horizontal' : 'vertical'}
		aria-describedby={displayPreview ? previewDescriptionId : undefined}
		title={displayPreview?.label}
		tabindex={disabled || readOnly ? -1 : 0}
		style="--bg-color: {bgColor}; --fg-color: {fgColor};">
		<div
			class="slider-foreground {midZero ? 'mid-zero' : ''}"
			style="--value: {(value - min) / (max - min)};  --left:{targetLeft *
				100}%; --right:{targetRight * 100}%">
		</div>
		{#if displayPreview}
			<span id={previewDescriptionId} hidden>{displayPreview.label}</span>
			<span
				class="preset-slider-marker live"
				aria-hidden="true"
				style="--position: {markerPosition(value)}%"></span>
			<span
				class="preset-slider-marker destination"
				class:inherited={displayPreview.inherited}
				aria-hidden="true"
				style="--position: {markerPosition(displayPreview.value)}%"></span>
		{/if}

		{#if label || showValue}
			<div class="slider-label">
				{label}
				{label && showValue ? ' : ' : ''}
				{showValue ? value.toFixed(3) : ''}
			</div>
		{/if}
	</div>
{/if}

<style>
	.slider {
		touch-action: none;
		min-width: 0;
		min-height: 0;
		display: block;
		flex: 1 1 auto;
		align-self: stretch;
		position: relative;
		height: 100%;
		width: 100%;
		user-select: none;
		border-radius: 0.5rem;
		overflow: hidden;
		background: var(--bg-color);
		border: none;
		transition: filter 0.2s;
	}

	.slider:hover {
		filter: brightness(120%);
	}
	.slider.vertical {
		cursor: ns-resize;
	}

	.slider.disabled,
	.slider.readonly {
		pointer-events: none;
	}

	.slider.disabled {
		filter: grayscale(60%);
	}

	.slider-label {
		position: absolute;
		width: 100%;
		text-align: center;
		top: 50%;
		left: 50%;
		transform: translate(-50%, -50%);
		font-size: 0.8rem;
		font-weight: bold;
		color: rgba(from var(--text-color) r g b / 70%);
		pointer-events: none;
	}

	.slider-foreground {
		position: absolute;
		padding: 0;
		margin: 0;
		left: var(--left);
		right: var(--right);
		top: 0;
		height: 100%;
		/* border-radius: 12px 0 0 12px; */
		background: var(--fg-color);
		/* width: calc(var(--value) * 100%); */
		pointer-events: none;
	}
	.preset-slider-marker {
		position: absolute;
		inset-block: 0;
		inset-inline-start: clamp(1px, var(--position), calc(100% - 1px));
		border-inline-start: 2px solid currentColor;
		pointer-events: none;
	}
	.preset-slider-marker.live {
		color: color-mix(in srgb, var(--gc-color-text) 55%, transparent);
	}
	.preset-slider-marker.destination {
		color: var(--gc-preset-preview-local, #65d6e1);
	}
	.preset-slider-marker.destination.inherited {
		color: var(--gc-preset-preview-inherited, #bd9cf2);
		border-inline-start-style: dashed;
	}
	.slider.vertical .preset-slider-marker {
		inset-inline: 0;
		inset-block-start: auto;
		inset-block-end: clamp(1px, var(--position), calc(100% - 1px));
		border-inline: 0;
		border-block-start: 2px solid currentColor;
	}
	.slider.vertical .preset-slider-marker.inherited {
		border-block-start-style: dashed;
	}

	.readonly .slider-foreground {
		background: var(--gc-color-readonly);
	}

	.slider-foreground.mid-zero {
		min-width: 1px;
	}

	.slider.vertical .slider-foreground {
		inset: var(--right) 0 var(--left);
		height: auto;
	}

	.slider.vertical .slider-foreground.mid-zero {
		min-height: 1px;
		min-width: 0;
	}

	.infinite-slider {
		touch-action: none;
		background: none;
		border: none;
		font-size: 0.6rem;
		cursor: ew-resize;
		color: rgb(from var(--gc-color-text) r g b / 50%);
		transition: color 0.2s;
	}

	.infinite-slider:hover {
		color: var(--gc-color-text);
	}

	.infinite-slider:hover,
	.infinite-slider.dragging {
		background-color: rgba(from var(--gc-color-slider-bg) r g b / 10%);
	}
</style>
