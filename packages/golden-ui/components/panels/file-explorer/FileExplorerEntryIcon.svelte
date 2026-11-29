<script lang="ts">
	import type { FileExplorerEntry } from '../../../generated/file-explorer/FileExplorerEntry';
	import fileIcon from '../../../style/icons/parameter/file.svg';
	import folderIcon from '../../../style/icons/node/folder.svg';
	import applicationIcon from '../../../style/icons/node/default.svg';
	import pageIcon from '../../../style/icons/node/dashboard.svg';
	import scriptIcon from '../../../style/icons/node/script.svg';
	import pictureIcon from '../../../style/icons/viewport/frame.svg';
	import videoIcon from '../../../style/icons/play.svg';

	const { entry }: { entry: FileExplorerEntry } = $props();
	const kinds = [
		{ suffix: /\.(png|jpe?g|webp|gif|bmp|svg|tiff?|avif)$/i, icon: pictureIcon, color: '#80b3ee' },
		{
			suffix: /\.(mp4|mov|mkv|m4v|webm|avi|mpe?g|ts|m2ts|wmv)$/i,
			icon: videoIcon,
			color: '#eea2b6'
		},
		{ suffix: /\.html?$/i, icon: pageIcon, color: '#76c9bc' },
		{ suffix: /\.(glsl|fs|frag|isf|shadertoy\.json|js|css)$/i, icon: scriptIcon, color: '#bdaaf4' },
		{ suffix: /\.exe$/i, icon: applicationIcon, color: '#93cf91' }
	];
	const style = $derived(
		entry.directory
			? { icon: folderIcon, color: '#e4bb74' }
			: (kinds.find(({ suffix }) => suffix.test(entry.name)) ?? {
					icon: fileIcon,
					color: 'var(--gc-color-text)'
				})
	);
</script>

<span
	class="entry-icon"
	aria-hidden="true"
	style:--entry-icon={`url("${style.icon}")`}
	style:--entry-color={style.color}></span>

<style>
	.entry-icon {
		display: block;
		inline-size: var(--gc-explorer-icon-size, 1.05rem);
		block-size: var(--gc-explorer-icon-size, 1.05rem);
		flex: none;
		background: var(--entry-color);
		mask: var(--entry-icon) center / contain no-repeat;
	}
</style>
