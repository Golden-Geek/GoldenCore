<script lang="ts">
	import { executeCommand, getCommandLabel, type CommandId } from '../../store/commands.svelte';
	import ContextMenu from '../common/ContextMenu.svelte';
	import type { ContextMenuAnchor, ContextMenuItem } from '../common/context-menu';
	import {
		browserProjectDirectoryLabel,
		openRecentProjectFile,
		projectFileDisplayName,
		projectFileState,
		uploadProjectFileAndLoad
	} from '../../store/project-files.svelte';
	import { hasDesktopHost, hasExtensionLibrary } from '../../host/desktop';
	import ExtensionLibrary from './ExtensionLibrary.svelte';
	import {
		isProjectFileFormatReady,
		projectFileExtensionLabel,
		projectFileUploadAccept
	} from '../../store/project-file-format.svelte';

	const {
		hasProjectSettings = false,
		checkUpdates
	}: { hasProjectSettings?: boolean; checkUpdates?: () => void } = $props();
	let menuOpen = $state(false);
	let extensionsOpen = $state(false);
	let triggerElement: HTMLButtonElement | null = $state(null);
	let uploadInputElement: HTMLInputElement | null = $state(null);

	const hasDesktopDialogs = hasDesktopHost();

	const dispatchCommand = async (commandId: CommandId): Promise<void> => {
		await executeCommand(commandId, { source: 'menu' });
	};

	const openBrowserUploadPicker = (): void => {
		if (projectFileState.busy || !isProjectFileFormatReady()) {
			return;
		}
		uploadInputElement?.click();
	};

	const handleBrowserUploadChange = async (event: Event): Promise<void> => {
		const input = event.currentTarget;
		if (!(input instanceof HTMLInputElement)) {
			return;
		}

		const file = input.files?.[0] ?? null;
		input.value = '';
		if (!file) {
			return;
		}

		await uploadProjectFileAndLoad(file);
	};

	const commandMenuItem = (
		commandId: CommandId,
		disabled: boolean,
		overrideLabel?: string
	): ContextMenuItem => ({
		label: overrideLabel ?? getCommandLabel(commandId),
		commandId,
		disabled,
		action: () => {
			void dispatchCommand(commandId);
		}
	});

	const canOpenLast = $derived(
		Boolean(projectFileState.currentPath ?? projectFileState.recentPaths[0])
	);
	const canBrowserSave = $derived(Boolean(projectFileState.currentPath));
	const formatReady = $derived(isProjectFileFormatReady());
	const fileActionsBlocked = $derived(projectFileState.busy || !formatReady);
	const browserUploadAccept = $derived(projectFileUploadAccept());
	const browserUploadHint = $derived(
		formatReady
			? `Uploads ${projectFileExtensionLabel()} files to ${browserProjectDirectoryLabel()}`
			: 'Waiting for the runtime project file format'
	);

	let menuAnchor = $derived.by((): ContextMenuAnchor | null => {
		if (!triggerElement) {
			return null;
		}
		return {
			kind: 'element',
			element: triggerElement,
			placement: 'bottom-start',
			offsetRem: 0.12
		};
	});

	let menuItems = $derived.by((): ContextMenuItem[] => {
		const recentPaths = projectFileState.recentPaths;
		const recentNames = recentPaths.map(projectFileDisplayName);
		const openRecent: ContextMenuItem = {
			label: 'Open Recent...',
			disabled: fileActionsBlocked || recentPaths.length === 0,
			submenu: recentPaths.map((path, index) => {
				const label = recentNames[index];
				return {
					label,
					title: path,
					hint: recentNames.some((name, other) => other !== index && name === label)
						? path.slice(0, path.length - label.length - 1)
						: undefined,
					action: () => void openRecentProjectFile(path)
				};
			})
		};
		const settings = [commandMenuItem('file.preferences', false)];
		if (hasProjectSettings)
			settings.unshift(commandMenuItem('file.projectSettings', fileActionsBlocked));
		if (hasExtensionLibrary()) {
			settings.push({
				label: 'Manage Extensions…',
				action: () => {
					extensionsOpen = true;
				}
			});
		}
		if (hasDesktopDialogs) {
			return [
				commandMenuItem('file.new', fileActionsBlocked),
				commandMenuItem('file.open', fileActionsBlocked),
				openRecent,
				commandMenuItem('file.reopenLast', fileActionsBlocked || !canOpenLast),
				{ separator: true },
				commandMenuItem('file.save', fileActionsBlocked),
				commandMenuItem('file.saveAs', fileActionsBlocked),
				{ separator: true },
				...settings,
				...(checkUpdates
					? [{ separator: true } as const, { label: 'Check for Updates…', action: checkUpdates }]
					: [])
			];
		}

		return [
			commandMenuItem('file.new', fileActionsBlocked),
			{
				label: 'Open',
				disabled: fileActionsBlocked,
				submenu: [
					{
						label: 'Open Remote',
						disabled: true,
						hint: 'Browser remote picker coming later'
					},
					{
						label: 'Load From...',
						disabled: fileActionsBlocked,
						hint: browserUploadHint,
						action: () => {
							openBrowserUploadPicker();
						}
					}
				]
			},
			openRecent,
			commandMenuItem('file.reopenLast', fileActionsBlocked || !canOpenLast, 'Open Last'),
			{ separator: true },
			commandMenuItem('file.save', fileActionsBlocked || !canBrowserSave),
			{
				label: 'Save As',
				disabled: true,
				hint: 'Browser save dialog coming later'
			},
			{ separator: true },
			...settings
		];
	});
</script>

{#if extensionsOpen}
	<ExtensionLibrary onclose={() => (extensionsOpen = false)} />
{/if}

<div class="gc-file-menu">
	<button
		bind:this={triggerElement}
		type="button"
		class="gc-file-menu-trigger"
		aria-label="Open File menu"
		aria-expanded={menuOpen}
		disabled={!formatReady}
		onclick={() => {
			menuOpen = !menuOpen;
		}}>
		File
	</button>

	<input
		bind:this={uploadInputElement}
		class="gc-file-menu-upload"
		type="file"
		disabled={fileActionsBlocked}
		accept={browserUploadAccept}
		onchange={handleBrowserUploadChange} />

	<ContextMenu
		bind:open={menuOpen}
		items={menuItems}
		anchor={menuAnchor}
		insideElements={[triggerElement]}
		minWidthRem={11}
		maxWidthCss="min(18rem, calc(100vw - 2rem))"
		zIndex={30} />
</div>

<style>
	.gc-file-menu {
		position: relative;
		display: flex;
		align-items: center;
	}

	.gc-file-menu-trigger {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: 3.3rem;
		block-size: 1.45rem;
		padding: 0 0.75rem;
		border-radius: 999rem;
		border: 0.05rem solid rgb(from var(--gc-color-text) r g b / 14%);
		background: linear-gradient(
			180deg,
			rgb(from var(--gc-color-text) r g b / 10%),
			rgb(from var(--gc-color-text) r g b / 4%)
		);
		font-size: 0.68rem;
		font-weight: 700;
		letter-spacing: 0.08em;
		text-transform: uppercase;
		color: rgb(from var(--gc-color-text) r g b / 88%);
	}

	.gc-file-menu-trigger:hover {
		border-color: rgb(from var(--gc-color-focus) r g b / 34%);
		color: var(--gc-color-text);
	}

	.gc-file-menu-upload {
		display: none;
	}
</style>
