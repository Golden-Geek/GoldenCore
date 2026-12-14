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
		inherit,
		interpolates,
		select
	}: {
		member: string;
		node: UiNodeDto;
		inherited: boolean;
		inherit: boolean;
		interpolates: boolean;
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
	const fallback = $derived(interpolates ? 'interpolate' : 'start');
	const effective = $derived(parameter?.value.kind === 'enum' ? parameter.value.value : fallback);
	const current = $derived(
		inherit && inherited
			? 'automatic'
			: (!inherit && effective === 'automatic') || (!interpolates && effective === 'interpolate')
				? fallback
				: effective
	);
	const labels: Record<string, string> = {
		automatic: 'Inherit',
		interpolate: 'Interpolate',
		start: 'Set at Start',
		end: 'Set at End',
		percentage: 'Set at %',
		disabled: 'Disabled'
	};
	const title = $derived('Load Mode · ' + labels[current]);
	let open = $state(false);
	let trigger = $state<HTMLButtonElement | null>(null);
	const item = (id: string): ContextMenuItem => ({
		id,
		label: labels[id],
		icon: icons[id],
		disabled: id === current,
		action: () => select(id)
	});
	const items = $derived([
		...(inherit ? [item('automatic'), { separator: true }] : []),
		...(interpolates ? [item('interpolate')] : []),
		item('start'),
		item('end'),
		item('percentage'),
		{ separator: true },
		item('disabled')
	]);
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
