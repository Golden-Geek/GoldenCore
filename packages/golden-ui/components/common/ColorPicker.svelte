<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { type Color, ColorUtil } from './Color.svelte';
	import IconButton from './IconButton.svelte';
	import { clampNumber, computePointAnchoredMenuPlacement, remToPx } from './floating-panel';
	import pipetteIcon from '../../style/icons/parameter/pipette.svg';

	type EyeDropperConstructor = new () => {
		open(options: { signal: AbortSignal }): Promise<{ sRGBHex: string }>;
	};
	const EyeDropper =
		typeof window === 'undefined'
			? undefined
			: (window as Window & { EyeDropper?: EyeDropperConstructor }).EyeDropper;

	let {
		color = $bindable(),
		presetPreview = undefined as
			{ color: [number, number, number, number]; inherited: boolean; label: string } | undefined,
		onchange = undefined,
		onStartEdit = undefined,
		onEndEdit = undefined,
		previewIsSwitch = false,
		forceExpanded = false,
		showHex = true,
		showRgbaFields = true,
		layoutMode = 'default',
		screenPickTarget = null as object | null
	} = $props();

	const inputId = $props.id();
	let pickerOpen = $state(false);
	let switcher = $state<HTMLButtonElement>();
	let popup = $state<HTMLDivElement>();
	let pickerAnimation: Animation | undefined;
	let closing = false;
	let previewOnly = $derived(!forceExpanded && !pickerOpen);
	let screenPick = $state.raw<{ target: object; controller: AbortController } | null>(null);

	$effect(() => {
		const panel = popup;
		const anchor = switcher;
		if (!panel || !anchor) return;
		const position = () => positionPicker(panel, anchor);
		const onOutsidePointer = (event: PointerEvent) => {
			const path = event.composedPath();
			if (!path.includes(panel) && !path.includes(anchor)) dismissPicker();
		};
		const onEscape = (event: KeyboardEvent) => {
			if (event.key !== 'Escape' || closing || screenPick) return;
			event.preventDefault();
			event.stopPropagation();
			dismissPicker(true);
		};
		panel.showPopover();
		position();
		panel.querySelector('button')?.focus({ preventScroll: true });
		animatePicker(panel, true);

		const sizes = new ResizeObserver(position);
		sizes.observe(panel);
		window.addEventListener('resize', position);
		window.addEventListener('scroll', position, true);
		window.addEventListener('pointerdown', onOutsidePointer, true);
		window.addEventListener('keydown', onEscape, true);
		return () => {
			pickerAnimation?.cancel();
			closing = false;
			sizes.disconnect();
			window.removeEventListener('resize', position);
			window.removeEventListener('scroll', position, true);
			window.removeEventListener('pointerdown', onOutsidePointer, true);
			window.removeEventListener('keydown', onEscape, true);
		};
	});

	$effect(() => {
		if (!previewIsSwitch && popup) untrack(dismissPicker);
	});

	$effect(() => {
		if (screenPick && (previewOnly || screenPick.target !== screenPickTarget)) {
			screenPick.controller.abort();
		}
	});
	onDestroy(() => screenPick?.controller.abort());

	// --- State ---
	// Interaction Mode: 0 = Sat/Val (Standard), 1 = Hue/Val, 2 = Hue/Sat
	let mode = $state(0);
	let showInputs = $state(true);
	let dragging = $state(false);
	let dragTarget = $state(null as 'area' | 'slider' | 'alpha' | null);
	let dragAreaX = $state(0);
	let dragAreaY = $state(0);
	let dragSliderVal = $state(0);

	// --- Derived State for UI (single source of truth: `color`) ---
	let current = $derived(ColorUtil.fromAny(color));
	let hsv = $derived(ColorUtil.toHSV(current));

	// In HSV, hue is undefined when the color is achromatic (black/grey/white).
	// `ColorUtil.toHSV()` returns h=0 in those cases, which makes the cursor/slider jump.
	// Preserve the last meaningful hue (and preserve saturation while value is ~0) so the UI stays stable.
	const HSV_EPS = 0.0001;
	let lastHue = $state(0);
	let lastSat = $state(0);

	let rawHue = $derived(hue01(hsv.h));
	let rawS = $derived(clamp01(hsv.s));
	let rawV = $derived(clamp01(hsv.v));

	let h = $derived(rawS > HSV_EPS && rawV > HSV_EPS ? rawHue : lastHue);
	let s = $derived(rawS);
	let v = $derived(rawV);
	let a = $derived(clamp01(current.a));
	let solid = $derived({ ...current, a: 1 } as Color);
	let hex = $derived(ColorUtil.toHex(solid, false));
	let hexInput = $derived(hex.startsWith('#') ? hex.slice(1) : hex);

	// DOM Elements for bounding rect calculations
	let areaRef = $state(null as HTMLDivElement | null);
	let sliderRef = $state(null as HTMLDivElement | null);
	let alphaRef = $state(null as HTMLDivElement | null);

	function clamp01(n: number): number {
		return Math.max(0, Math.min(1, n));
	}

	function hue01(n: number): number {
		const x = n % 1;
		return x < 0 ? x + 1 : x;
	}

	function colorsCloseEnough(left: Color, right: Color, eps = 0.001): boolean {
		return (
			Math.abs(left.r - right.r) <= eps &&
			Math.abs(left.g - right.g) <= eps &&
			Math.abs(left.b - right.b) <= eps &&
			Math.abs(left.a - right.a) <= eps
		);
	}

	function normalizeColor(c: Color): Color {
		return {
			r: Number(clamp01(c.r).toFixed(4)),
			g: Number(clamp01(c.g).toFixed(4)),
			b: Number(clamp01(c.b).toFixed(4)),
			a: Number(clamp01(c.a).toFixed(4))
		};
	}

	function setColor(next: Color, singleEdit = false): void {
		if (closing) return;
		const prev = ColorUtil.fromAny(color);
		const normalized = normalizeColor(next);
		if (next.a === prev.a) normalized.a = prev.a;
		if (colorsCloseEnough(prev, normalized)) {
			return;
		}

		const nextHSV = ColorUtil.toHSV(normalized);
		const nextHue = hue01(nextHSV.h);
		const nextS = clamp01(nextHSV.s);
		const nextV = clamp01(nextHSV.v);
		if (nextS > HSV_EPS && nextV > HSV_EPS) lastHue = nextHue;
		if (nextV > HSV_EPS) lastSat = nextS;

		if (singleEdit) notifyStartEdit();
		try {
			if (onchange === undefined) color = normalized;
			else onchange?.(normalized);
		} finally {
			if (singleEdit) notifyEndEdit();
		}
	}

	function notifyStartEdit(): void {
		onStartEdit && onStartEdit();
	}

	function notifyEndEdit(): void {
		onEndEdit && onEndEdit();
	}

	function finishDrag(): void {
		if (dragTarget === null) return;
		dragging = false;
		dragTarget = null;
		notifyEndEdit();
	}

	function positionPicker(panel: HTMLElement, anchor: HTMLButtonElement): void {
		const { clientWidth: width, clientHeight: height } = document.documentElement;
		const rect = anchor.getBoundingClientRect();
		const gap = remToPx(0.375);
		const marginRem = 0.5;
		const margin = remToPx(marginRem);
		const menuWidth = panel.offsetWidth;
		const menuHeight = panel.offsetHeight;
		const below = height - margin - rect.bottom - gap;
		const above = rect.top - gap - margin;
		const openBelow = menuHeight <= below || below >= above;
		const { left, top } = computePointAnchoredMenuPlacement({
			bounds: { left: 0, top: 0, right: width, bottom: height, width, height },
			anchorX: rect.left,
			anchorY: openBelow ? rect.bottom + gap : rect.top - gap - menuHeight,
			menuWidth,
			menuHeight,
			marginRem
		});
		const originX = clampNumber(rect.left + rect.width / 2 - left, 0, menuWidth);
		const originY = clampNumber(rect.top + rect.height / 2 - top, 0, menuHeight);
		panel.style.left = `${left}px`;
		panel.style.top = `${top}px`;
		panel.style.transformOrigin = `${originX}px ${originY}px`;
	}

	function animatePicker(panel: HTMLElement, opening: boolean): Animation | undefined {
		const computed = getComputedStyle(panel);
		const from = opening
			? { opacity: '0', transform: 'scale(0.96)' }
			: { opacity: computed.opacity, transform: computed.transform };
		pickerAnimation?.cancel();
		if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
		pickerAnimation = panel.animate(
			[
				from,
				opening ? { opacity: 1, transform: 'none' } : { opacity: 0, transform: 'scale(0.96)' }
			],
			{ duration: opening ? 150 : 110, easing: opening ? 'ease-out' : 'ease-in', fill: 'both' }
		);
		return pickerAnimation;
	}

	function dismissPicker(restoreFocus = false): void {
		const panel = popup;
		if (!panel || closing) return;
		closing = true;
		screenPick?.controller.abort();
		finishDrag();
		const focused = document.activeElement;
		if (restoreFocus) switcher?.focus({ preventScroll: true });
		else if (focused instanceof HTMLElement && panel.contains(focused)) focused.blur();
		panel.inert = true;
		const hide = () => {
			panel.hidePopover();
			pickerOpen = false;
		};
		const animation = animatePicker(panel, false);
		if (animation) void animation.finished.then(hide, () => {});
		else hide();
	}

	async function pickScreenColor(): Promise<void> {
		const target = screenPickTarget;
		if (!EyeDropper || !target || previewOnly || screenPick || closing) return;
		const controller = new AbortController();
		screenPick = { target, controller };
		let hex: string;
		try {
			({ sRGBHex: hex } = await new EyeDropper().open({ signal: controller.signal }));
		} catch (error) {
			if (
				!controller.signal.aborted &&
				!(error instanceof DOMException && error.name === 'AbortError')
			) {
				console.warn('Could not pick a screen color', error);
			}
			return;
		} finally {
			screenPick = null;
		}
		if (controller.signal.aborted || previewOnly || screenPickTarget !== target) return;
		setColor({ ...ColorUtil.fromHex(hex), a: current.a }, true);
	}

	// Dynamic Styles for the 2D Area
	let areaBackground = $derived.by(() => {
		if (mode === 0) return `hsl(${h * 360}, 100%, 50%)`; // Background is Hue
		if (mode === 1) return `hsl(0, ${s * 100}%, 50%)`; // Background is Saturation (Red base)
		if (mode === 2)
			return `rgb(${Math.round(v * 255)},${Math.round(v * 255)},${Math.round(v * 255)})`; // Background is Value (Grey)
	});

	let areaOverlay1 = $derived.by(() => {
		if (mode === 0) return `linear-gradient(to right, #fff, transparent)`; // Saturation (Left->Right)
		if (mode === 1)
			return `linear-gradient(to right, #f00 0%, #ff0 17%, #0f0 33%, #0ff 50%, #00f 67%, #f0f 83%, #f00 100%)`; // Hue
		if (mode === 2)
			return `linear-gradient(to right, #f00 0%, #ff0 17%, #0f0 33%, #0ff 50%, #00f 67%, #f0f 83%, #f00 100%)`; // Hue
	});

	let areaOverlay2 = $derived.by(() => {
		if (mode === 0) return `linear-gradient(to top, #000, transparent)`; // Value (Bottom->Top)
		if (mode === 1) return `linear-gradient(to top, #000, transparent)`; // Value
		if (mode === 2) return `linear-gradient(to top, transparent, #808080)`; // Saturation (Top=Grey/LowSat, Bottom=Color)?
		// Actually for Mode 2 (Hue/Sat), Y usually maps Saturation.
		// Let's do: Top (Sat 1), Bottom (Sat 0) for intuitive "down is washed out" or vice versa.
		// Standard is usually Bottom=Black? No, in HS mode, Value is the slider.
		return `linear-gradient(to top, rgba(128,128,128,1), transparent)`;
	});

	// Slider Backgrounds
	let sliderBackground = $derived.by(() => {
		if (mode === 0)
			return `linear-gradient(to right, #f00 0%, #ff0 17%, #0f0 33%, #0ff 50%, #00f 67%, #f0f 83%, #f00 100%)`; // Hue
		if (mode === 1) return `linear-gradient(to right, #fff, #f00)`; // Saturation (approx visual)
		if (mode === 2) return `linear-gradient(to right, #000, #fff)`; // Value
	});

	// --- Logic ---

	// Position calculations based on Mode
	let cursorX = $derived.by(() => {
		if (dragTarget === 'area') return dragAreaX * 100;
		if (mode === 0) return (rawV <= HSV_EPS ? lastSat : s) * 100;
		if (mode === 1) return h * 100;
		if (mode === 2) return h * 100;
		return 0;
	});

	let cursorY = $derived.by(() => {
		if (dragTarget === 'area') return dragAreaY * 100;
		if (mode === 0) return (1 - v) * 100;
		if (mode === 1) return (1 - v) * 100;
		if (mode === 2) return (rawV <= HSV_EPS ? lastSat : s) * 100;
		return 0;
	});

	let sliderPos = $derived.by(() => {
		if (dragTarget === 'slider') return dragSliderVal * 100;
		if (mode === 0) return h * 100;
		if (mode === 1) return s * 100;
		if (mode === 2) return v * 100;
		return 0;
	});

	// --- Input Handlers ---

	function handleArea(e: PointerEvent, isDown = false) {
		if (!isDown && e.buttons !== 1) return;
		const rect = areaRef!.getBoundingClientRect();
		const x = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
		const y = Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height));

		dragAreaX = x;
		dragAreaY = y;

		if (mode === 0) {
			setColor(ColorUtil.fromHSV(h, x, 1 - y, a));
		} else if (mode === 1) {
			lastHue = x;
			setColor(ColorUtil.fromHSV(x, s, 1 - y, a));
		} else if (mode === 2) {
			lastHue = x;
			lastSat = y;
			setColor(ColorUtil.fromHSV(x, y, v, a));
		}
	}

	function handleSlider(e: PointerEvent, isDown = false) {
		if (!isDown && e.buttons !== 1) return;
		const rect = sliderRef!.getBoundingClientRect();
		const val = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));

		dragSliderVal = val;

		if (mode === 0) {
			lastHue = val;
			setColor(ColorUtil.fromHSV(val, s, v, a));
		} else if (mode === 1) setColor(ColorUtil.fromHSV(h, val, v, a));
		else if (mode === 2) setColor(ColorUtil.fromHSV(h, s, val, a));
	}

	function handleAlpha(e: PointerEvent, isDown = false) {
		if (!isDown && e.buttons !== 1) return;
		const rect = alphaRef!.getBoundingClientRect();
		const nextA = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
		setColor(ColorUtil.fromHSV(h, s, v, nextA));
	}

	function handleHexInput(e: Event) {
		const val = (e.target as HTMLInputElement).value.replace('#', '').trim();
		if (!(val.length === 6 || val.length === 8)) return;

		const next = ColorUtil.fromHex(val);
		if (val.length === 6) next.a = a;
		setColor(next);
	}

	function updateSingleRGB(channel: 'r' | 'g' | 'b', val: number): void {
		const base = current;
		setColor({
			r: channel === 'r' ? clamp01(val) : base.r,
			g: channel === 'g' ? clamp01(val) : base.g,
			b: channel === 'b' ? clamp01(val) : base.b,
			a: base.a
		});
	}
</script>

{#snippet swatch(preview = false)}
	{@const destination = preview ? presetPreview : undefined}
	{@const shown = destination ? ColorUtil.fromAny(destination.color) : current}
	{@const checkerColor = `rgba(220,220,220, ${1 - shown.a})`}
	<span
		class="cp-swatch"
		class:preset-preview={!!destination}
		class:inherited-preview={destination?.inherited}
		title={destination?.label}
		style:--color={ColorUtil.toCSSRGBA(shown)}
		style:--checker-color={checkerColor}></span>
{/snippet}

{#snippet picker(inWidget: boolean)}
	<div class="cp-container expanded" class:widget-layout={inWidget}>
		<div class="cp-header">
			<div class="cp-modes">
				<button
					type="button"
					class:active={mode === 0}
					onclick={() => (mode = 0)}
					title="Saturation-Brightness">SB</button>
				<button
					type="button"
					class:active={mode === 1}
					onclick={() => (mode = 1)}
					title="Hue-Brightness">HB</button>
				<button
					type="button"
					class:active={mode === 2}
					onclick={() => (mode = 2)}
					title="Hue-Saturation">HS</button>
			</div>
			<div class="cp-preview-actions">
				{#if EyeDropper && screenPickTarget}
					<IconButton
						icon={pipetteIcon}
						label="Pick screen color"
						title="Pick screen color (pipette)"
						disabled={screenPick !== null}
						onclick={pickScreenColor} />
				{/if}
				{@render swatch(inWidget)}
				{#if !forceExpanded}
					<button type="button" class="cp-toggle-btn" onclick={() => dismissPicker(true)}
						>Done</button>
				{/if}
			</div>
		</div>

		<div class="color-picker-content">
			<div
				bind:this={areaRef}
				class="cp-area {dragging ? 'dragging' : ''}"
				style="background-color: {areaBackground};"
				onpointerdown={(e: PointerEvent) => {
					(e.target as HTMLElement).setPointerCapture(e.pointerId);
					dragTarget = 'area';
					notifyStartEdit();
					handleArea(e, true);
					dragging = true;
				}}
				onpointermove={(e: PointerEvent) => handleArea(e)}
				onlostpointercapture={finishDrag}
				role="application">
				<div class="cp-overlay" style="background: {areaOverlay1}"></div>
				<div class="cp-overlay" style="background: {areaOverlay2}"></div>
				<div
					class="cp-cursor"
					style="left: {cursorX}%; top: {cursorY}%; background-color: {cursorY > 50 && mode === 0
						? 'white'
						: 'transparent'}; border-color: {cursorY > 50 && mode === 0 ? 'black' : 'white'};">
				</div>
			</div>

			<div class="cp-controls">
				<div
					bind:this={sliderRef}
					class="cp-slider-track"
					style="background: {sliderBackground}"
					onpointerdown={(e: PointerEvent) => {
						(e.target as HTMLElement).setPointerCapture(e.pointerId);
						dragTarget = 'slider';
						notifyStartEdit();
						handleSlider(e, true);
					}}
					onpointermove={(e) => handleSlider(e)}
					onlostpointercapture={finishDrag}
					role="slider"
					aria-valuenow={mode === 0 ? h : mode === 1 ? s : v}
					tabindex="0">
					<div class="cp-thumb" style="left: {sliderPos}%"></div>
				</div>

				<div
					bind:this={alphaRef}
					class="cp-slider-track alpha-track"
					onpointerdown={(e: PointerEvent) => {
						(e.target as HTMLElement).setPointerCapture(e.pointerId);
						dragTarget = 'alpha';
						notifyStartEdit();
						handleAlpha(e, true);
					}}
					onpointermove={(e: PointerEvent) => handleAlpha(e)}
					onlostpointercapture={finishDrag}
					role="slider"
					aria-valuenow={a}
					tabindex="0">
					<div
						class="cp-track-bg"
						style="background: linear-gradient(to right, transparent, {hex})">
					</div>
					<div class="cp-thumb" style="left: {a * 100}%"></div>
				</div>
			</div>

			<div class="cp-inputs">
				{#if showHex || showRgbaFields}
					<div class="cp-hex-row">
						{#if showHex}
							<span class="cp-label">#</span>
							<input
								aria-label="Hex color"
								type="text"
								value={hexInput}
								oninput={handleHexInput}
								onfocus={notifyStartEdit}
								onblur={notifyEndEdit}
								class="cp-input-hex" />
						{/if}
						{#if showRgbaFields}
							<button
								type="button"
								class="cp-toggle-btn"
								onclick={() => (showInputs = !showInputs)}>
								{showInputs ? 'Hide' : 'Edit'}
							</button>
						{/if}
					</div>
				{/if}

				{#if showInputs && showRgbaFields}
					<div class="cp-rgba-grid">
						<div class="cp-field">
							<label for={`${inputId}-r`}>R</label>
							<input
								id={`${inputId}-r`}
								onfocus={notifyStartEdit}
								onblur={notifyEndEdit}
								type="number"
								step="0.01"
								min="0"
								max="1"
								value={Number(solid.r.toFixed(2))}
								oninput={(e) => updateSingleRGB('r', +(e.target as HTMLInputElement).value)} />
						</div>
						<div class="cp-field">
							<label for={`${inputId}-g`}>G</label>
							<input
								id={`${inputId}-g`}
								onfocus={notifyStartEdit}
								onblur={notifyEndEdit}
								type="number"
								step="0.01"
								min="0"
								max="1"
								value={Number(solid.g.toFixed(2))}
								oninput={(e) => updateSingleRGB('g', +(e.target as HTMLInputElement).value)} />
						</div>
						<div class="cp-field">
							<label for={`${inputId}-b`}>B</label>
							<input
								id={`${inputId}-b`}
								onfocus={notifyStartEdit}
								onblur={notifyEndEdit}
								type="number"
								step="0.01"
								min="0"
								max="1"
								value={Number(solid.b.toFixed(2))}
								oninput={(e) => updateSingleRGB('b', +(e.target as HTMLInputElement).value)} />
						</div>
						<div class="cp-field">
							<label for={`${inputId}-a`}>A</label>
							<input
								id={`${inputId}-a`}
								onfocus={notifyStartEdit}
								onblur={notifyEndEdit}
								type="number"
								step="0.01"
								min="0"
								max="1"
								value={Number(a.toFixed(2))}
								oninput={(e) => {
									const nextA = +(e.target as HTMLInputElement).value;
									setColor({ ...current, a: clamp01(nextA) });
								}} />
						</div>
					</div>
				{/if}
			</div>
		</div>
	</div>
{/snippet}

{#if forceExpanded}
	{@render picker(layoutMode === 'widget')}
{:else}
	<div class="cp-container" class:widget-layout={layoutMode === 'widget'}>
		<button
			bind:this={switcher}
			type="button"
			class="cp-preview"
			aria-label="Open color picker"
			aria-haspopup="dialog"
			aria-expanded={pickerOpen}
			disabled={!previewIsSwitch}
			onclick={() => {
				if (pickerOpen) dismissPicker(true);
				else pickerOpen = true;
			}}>
			{@render swatch(!pickerOpen)}
		</button>
	</div>
	{#if pickerOpen}
		<div
			bind:this={popup}
			class="cp-dialog"
			role="dialog"
			aria-label="Color picker"
			popover="manual"
			tabindex="-1"
			onpointerdown={(event) => event.stopPropagation()}
			oncontextmenu={(event) => {
				event.preventDefault();
				event.stopPropagation();
			}}
			onkeydown={(event) => {
				if (event.key === 'Enter' && event.target instanceof HTMLInputElement)
					event.preventDefault();
			}}>
			{@render picker(false)}
		</div>
	{/if}
{/if}

<style>
	.cp-dialog {
		position: fixed;
		inset: auto;
		margin: 0;
		box-sizing: border-box;
		inline-size: min(18rem, calc(100vw - 1rem));
		max-block-size: calc(100dvh - 1rem);
		padding: 0;
		border: 0;
		border-radius: 0.75rem;
		background: transparent;
		overflow: auto;
		overscroll-behavior: contain;
	}

	.cp-dialog::backdrop {
		background: transparent;
		pointer-events: none;
	}

	.cp-container {
		border-radius: 0.75rem;
		color: #e4e4e7; /* Zinc 200 */
		user-select: none;
		box-sizing: border-box;
		padding: 0;
		transition:
			padding 0.2s,
			background-color 0.2s,
			width 0.2s;
	}

	.cp-container.expanded {
		border: 0.0625rem solid #27272a;
		background-color: #18181b;
		padding: 0.3rem 0.7rem;
	}

	.cp-container.widget-layout {
		display: flex;
		flex-direction: column;
		inline-size: 100%;
		block-size: 100%;
		min-inline-size: 0;
		min-block-size: 0;
	}

	.color-picker-content {
		display: flex;
		flex-direction: column;
		flex: 1 1 auto;
		min-inline-size: 0;
		min-block-size: 0;
	}

	.cp-container.widget-layout.expanded {
		overflow: hidden;
	}

	/* Header */
	.cp-header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		transition: margin-bottom 0.2s;
	}

	.cp-container.expanded .cp-header {
		margin-bottom: 0.5rem;
	}

	.cp-modes {
		display: flex;
		gap: 0.125rem;
		background: #27272a;
		padding: 0.125rem;
		border-radius: 0.375rem;
	}

	.cp-modes button {
		background: transparent;
		border: none;
		color: #a1a1aa;
		font-size: 0.625rem;
		font-weight: 700;
		padding: 0.25rem 0.5rem;
		cursor: pointer;
		border-radius: 0.25rem;
		transition: all 0.2s;
	}

	.cp-modes button.active {
		background: #3f3f46;
		color: white;
	}

	.cp-preview-actions {
		display: flex;
		align-items: center;
		gap: 0.25rem;
	}

	.cp-preview {
		display: block;
		align-self: start;
		padding: 0;
		border: 0;
		border-radius: 50%;
		background: transparent;
		cursor: pointer;
	}

	.cp-preview:disabled {
		opacity: 1;
		cursor: default;
	}

	.cp-swatch {
		display: block;
		flex: none;
		box-sizing: border-box;
		width: 1.5rem;
		height: 1.5rem;
		border-radius: 50%;
		border: 0.125rem solid #3f3f46;
		box-shadow: inset 0 0 0 0.0625rem rgba(0, 0, 0, 0.2);
		background-color: var(--color);
		background-image:
			linear-gradient(45deg, var(--checker-color) 25%, transparent 25%),
			linear-gradient(-45deg, var(--checker-color) 25%, transparent 25%),
			linear-gradient(45deg, transparent 75%, var(--checker-color) 75%),
			linear-gradient(-45deg, transparent 75%, var(--checker-color) 75%);
		background-size: 0.5rem 0.5rem;
		background-position:
			0 0,
			0 0.25rem,
			0.25rem -0.25rem,
			-0.25rem 0;
	}
	.cp-swatch.preset-preview {
		border-color: var(--gc-preset-preview-local, #65d6e1);
	}
	.cp-swatch.inherited-preview {
		border-color: var(--gc-preset-preview-inherited, #bd9cf2);
		border-style: dashed;
	}

	/* 2D Area */
	.cp-area {
		width: 100%;
		height: 10rem;
		border-radius: 0.5rem;
		position: relative;
		overflow: hidden;
		cursor: crosshair;
		margin-bottom: 0.75rem;
		touch-action: none;
	}

	.cp-container.widget-layout .cp-area {
		flex: 1 1 auto;
		min-block-size: 8rem;
		margin-bottom: 0.5rem;
	}

	.cp-area.dragging {
		cursor: none;
	}

	.cp-overlay {
		position: absolute;
		top: 0;
		left: 0;
		right: 0;
		bottom: 0;
		pointer-events: none;
	}

	.cp-cursor {
		width: 0.75rem;
		height: 0.75rem;
		border: 0.125rem solid white;
		border-radius: 50%;
		position: absolute;
		transform: translate(-50%, -50%);
		box-shadow: 0 0.0625rem 0.1875rem rgba(0, 0, 0, 0.3);
		pointer-events: none;
	}

	/* Sliders */
	.cp-controls {
		display: flex;
		flex-direction: column;
		gap: 0.625rem;
		margin-bottom: 0.75rem;
	}

	.cp-container.widget-layout .cp-controls {
		flex: 0 0 auto;
		margin-bottom: 0.5rem;
	}

	.cp-slider-track {
		height: 0.75rem;
		border-radius: 0.375rem;
		position: relative;
		cursor: pointer;
		touch-action: none;
	}

	.alpha-track {
		background-image:
			linear-gradient(45deg, #27272a 25%, transparent 25%),
			linear-gradient(-45deg, #27272a 25%, transparent 25%),
			linear-gradient(45deg, transparent 75%, #27272a 75%),
			linear-gradient(-45deg, transparent 75%, #27272a 75%);
		background-size: 0.5rem 0.5rem;
	}

	.cp-track-bg {
		position: absolute;
		top: 0;
		left: 0;
		right: 0;
		bottom: 0;
		border-radius: 0.375rem;
	}

	.cp-thumb {
		width: 0.875rem;
		height: 0.875rem;
		background: white;
		border-radius: 50%;
		position: absolute;
		top: 50%;
		transform: translate(-50%, -50%);
		box-shadow: 0 0.0625rem 0.125rem rgba(0, 0, 0, 0.4);
		pointer-events: none;
	}

	/* Inputs */
	.cp-inputs {
		background: #27272a;
		border-radius: 0.5rem;
		box-sizing: border-box;
		padding: 0.5rem;
	}

	.cp-hex-row {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}

	.cp-label {
		color: #71717a;
		font-size: 0.75rem;
		font-weight: bold;
	}

	.cp-input-hex {
		background: transparent;
		border: none;
		color: #fff;
		font-family: monospace;
		font-size: 0.8125rem;
		width: 100%;
		outline: none;
		text-transform: uppercase;
	}

	.cp-toggle-btn {
		background: #3f3f46;
		border: none;
		color: #d4d4d8;
		font-size: 0.625rem;
		padding: 0.125rem 0.375rem;
		border-radius: 0.25rem;
		cursor: pointer;
	}

	.cp-rgba-grid {
		display: grid;
		grid-template-columns: 1fr 1fr 1fr 1fr;
		gap: 0.375rem;
		margin-top: 0.5rem;
		border-top: 0.0625rem solid #3f3f46;
		padding-top: 0.5rem;
	}

	.cp-field {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.125rem;
	}

	.cp-field label {
		font-size: 0.5625rem;
		color: #71717a;
		font-weight: 700;
	}

	.cp-field input {
		width: 100%;
		background: #18181b;
		border: 0.0625rem solid #3f3f46;
		border-radius: 0.25rem;
		color: #e4e4e7;
		font-size: 0.6875rem;
		text-align: center;
		padding: 2px 0;
		outline: none;
	}

	.cp-field input:focus {
		border-color: #52525b;
	}

	/* Remove arrows from number input */
	input::-webkit-outer-spin-button,
	input::-webkit-inner-spin-button {
		-webkit-appearance: none;
		margin: 0;
	}
</style>
