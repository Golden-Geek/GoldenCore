<script lang="ts">
	import { onMount } from 'svelte';
	import { invoke } from '@tauri-apps/api/core';
	import { listen } from '@tauri-apps/api/event';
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
	import type { ExtensionManagerReply } from '../../generated/extension_contracts/ExtensionManagerReply';
	import type { ExtensionRepositoryUpdate } from '../../generated/extension_contracts/ExtensionRepositoryUpdate';
	import type { Diagnostic } from '../../generated/extension_contracts/Diagnostic';
	import type { InstallTarget } from '../../generated/extension_contracts/InstallTarget';
	import type { WorkbenchSession } from '../../store/workbench.svelte';
	import {
		isProjectFileFormatReady,
		projectFileExtensionLabel,
		projectFileUploadAccept
	} from '../../store/project-file-format.svelte';

	const {
		hasProjectSettings = false,
		checkUpdates,
		session
	}: { hasProjectSettings?: boolean; checkUpdates?: () => void; session?: WorkbenchSession | null } = $props();
	let uploadInputElement: HTMLInputElement | null = $state(null);
	let createExtensionOpen = $state(false);
	let extensionManagerOpen = $state(false);
	let installLink = $state<Extract<InstallTarget, { kind: 'git' | 'official' }> | null>(null);
	let extensionUpdates = $state<ExtensionRepositoryUpdate[]>([]);
	let checkingExtensions = false;
	let disposed = false;
	let updateCheck = 0;

	const hasDesktopDialogs = hasDesktopHost();

	function keepExtensionUpdates(updates: ExtensionRepositoryUpdate[], issues: Diagnostic[]) {
		updateCheck += 1;
		const unavailable = new Set(issues.flatMap(({ package: id }) => id ? [id] : []));
		const next = [
			...updates,
			...extensionUpdates.filter(({ package: id }) =>
				unavailable.has(id) && !updates.some((update) => update.package === id))
		];
		for (const { package: id, version } of next) {
			if (!extensionUpdates.some((update) => update.package === id && update.version === version)) {
				session?.appendUiLogRecord('info', 'Extensions', `Update available for ${id}: ${version}`);
			}
		}
		extensionUpdates = next;
	}

	async function refreshExtensionUpdates() {
		if (checkingExtensions) return;
		checkingExtensions = true;
		const revision = updateCheck;
		try {
			const reply = await invoke<ExtensionManagerReply>('manage_extensions', { request: { kind: 'status' } });
			if (reply.kind !== 'status' || disposed || revision !== updateCheck) return;
			const { repositories, locked, installed } = reply.status;
			if (!Object.keys(repositories).length && !Object.values(locked).some((entry) => entry.provenance.kind === 'official')) {
				keepExtensionUpdates([], []);
				return;
			}
			const check = await invoke<ExtensionManagerReply>('manage_extensions', {
				request: { kind: 'checkRepositoryUpdates' }
			});
			if (check.kind === 'repositoryUpdates' && !disposed && revision === updateCheck) {
				keepExtensionUpdates(check.updates, check.diagnostics.filter(({ package: id }) => !id || installed[id]));
			}
		} catch {
			// A temporary desktop or network failure preserves the latest known updates.
		} finally {
			checkingExtensions = false;
		}
	}

	onMount(() => {
		if (!hasDesktopDialogs) return;
		const receive = async () => {
			const link = await invoke<InstallTarget | null>('take_extension_install_link');
			if (!disposed && (link?.kind === 'git' || link?.kind === 'official')) {
				installLink = link;
				extensionManagerOpen = true;
			}
		};
		const listener = listen('golden-extension-install-link', () => void receive().catch(() => {}));
		void listener.then(() => receive()).catch(() => {});
		void refreshExtensionUpdates();
		const timer = setInterval(() => void refreshExtensionUpdates(), 30 * 60 * 1000);
		return () => {
			disposed = true;
			clearInterval(timer);
			void listener.then((unlisten) => unlisten()).catch(() => {});
		};
	});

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
{#if extensionUpdates.length}
	<button class="extension-updates" type="button" onclick={() => (extensionManagerOpen = true)}>
		{extensionUpdates.length === 1 ? '1 extension update' : `${extensionUpdates.length} extension updates`}
	</button>
{/if}
{#if createExtensionOpen}
	<CreateExtensionDialog
		close={() => {
			createExtensionOpen = false;
		}} />
{/if}
{#if extensionManagerOpen}
	<ExtensionManagerDialog
		{installLink}
		consumeInstallLink={() => (installLink = null)}
		updates={extensionUpdates}
		onUpdates={keepExtensionUpdates}
		close={() => {
			extensionManagerOpen = false;
			void refreshExtensionUpdates();
		}} />
{/if}
<input
	bind:this={uploadInputElement}
	type="file"
	hidden
	disabled={fileActionsBlocked}
	accept={browserUploadAccept}
	onchange={handleBrowserUploadChange} />

<style>
	.extension-updates {
		border: 1px solid var(--gc-color-focus);
		border-radius: 0.3rem;
		padding: 0.2rem 0.45rem;
		color: var(--gc-color-text);
		background: transparent;
		white-space: nowrap;
	}
	.extension-updates:hover {
		background: var(--gc-color-panel);
	}
</style>
