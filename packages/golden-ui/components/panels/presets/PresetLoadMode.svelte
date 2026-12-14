<script lang="ts">
	import ContextMenu from '../../common/ContextMenu.svelte';
	import type { ContextMenuItem } from '../../common/context-menu';
	import type { UiNodeDto } from '../../../types';
	import inheritIcon from '../../../style/icons/parameter/control/binding.svg';
	import interpolateIcon from '../../../style/icons/parameter/control/animation.svg';
	import startIcon from '../../../style/icons/play.svg';
	import endIcon from '../../../style/icons/preset/end.svg';
	import percentageIcon from '../../../style/icons/preset/percentage.svg';
	import disabledIcon from '../../../style/icons/preset/disabled.svg';

	let {
		member,
		node,
		inherited,
		select
	}: {
		member: string;
		node: UiNodeDto;
		inherited: boolean;
		select: (mode: string) => void | Promise<void>;
	} = $props();

	const icons: Record<string, string> = {
		automatic: inheritIcon,
		disabled: disabledIcon,
		start: startIcon,
		interpolate: interpolateIcon,
		end: endIcon,
		percentage: percentageIcon
	};
	const parameter = $derived(node.data.kind === 'parameter' ? node.data.param : null);
	const effective = $derived(
		parameter?.value.kind === 'enum' ? parameter.value.value : 'automatic'
	);
	const modes = $derived(parameter?.constraints.enum_options ?? []);
	const current = $derived(inherited ? 'automatic' : effective);
	const title = $derived(
		'Load Mode · ' + (modes.find((mode) => mode.variant_id === current)?.label ?? 'Inherit')
	);
	let open = $state(false);
	let trigger = $state<HTMLButtonElement | null>(null);
	const items = $derived(
		modes.map((mode): ContextMenuItem => ({
			id: mode.variant_id,
			label: mode.label,
			icon: icons[mode.variant_id],
			disabled: mode.variant_id === current,
			action: () => select(mode.variant_id)
		}))
	);
</script>

<button
	bind:this={trigger}
	type="button"
	class="load-mode"
	{title}
	aria-label={'Load Mode for ' + member}
	aria-haspopup="menu"
	aria-expanded={open}
	onclick={() => (open = !open)}>
	<img src={icons[current] ?? inheritIcon} alt="" />
</button>
<ContextMenu
	bind:open
	{items}
	anchor={{ kind: 'element', element: trigger, placement: 'bottom-end' }}
	insideElements={[trigger]}
	minWidthRem={8} />

<style>
	.load-mode {
		display: grid;
		place-items: center;
		inline-size: 1.35rem;
		block-size: 1.3rem;
		flex: none;
		padding: 0.15rem;
		border: 0;
		border-radius: 0.3rem;
		background: transparent;
	}
	.load-mode:hover,
	.load-mode[aria-expanded='true'] {
		background: var(--gc-color-panel);
	}
	img {
		inline-size: 0.9rem;
		block-size: 0.9rem;
	}
</style>
