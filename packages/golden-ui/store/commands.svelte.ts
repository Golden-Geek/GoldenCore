import { platform } from './platform.svelte';
import type { CommandShortcut } from '../generated/extension_contracts/CommandShortcut';
import { loadPersistedExtensionShortcuts, savePersistedExtensionShortcuts } from './ui-persistence';

type BuiltinCommandId =
	| 'edit.deleteSelection'
	| 'view.frame'
	| 'view.home'
	| 'dashboard.toggleEditMode'
	| 'select.all'
	| 'edit.copy'
	| 'edit.cut'
	| 'edit.duplicate'
	| 'edit.paste'
	| 'edit.undo'
	| 'edit.redo'
	| 'file.new'
	| 'file.save'
	| 'file.saveAs'
	| 'file.open'
	| 'file.reopenLast'
	| 'file.preferences'
	| 'file.projectSettings';

export type ExtensionCommandId = `${string}:${string}`;
export type CommandId = BuiltinCommandId | ExtensionCommandId;

export interface CommandExecuteContext {
	source: 'keyboard' | 'menu' | 'api';
	event?: KeyboardEvent | null;
	targetUuid?: string;
}

type CommandHandlerResult = boolean | void | Promise<boolean | void>;
type CommandHandler = (context: CommandExecuteContext) => CommandHandlerResult;

interface CommandHandlerEntry {
	id: number;
	priority: number;
	handler: CommandHandler;
}

interface Shortcut {
	key: string;
	code?: string;
	mod?: boolean;
	shift?: boolean;
	alt?: boolean;
}

interface CommandDefinition {
	id: BuiltinCommandId;
	label: string;
	shortcuts: Shortcut[];
}

const commandDefinitions: CommandDefinition[] = [
	{
		id: 'edit.deleteSelection',
		label: 'Delete Selection',
		shortcuts: [{ key: 'delete' }, { key: 'backspace' }]
	},
	{
		id: 'view.frame',
		label: 'Frame Selection',
		shortcuts: [{ key: 'f' }]
	},
	{
		id: 'view.home',
		label: 'Home',
		shortcuts: [{ key: 'h' }]
	},
	{
		id: 'dashboard.toggleEditMode',
		label: 'Toggle Dashboard Edit Mode',
		shortcuts: [{ key: 'e', mod: true }]
	},
	{
		id: 'select.all',
		label: 'Select All',
		shortcuts: [{ key: 'a', mod: true }]
	},
	{
		id: 'edit.copy',
		label: 'Copy',
		shortcuts: [{ key: 'c', mod: true }]
	},
	{
		id: 'edit.cut',
		label: 'Cut',
		shortcuts: [{ key: 'x', mod: true }]
	},
	{
		id: 'edit.duplicate',
		label: 'Duplicate',
		shortcuts: [{ key: 'd', mod: true }]
	},
	{
		id: 'edit.paste',
		label: 'Paste',
		shortcuts: [{ key: 'v', mod: true }]
	},
	{
		id: 'edit.undo',
		label: 'Undo',
		shortcuts: [{ key: 'z', mod: true }]
	},
	{
		id: 'edit.redo',
		label: 'Redo',
		shortcuts: [
			{ key: 'z', mod: true, shift: true },
			{ key: 'y', mod: true }
		]
	},
	{
		id: 'file.new',
		label: 'New',
		shortcuts: [{ key: 'n', mod: true }]
	},
	{
		id: 'file.save',
		label: 'Save',
		shortcuts: [{ key: 's', mod: true }]
	},
	{
		id: 'file.saveAs',
		label: 'Save As',
		shortcuts: [{ key: 's', mod: true, shift: true }]
	},
	{
		id: 'file.open',
		label: 'Open',
		shortcuts: [{ key: 'o', mod: true }]
	},
	{
		id: 'file.reopenLast',
		label: 'Reopen Last',
		shortcuts: [{ key: 'o', mod: true, shift: true }]
	},
	{
		id: 'file.projectSettings',
		label: 'Project Settings',
		// AZERTY places the comma on KeyM and its right neighbor on Comma.
		shortcuts: [
			{ key: '.', code: 'Period', mod: true },
			{ key: ';', code: 'Comma', mod: true }
		]
	},
	{
		id: 'file.preferences',
		label: 'Preferences',
		shortcuts: [{ key: ',', mod: true }]
	}
];

const commandDefinitionById = new Map<CommandId, CommandDefinition>(
	commandDefinitions.map((entry) => [entry.id, entry])
);
const extensionLabels = new Map<ExtensionCommandId, string>();
let extensionShortcuts = $state<Record<string, CommandShortcut>>({});

const handlersByCommand = new Map<CommandId, CommandHandlerEntry[]>();
let nextHandlerId = 1;

const normalizeKey = (rawKey: string): string => {
	const key = rawKey.trim().toLowerCase();
	if (key === 'del') {
		return 'delete';
	}
	return key;
};

const normalizeCode = (rawCode: string): string => rawCode.trim().toLowerCase();

const keyDisplayLabel = (key: string): string => {
	switch (key) {
		case 'delete':
			return 'Del';
		case 'backspace':
			return 'Backspace';
		default:
			return key.length === 1 ? key.toUpperCase() : key;
	}
};

const isShortcutMatch = (event: KeyboardEvent, shortcut: Shortcut): boolean => {
	if (normalizeKey(event.key) !== normalizeKey(shortcut.key)) {
		return false;
	}
	if (shortcut.code !== undefined && normalizeCode(event.code) !== normalizeCode(shortcut.code)) {
		return false;
	}

	const wantsMod = shortcut.mod === true;
	const hasMod = event.ctrlKey || event.metaKey;
	if (hasMod !== wantsMod) {
		return false;
	}

	const wantsShift = shortcut.shift === true;
	if (event.shiftKey !== wantsShift) {
		return false;
	}

	const wantsAlt = shortcut.alt === true;
	return event.altKey === wantsAlt;
};

const commandIdForKeyboardEvent = (event: KeyboardEvent): CommandId | null => {
	for (const definition of commandDefinitions) {
		for (const shortcut of definition.shortcuts) {
			if (isShortcutMatch(event, shortcut)) {
				return definition.id;
			}
		}
	}
	for (const id of extensionLabels.keys()) {
		const shortcut = extensionShortcuts[id];
		if (
			shortcut &&
			!extensionShortcutConflict(id, shortcut) &&
			isShortcutMatch(event, toShortcut(shortcut))
		) {
			return id;
		}
	}
	return null;
};

const normalizeHandlerResult = (result: boolean | void): boolean => result !== false;

export const registerCommandHandler = (
	commandId: CommandId,
	handler: CommandHandler,
	options: { priority?: number } = {}
): (() => void) => {
	const id = nextHandlerId++;
	const entry: CommandHandlerEntry = {
		id,
		priority: options.priority ?? 0,
		handler
	};
	const existing = handlersByCommand.get(commandId) ?? [];
	existing.push(entry);
	existing.sort((left, right) => right.priority - left.priority);
	handlersByCommand.set(commandId, existing);

	return (): void => {
		const current = handlersByCommand.get(commandId);
		if (!current) {
			return;
		}
		const next = current.filter((candidate) => candidate.id !== id);
		if (next.length === 0) {
			handlersByCommand.delete(commandId);
			return;
		}
		handlersByCommand.set(commandId, next);
	};
};

export const isExtensionCommandId = (id: string): id is ExtensionCommandId => id.includes(':');

export const registerExtensionCommand = (
	id: ExtensionCommandId,
	label: string,
	handler: CommandHandler
): (() => void) => {
	extensionLabels.set(id, label);
	const unregister = registerCommandHandler(id, handler);
	return () => {
		unregister();
		extensionLabels.delete(id);
	};
};

const toShortcut = ({ key, primary, alt, shift }: CommandShortcut): Shortcut => ({
	key,
	mod: primary,
	alt,
	shift
});

const isExtensionShortcutKey = (key: string) =>
	/^(?:[\x21-\x7e]|backspace|delete|enter|arrow(?:up|down|left|right)|f(?:[1-9]|1[0-2]))$/.test(
		key
	);

export const shortcutFromEvent = (event: KeyboardEvent): CommandShortcut | null => {
	const key = normalizeKey(event.key);
	if (!isExtensionShortcutKey(key) || event.isComposing || event.getModifierState('AltGraph'))
		return null;
	return { key, primary: event.ctrlKey || event.metaKey, alt: event.altKey, shift: event.shiftKey };
};

const overlaps = (left: Shortcut, right: Shortcut): boolean =>
	normalizeKey(left.key) === normalizeKey(right.key) &&
	Boolean(left.mod) === Boolean(right.mod) &&
	Boolean(left.alt) === Boolean(right.alt) &&
	Boolean(left.shift) === Boolean(right.shift);

export const extensionShortcutConflict = (
	id: ExtensionCommandId,
	shortcut: CommandShortcut
): string | null => {
	const key = toShortcut(shortcut);
	const builtin = commandDefinitions.find((definition) =>
		definition.shortcuts.some((item) => overlaps(key, item))
	);
	if (builtin) return builtin.label;
	const conflict = Object.entries(extensionShortcuts).find(
		([otherId, other]) => otherId !== id && overlaps(key, toShortcut(other))
	);
	return conflict ? getCommandLabel(conflict[0] as ExtensionCommandId) : null;
};

export const restoreExtensionShortcuts = (): void => {
	extensionShortcuts = Object.fromEntries(
		Object.entries(loadPersistedExtensionShortcuts()).filter(
			([id, value]) => isExtensionCommandId(id) && isExtensionShortcutKey(value.key)
		)
	);
};

export const getExtensionShortcut = (id: ExtensionCommandId): CommandShortcut | undefined =>
	extensionShortcuts[id];

export const setExtensionShortcut = (
	id: ExtensionCommandId,
	shortcut: CommandShortcut | null
): boolean => {
	if (
		!extensionLabels.has(id) ||
		(shortcut && (!isExtensionShortcutKey(shortcut.key) || extensionShortcutConflict(id, shortcut)))
	) {
		return false;
	}
	const next = { ...extensionShortcuts };
	if (shortcut) next[id] = shortcut;
	else delete next[id];
	extensionShortcuts = next;
	savePersistedExtensionShortcuts(next);
	return true;
};

export const executeCommand = async (
	commandId: CommandId,
	context: CommandExecuteContext
): Promise<boolean> => {
	const handlers = handlersByCommand.get(commandId) ?? [];
	for (const entry of handlers) {
		const handled = normalizeHandlerResult(await entry.handler(context));
		if (handled) {
			return true;
		}
	}
	return false;
};

export const handleCommandShortcut = async (event: KeyboardEvent): Promise<boolean> => {
	const commandId = commandIdForKeyboardEvent(event);
	if (!commandId) {
		return false;
	}
	if (isExtensionCommandId(commandId) && event.repeat) return false;
	event.preventDefault();
	return executeCommand(commandId, { source: 'keyboard', event });
};

const isEditableShortcutTarget = (target: EventTarget | null): boolean => {
	if (!(target instanceof HTMLElement)) {
		return false;
	}
	if (target.isContentEditable) {
		return true;
	}
	const tagName = target.tagName;
	return tagName === 'INPUT' || tagName === 'TEXTAREA' || tagName === 'SELECT';
};

export const registerGlobalCommandShortcuts = (enabled: boolean): (() => void) => {
	if (!enabled || typeof window === 'undefined') {
		return () => {};
	}
	const onKeydown = (event: KeyboardEvent): void => {
		if (!isEditableShortcutTarget(event.target) && !document.querySelector('dialog:modal')) {
			void handleCommandShortcut(event);
		}
	};
	window.addEventListener('keydown', onKeydown, true);
	return () => window.removeEventListener('keydown', onKeydown, true);
};

const shortcutLabel = (shortcut: Shortcut): string => {
	const parts: string[] = [];
	if (shortcut.mod) {
		parts.push(platform.isMac ? 'Cmd' : 'Ctrl');
	}
	if (shortcut.shift) {
		parts.push('Shift');
	}
	if (shortcut.alt) {
		parts.push('Alt');
	}
	parts.push(keyDisplayLabel(normalizeKey(shortcut.key)));
	return parts.join('+');
};

export const extensionShortcutLabel = (shortcut: CommandShortcut): string =>
	shortcutLabel(toShortcut(shortcut));

export const getCommandLabel = (commandId: CommandId): string => {
	return (
		commandDefinitionById.get(commandId)?.label ??
		(isExtensionCommandId(commandId) ? extensionLabels.get(commandId) : undefined) ??
		commandId
	);
};

export const getCommandShortcutHint = (commandId: CommandId): string | undefined => {
	if (isExtensionCommandId(commandId)) {
		const shortcut = getExtensionShortcut(commandId);
		return shortcut && !extensionShortcutConflict(commandId, shortcut)
			? extensionShortcutLabel(shortcut)
			: undefined;
	}
	const definition = commandDefinitionById.get(commandId);
	if (!definition || definition.shortcuts.length === 0) {
		return undefined;
	}
	return definition.shortcuts.map((shortcut) => shortcutLabel(shortcut)).join(' / ');
};
