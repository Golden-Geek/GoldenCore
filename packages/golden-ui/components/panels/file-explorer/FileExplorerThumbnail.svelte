<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { FileExplorerEntry } from '../../../generated/file-explorer/FileExplorerEntry';
	import { readProjectThumbnail } from '../../../host/file-explorer';
	import FileExplorerEntryIcon from './FileExplorerEntryIcon.svelte';

	const {
		entry,
		root,
		overlay
	}: { entry: FileExplorerEntry; root: string; overlay?: Snippet<[FileExplorerEntry, string]> } =
		$props();
	let target = $state<HTMLSpanElement>();
	let thumbnail = $state<string>();

	$effect(() => {
		const element = target;
		const path = entry.path;
		const directory = root;
		if (!element || entry.directory) return;
		let active = true;
		let objectUrl: string | undefined;
		const observer = new IntersectionObserver((changes) => {
			if (!changes.some((change) => change.isIntersecting)) return;
			observer.disconnect();
			void readProjectThumbnail(directory, path)
				.then((bytes) => {
					if (!active) return;
					objectUrl = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
					thumbnail = objectUrl;
				})
				.catch(() => {});
		});
		observer.observe(element);
		return () => {
			active = false;
			observer.disconnect();
			if (objectUrl) URL.revokeObjectURL(objectUrl);
			thumbnail = undefined;
		};
	});
</script>

<span class="thumbnail" bind:this={target} data-image-thumbnail={thumbnail ? '' : undefined}>
	{#if thumbnail}
		<img src={thumbnail} alt="" draggable="false" />
	{:else}
		<FileExplorerEntryIcon {entry} />
	{/if}
	{@render overlay?.(entry, root)}
</span>

<style>
	.thumbnail {
		position: relative;
		display: grid;
		place-items: center;
		aspect-ratio: 4 / 3;
		inline-size: 100%;
		overflow: hidden;
		border-radius: 0.35rem;
		background: color-mix(in srgb, var(--gc-color-text) 5%, var(--gc-color-background));
		--gc-explorer-icon-size: 2.15rem;
	}
	img {
		display: block;
		inline-size: 100%;
		block-size: 100%;
		min-block-size: 0;
		object-fit: contain;
		pointer-events: none;
	}
</style>
