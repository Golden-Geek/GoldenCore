import type { SerializedDockview } from 'dockview-core';
import type { NodeId } from '../types';
import { applicationStorageKey } from './application.svelte';
import type { CommandShortcut } from '../generated/extension_contracts/CommandShortcut';

const layoutKey = (): string | null => applicationStorageKey('layout.v1');
const selectionKey = (): string | null => applicationStorageKey('selection.v1');
const legacyProjectPathKey = (): string | null => applicationStorageKey('project-path.v1');
const recentProjectPathsKey = (): string | null => applicationStorageKey('recent-projects.v1');
const extensionShortcutsKey = (): string | null => applicationStorageKey('extension-shortcuts.v1');
const PERSISTENCE_VERSION = 1;
export const RECENT_PROJECT_LIMIT = 10;

interface PersistedEnvelope<T> {
	version: number;
	savedAt: string;
	payload: T;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === 'object' && value !== null && !Array.isArray(value);

const hasLocalStorage = (): boolean =>
	typeof window !== 'undefined' && typeof window.localStorage !== 'undefined';

const readStoredJson = (key: string | null): unknown | null => {
	if (key === null || !hasLocalStorage()) {
		return null;
	}

	try {
		const raw = window.localStorage.getItem(key);
		if (!raw) {
			return null;
		}
		return JSON.parse(raw);
	} catch (error) {
		console.warn(`[ui-persistence] Unable to read "${key}".`, error);
		return null;
	}
};

const writeStoredJson = (key: string | null, payload: unknown): void => {
	if (key === null || !hasLocalStorage()) {
		return;
	}

	try {
		const envelope: PersistedEnvelope<unknown> = {
			version: PERSISTENCE_VERSION,
			savedAt: new Date().toISOString(),
			payload
		};
		window.localStorage.setItem(key, JSON.stringify(envelope));
	} catch (error) {
		console.warn(`[ui-persistence] Unable to write "${key}".`, error);
	}
};

const readStoredPayload = (key: string | null): unknown | null => {
	const value = readStoredJson(key);
	if (!isRecord(value)) {
		return null;
	}
	if (value.version !== PERSISTENCE_VERSION) {
		return null;
	}
	return value.payload ?? null;
};

const asSerializedDockview = (value: unknown): SerializedDockview | null => {
	if (!isRecord(value)) {
		return null;
	}
	if (!isRecord(value.grid) || !isRecord(value.panels)) {
		return null;
	}
	return value as unknown as SerializedDockview;
};

const asNodeIdArray = (value: unknown): NodeId[] => {
	if (!Array.isArray(value)) {
		return [];
	}

	const uniqueNodeIds = new Set<NodeId>();
	for (const candidate of value) {
		if (typeof candidate !== 'number' || !Number.isFinite(candidate)) {
			continue;
		}
		uniqueNodeIds.add(candidate);
	}

	return Array.from(uniqueNodeIds);
};

const asStoredProjectPath = (value: unknown): string | null => {
	if (typeof value !== 'string') {
		return null;
	}

	const normalized = value.trim();
	return normalized.length > 0 ? normalized : null;
};

export const loadPersistedDockLayout = (): SerializedDockview | null => {
	const payload = readStoredPayload(layoutKey());
	return asSerializedDockview(payload);
};

export const savePersistedDockLayout = (layout: SerializedDockview): void => {
	writeStoredJson(layoutKey(), layout);
};

export const loadPersistedSelection = (): NodeId[] => {
	const payload = readStoredPayload(selectionKey());
	return asNodeIdArray(payload);
};

export const savePersistedSelection = (nodeIds: NodeId[]): void => {
	writeStoredJson(selectionKey(), nodeIds);
};

export const loadPersistedRecentProjectPaths = (): string[] => {
	const payload = readStoredPayload(recentProjectPathsKey());
	if (!Array.isArray(payload)) {
		const legacyPath = asStoredProjectPath(readStoredPayload(legacyProjectPathKey()));
		return legacyPath === null ? [] : [legacyPath];
	}
	const paths = new Set<string>();
	for (const value of payload) {
		const path = asStoredProjectPath(value);
		if (path !== null) paths.add(path);
		if (paths.size === RECENT_PROJECT_LIMIT) break;
	}
	return [...paths];
};

export const savePersistedRecentProjectPaths = (paths: readonly string[]): void => {
	writeStoredJson(recentProjectPathsKey(), paths);
};

export const loadPersistedExtensionShortcuts = (): Record<string, CommandShortcut> => {
	const payload = readStoredPayload(extensionShortcutsKey());
	if (!isRecord(payload)) return {};
	const shortcuts: Array<[string, CommandShortcut]> = [];
	for (const [id, value] of Object.entries(payload).slice(0, 256)) {
		if (
			!id.includes(':') ||
			!isRecord(value) ||
			typeof value.key !== 'string' ||
			typeof value.primary !== 'boolean' ||
			typeof value.shift !== 'boolean' ||
			typeof value.alt !== 'boolean'
		)
			continue;
		shortcuts.push([
			id,
			{ key: value.key, primary: value.primary, shift: value.shift, alt: value.alt }
		]);
	}
	return Object.fromEntries(shortcuts);
};

export const savePersistedExtensionShortcuts = (
	shortcuts: Record<string, CommandShortcut>
): void => {
	writeStoredJson(extensionShortcutsKey(), shortcuts);
};

export const clearPersistedUiState = (): void => {
	if (!hasLocalStorage()) {
		return;
	}

	try {
		for (const key of [
			layoutKey(),
			selectionKey(),
			legacyProjectPathKey(),
			recentProjectPathsKey(),
			extensionShortcutsKey()
		]) {
			if (key !== null) window.localStorage.removeItem(key);
		}
	} catch (error) {
		console.warn('[ui-persistence] Unable to clear persisted UI state.', error);
	}
};
