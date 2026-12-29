<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import type { PanelProps, PanelState } from '../../../dockview/panel-types';
	import {
		readPanelPersistedState,
		writePanelPersistedState
	} from '../../../dockview/panel-persistence';
	import { hasDesktopHost, openDesktopFileDialog } from '../../../host/desktop';
	import { beginExplorerFileDrag, endExplorerFileDrag } from '../../../host/file-drop';
	import { browseProjectFiles } from '../../../host/file-explorer';
	import type { FileExplorerCursor } from '../../../generated/file-explorer/FileExplorerCursor';
	import type { FileExplorerEntry } from '../../../generated/file-explorer/FileExplorerEntry';
	import type { FileExplorerPage } from '../../../generated/file-explorer/FileExplorerPage';
	import { projectFileState } from '../../../store/project-files.svelte';
	import { projectFolderParameter } from '../../../store/session/runtime-settings';
	import { sendSetParamIntent } from '../../../store/ui-intents';
	import { appState } from '../../../store/workbench.svelte';
	import IconButton from '../../common/IconButton.svelte';
	import { indexTreeRows, treeNavigationIntent } from '../outliner/tree-navigation';
	import FileExplorerEntryIcon from './FileExplorerEntryIcon.svelte';
	import FileExplorerThumbnail from './FileExplorerThumbnail.svelte';
	import folderIcon from '../../../style/icons/node/folder.svg';
	import gridIcon from '../../../style/icons/grid.svg';
	import arrowIcon from '../../../style/icons/arrow.svg';
	import refreshIcon from '../../../style/icons/reset.svg';

	type ExplorerView = 'tree' | 'thumbnails';
	let props: PanelProps & {
		fileSuffixes?: readonly string[];
		thumbnailSize?: number;
		thumbnailControls?: Snippet;
		thumbnailOverlay?: Snippet<[FileExplorerEntry, string]>;
		entryActions?: Snippet<[FileExplorerEntry]>;
	} = $props();
	const title = $derived(props.title ?? 'File Explorer');
	const persistedView = (params: PanelProps['params']): ExplorerView =>
		readPanelPersistedState<{ view?: ExplorerView }>(params)?.view === 'thumbnails'
			? 'thumbnails'
			: 'tree';
	let view = $state(untrack(() => persistedView(props.params)));
	export const setPanelState = (state: PanelState) => {
		view = persistedView(state.params);
	};
	const desktop = hasDesktopHost();
	const session = $derived(appState.session);
	const setting = $derived(session ? projectFolderParameter(session.graph) : null);
	const folder = $derived(
		setting?.data.kind === 'parameter' && setting.data.param.value.kind === 'file'
			? setting.data.param.value.value || null
			: null
	);
	let root = $state<string | null>(null);
	let rootPending = $state(false);
	let rootError = $state('');
	let picking = $state(false);
	let trail = $state<string[]>([]);
	let focused = $state<string | null>(null);
	let scroller: HTMLDivElement | undefined;
	let reload = $state(0);
	const pages = new SvelteMap<string, FileExplorerPage>();
	const expanded = new SvelteSet<string>();
	const pending = new SvelteSet<string>();
	const errors = new SvelteMap<string, string>();
	const current = $derived(trail.at(-1) ?? root);
	const visibleDirectory = $derived(view === 'tree' ? root : current);
	const breadcrumbs = $derived(root ? [root, ...trail] : []);
	const rows = $derived.by(() => {
		const entries: { nodeId: string; indent: number; expanded?: boolean }[] = [];
		function visit(path: string, indent: number) {
			for (const entry of pages.get(path)?.entries ?? []) {
				const open = entry.directory ? expanded.has(entry.path) : undefined;
				entries.push({ nodeId: entry.path, indent, expanded: open });
				if (open) visit(entry.path, indent + 1);
			}
		}
		if (root && view === 'tree') visit(root, 0);
		return entries;
	});
	const positions = $derived(indexTreeRows(rows));
	const active = $derived(focused && positions.has(focused) ? focused : rows[0]?.nodeId);
	let epoch = 0;

	$effect(() => {
		void reload;
		const project = projectFileState.currentPath;
		const override = folder;
		const suffixes = props.fileSuffixes;
		const generation = session?.projectGeneration;
		const request = ++epoch;
		untrack(() => {
			root = null;
			rootError = '';
			rootPending = desktop && generation != null && Boolean(project || override);
			pages.clear();
			expanded.clear();
			pending.clear();
			errors.clear();
			trail = [];
			focused = null;
			if (!rootPending) return;
			void browseProjectFiles(project, override, undefined, undefined, suffixes)
				.then((page) => {
					if (epoch !== request || !page) return;
					pages.set(page.directory, page);
					root = page.root;
				})
				.catch((error) => {
					if (epoch === request) rootError = String(error);
				})
				.finally(() => {
					if (epoch === request) rootPending = false;
				});
		});
		return () => {
			epoch++;
		};
	});

	async function list(directory: string, after?: FileExplorerCursor) {
		const base = root;
		if (!base || pending.has(directory)) return;
		const request = epoch;
		pending.add(directory);
		errors.delete(directory);
		try {
			const page = await browseProjectFiles(null, base, directory, after, props.fileSuffixes);
			if (epoch !== request || !page) return;
			const earlier = after ? (pages.get(directory)?.entries ?? []) : [];
			pages.set(directory, { ...page, entries: [...earlier, ...page.entries] });
		} catch (error) {
			if (epoch === request) errors.set(directory, String(error));
		} finally {
			if (epoch === request) pending.delete(directory);
		}
	}

	function expand(path: string) {
		setExpanded(path, !expanded.has(path));
	}

	function setExpanded(path: string, open: boolean) {
		if (open) {
			expanded.add(path);
			if (!pages.has(path)) void list(path);
		} else {
			expanded.delete(path);
		}
	}

	function navigate(event: KeyboardEvent, path: string) {
		if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
		if (!['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key))
			return;
		event.preventDefault();
		event.stopPropagation();
		const intent = treeNavigationIntent(rows, positions, path, event.key);
		if (intent?.kind === 'expand') setExpanded(intent.nodeId, intent.expanded);
		if (intent?.kind === 'focus') {
			scroller
				?.querySelector<HTMLElement>(`[data-explorer-row="${CSS.escape(intent.nodeId)}"]`)
				?.focus();
		}
	}

	function folderName(path: string) {
		return path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
	}

	function refresh() {
		if (visibleDirectory) void list(visibleDirectory);
		else reload++;
	}

	function enter(path: string) {
		trail = [...trail, path];
		if (!pages.has(path)) void list(path);
	}

	function toggleGrid() {
		view = view === 'tree' ? 'thumbnails' : 'tree';
		writePanelPersistedState(props.panelApi, { view });
	}

	function startDrag(event: DragEvent, entry: FileExplorerEntry) {
		const owner = session;
		const generation = owner?.projectGeneration;
		const request = epoch;
		beginExplorerFileDrag(
			event,
			entry.path,
			() => epoch === request && session === owner && owner?.projectGeneration === generation
		);
	}

	async function chooseFolder() {
		const owner = session;
		const field = setting;
		if (!owner || field?.data.kind !== 'parameter' || picking) return;
		const generation = owner.snapshotGeneration;
		picking = true;
		try {
			const value = await openDesktopFileDialog({
				directory: true,
				title: 'Choose the project folder'
			});
			if (
				value &&
				session === owner &&
				owner.snapshotGeneration === generation &&
				setting?.uuid === field.uuid
			)
				await sendSetParamIntent(
					field.node_id,
					{ kind: 'file', value },
					field.data.param.event_behaviour
				);
		} finally {
			picking = false;
		}
	}
</script>

{#snippet status(path: string, page: FileExplorerPage | undefined)}
	{#if errors.has(path)}
		<p class="hint" role="alert">{errors.get(path)}</p>
		<button type="button" class="more" onclick={() => void list(path, page?.next ?? undefined)}
			>Retry</button>
	{:else if pending.has(path)}
		<p class="hint" role="status">Reading folder…</p>
	{:else if page?.next}
		<button type="button" class="more" onclick={() => void list(path, page.next ?? undefined)}
			>Load more</button>
	{:else if page?.entries.length === 0}
		<p class="hint">Folder is empty.</p>
	{/if}
{/snippet}

{#snippet tree(path: string)}
	{@const page = pages.get(path)}
	<ul class="tree">
		{#each page?.entries ?? [] as entry (entry.path)}
			<li>
				<div class="tree-entry">
					<button
						type="button"
						class="row"
						class:draggable={!entry.directory}
						class:current-row={focused === entry.path}
						aria-expanded={entry.directory ? expanded.has(entry.path) : undefined}
						title={entry.path}
						tabindex={active === entry.path ? 0 : -1}
						draggable={!entry.directory}
						data-explorer-row={entry.path}
						data-explorer-file={entry.directory ? undefined : entry.path}
						onfocus={() => (focused = entry.path)}
						onclick={entry.directory ? () => expand(entry.path) : undefined}
						onkeydown={(event) => navigate(event, entry.path)}
						ondragstart={entry.directory ? undefined : (event) => startDrag(event, entry)}
						ondragend={endExplorerFileDrag}>
						<span class="disclosure" aria-hidden="true">
							{#if entry.directory}
								<img
									src={arrowIcon}
									alt=""
									draggable="false"
									class:open={expanded.has(entry.path)} />
							{/if}
						</span>
						<FileExplorerEntryIcon {entry} />
						<span class="name">{entry.name}</span>
					</button>
					{@render props.entryActions?.(entry)}
				</div>
				{#if entry.directory && expanded.has(entry.path)}{@render tree(entry.path)}{/if}
			</li>
		{/each}
	</ul>
	{@render status(path, page)}
{/snippet}

<section class="file-explorer" aria-label={title} data-panel-id={props.panelId}>
	<div class="toolbar" role="group" aria-label={`${title} controls`}>
		<IconButton
			icon={folderIcon}
			label="Choose project folder"
			disabled={!desktop || !setting || picking || session?.loading.visible}
			onclick={() => void chooseFolder()} />
		<IconButton
			icon={refreshIcon}
			label="Refresh folder"
			disabled={rootPending || (!rootError && (!visibleDirectory || pending.has(visibleDirectory)))}
			onclick={refresh} />
		{#if view === 'thumbnails'}
			<IconButton
				class="up"
				icon={arrowIcon}
				label="Up one folder"
				disabled={trail.length === 0}
				onclick={() => {
					trail = trail.slice(0, -1);
				}} />
		{/if}
		<IconButton
			icon={gridIcon}
			class="explorer-grid-toggle"
			label="Grid view"
			title={view === 'thumbnails' ? 'Switch to list view' : 'Switch to grid view'}
			aria-pressed={view === 'thumbnails'}
			onclick={toggleGrid} />
	</div>
	{#if view === 'thumbnails'}{@render props.thumbnailControls?.()}{/if}
	{#if visibleDirectory}
		<nav class="location" aria-label="Folder path">
			<img class="location-icon" src={folderIcon} alt="" draggable="false" />
			{#if view === 'thumbnails'}
				{#each breadcrumbs.slice(0, -1) as directory, index (directory)}
					<button
						type="button"
						class="crumb"
						title={directory}
						onclick={() => (trail = trail.slice(0, index))}>
						{folderName(directory)}
					</button>
					<img class="separator" src={arrowIcon} alt="" draggable="false" />
				{/each}
			{/if}
			<span
				class="name"
				aria-label="Current folder"
				aria-current="location"
				title={visibleDirectory}>
				{folderName(visibleDirectory)}
			</span>
		</nav>
	{/if}
	<div class="entries" bind:this={scroller}>
		{#if !desktop}
			<p class="hint">File Explorer is available in the desktop app.</p>
		{:else if rootPending}
			<p class="hint" role="status">Reading folder…</p>
		{:else if rootError}
			<p class="hint" role="alert">{rootError}</p>
		{:else if !root}
			<p class="hint">Save the project or choose a folder.</p>
		{:else if view === 'tree'}
			{@render tree(root)}
		{:else if current}
			{@const page = pages.get(current)}
			<ul
				class="tiles"
				class:fixed-thumbnail-size={props.thumbnailSize != null}
				style:--thumbnail-size={props.thumbnailSize == null
					? undefined
					: props.thumbnailSize + 'px'}>
				{#each page?.entries ?? [] as entry (entry.path)}
					<li>
						<button
							type="button"
							class="tile"
							class:draggable={!entry.directory}
							title={entry.path}
							draggable={!entry.directory}
							data-explorer-file={entry.directory ? undefined : entry.path}
							onclick={entry.directory ? () => enter(entry.path) : undefined}
							ondragstart={entry.directory ? undefined : (event) => startDrag(event, entry)}
							ondragend={endExplorerFileDrag}>
							<FileExplorerThumbnail {entry} {root} overlay={props.thumbnailOverlay} />
							<span class="name">{entry.name}</span>
						</button>
						{#if props.entryActions}
							<div class="tile-actions">{@render props.entryActions(entry)}</div>
						{/if}
					</li>
				{/each}
			</ul>
			{@render status(current, page)}
		{/if}
	</div>
</section>

<style>
	.file-explorer {
		display: flex;
		flex-direction: column;
		block-size: 100%;
		min-block-size: 0;
		min-inline-size: 0;
	}
	.toolbar {
		display: flex;
		align-items: center;
		gap: 0.2rem;
		padding: 0.3rem 0.45rem;
		border-block-end: 1px solid var(--gc-color-outliner-border);
	}
	.toolbar :global(.explorer-grid-toggle) {
		margin-inline-start: auto;
	}
	.toolbar :global(.explorer-grid-toggle[aria-pressed='true']) {
		background: var(--gc-control-hover-background, #ffffff18);
		box-shadow: inset 0 -2px var(--gc-color-selection);
	}
	.toolbar :global(.up img) {
		rotate: -90deg;
	}
	.location {
		display: flex;
		align-items: center;
		gap: 0.18rem;
		padding: 0.3rem 0.55rem;
		background: color-mix(in srgb, var(--gc-color-text) 4%, transparent);
		font-size: 0.75rem;
		min-block-size: 1.9rem;
	}
	.location-icon {
		flex: none;
		inline-size: 1rem;
		block-size: 1rem;
	}
	.separator {
		flex: none;
		inline-size: 0.65rem;
		opacity: 0.55;
	}
	.crumb,
	.name {
		min-inline-size: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.location .name {
		flex: 0 0 auto;
		max-inline-size: 100%;
		flex-shrink: 1;
	}
	.crumb {
		color: inherit;
		font: inherit;
		background: transparent;
		border: 0;
		border-radius: 0.25rem;
		padding: 0.1rem 0.2rem;
		cursor: pointer;
	}
	.entries {
		flex: 1;
		overflow: auto;
		padding: 0.25rem 0.4rem 0.4rem;
	}
	.tree,
	.tiles {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.tree .tree {
		margin-inline-start: 0.67rem;
		padding-inline-start: 0.44rem;
		border-inline-start: 1px solid var(--gc-color-outliner-border);
	}
	.tree-entry {
		display: flex;
		align-items: center;
	}
	.row,
	.tile,
	.more {
		color: inherit;
		border: 0;
		border-radius: 0.25rem;
		background: transparent;
		font: inherit;
	}
	.row {
		min-inline-size: 0;
		inline-size: 100%;
		display: flex;
		align-items: center;
		justify-content: flex-start;
		gap: 0.3rem;
		min-block-size: 1.5rem;
		padding: 0.1rem 0.35rem 0.1rem 0.18rem;
		text-align: start;
		font-size: 0.8rem;
		cursor: pointer;
	}
	.disclosure,
	.disclosure img {
		display: block;
		inline-size: 0.85rem;
		block-size: 0.85rem;
	}
	.disclosure {
		flex: none;
		opacity: 0.7;
	}
	.disclosure img.open {
		rotate: 90deg;
	}
	.tile,
	.more {
		cursor: pointer;
	}
	.row:hover,
	.tile:hover,
	.crumb:hover,
	.more:hover {
		background: var(--gc-control-hover-background, #ffffff18);
	}
	.row.current-row {
		background: color-mix(in srgb, var(--gc-color-selection) 18%, transparent);
	}
	.row:focus-visible,
	.tile:focus-visible,
	.crumb:focus-visible,
	.more:focus-visible {
		outline: 1px solid var(--gc-focus-color, var(--gc-color-focus));
		outline-offset: -1px;
	}
	.tiles {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(5.4rem, 100%), 1fr));
		gap: 0.3rem;
	}
	.tiles.fixed-thumbnail-size {
		grid-template-columns: repeat(auto-fill, min(100%, var(--thumbnail-size)));
	}
	.tiles > li {
		position: relative;
	}
	.tile-actions:not(:empty) {
		position: absolute;
		inset-block-start: 0.4rem;
		inset-inline-end: 0.4rem;
		display: flex;
		border-radius: 0.25rem;
		background: var(--gc-color-bg-panel, #24262c);
	}
	.tile {
		inline-size: 100%;
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 0.3rem;
		text-align: start;
		padding: 0.28rem;
		border-radius: 0.45rem;
		font-size: 0.75rem;
	}
	.draggable {
		cursor: grab;
		user-select: none;
	}
	.draggable:active {
		cursor: grabbing;
	}
	.hint,
	.more {
		margin: 0.3rem;
		font-size: 0.75rem;
		overflow-wrap: anywhere;
	}
</style>
