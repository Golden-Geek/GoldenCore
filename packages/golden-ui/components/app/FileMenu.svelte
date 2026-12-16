<script lang="ts">
	import { executeCommand, getCommandLabel, type CommandId } from '../../store/commands.svelte';
	import HeaderMenu from './HeaderMenu.svelte';
	import CreateExtensionDialog from './CreateExtensionDialog.svelte';
	import ExtensionManagerDialog from './ExtensionManagerDialog.svelte';
	import type { ContextMenuItem } from '../common/context-menu';
	import {
		browserProjectDirectoryLabel,
		openRecentProjectFile,
		projectFileDisplayName,
		projectFileState,
		uploadProjectFileAndLoad
	} from '../../store/project-files.svelte';
	import { hasDesktopHost } from '../../host/desktop';
	import {
		isProjectFileFormatReady,
		projectFileExtensionLabel,
		projectFileUploadAccept
	} from '../../store/project-file-format.svelte';

	const {
		hasProjectSettings = false,
		checkUpdates
	}: { hasProjectSettings?: boolean; checkUpdates?: () => void } = $props();
	let uploadInputElement: HTMLInputElement | null = $state(null);
	let createExtensionOpen = $state(false);
	let extensionManagerOpen = $state(false);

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
				{
					label: 'Create Extension…',
					action: () => {
						createExtensionOpen = true;
					}
				},
				{
					label: 'Manage Extensions…',
					action: () => {
						extensionManagerOpen = true;
					}
				},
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

<HeaderMenu label="File" items={menuItems} disabled={!formatReady} />
{#if createExtensionOpen}
	<CreateExtensionDialog
		close={() => {
			createExtensionOpen = false;
		}} />
{/if}
{#if extensionManagerOpen}
	<ExtensionManagerDialog
		close={() => {
			extensionManagerOpen = false;
		}} />
{/if}
<input
	bind:this={uploadInputElement}
	type="file"
	hidden
	disabled={fileActionsBlocked}
	accept={browserUploadAccept}
	onchange={handleBrowserUploadChange} />
