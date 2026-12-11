import { describe, expect, it, vi } from 'vitest';
import { handleCommandShortcut, registerCommandHandler } from '../commands.svelte';

describe('settings shortcuts', () => {
	it.each([
		['US QWERTY', ',', 'Comma', 'preferences'],
		['US QWERTY', '.', 'Period', 'project'],
		['US QWERTY', ';', 'Semicolon', null],
		['French AZERTY', ',', 'KeyM', 'preferences'],
		['French AZERTY', ';', 'Comma', 'project'],
		['French AZERTY', ':', 'Period', null],
		['French AZERTY', 'm', 'Semicolon', null],
		['numpad', '.', 'NumpadDecimal', null]
	] as const)('routes %s %s (%s) to %s', async (_layout, key, code, target) => {
		const preferences = vi.fn();
		const project = vi.fn();
		const unregisterPreferences = registerCommandHandler('file.preferences', preferences);
		const unregisterProject = registerCommandHandler('file.projectSettings', project);
		try {
			for (const [ctrlKey, metaKey] of [
				[true, false],
				[false, true],
				[false, false]
			]) {
				preferences.mockClear();
				project.mockClear();
				const event = Object.assign(new Event('keydown', { cancelable: true }), {
					key,
					code,
					ctrlKey,
					metaKey,
					altKey: false,
					shiftKey: false
				}) as KeyboardEvent;
				const expected = ctrlKey || metaKey ? target : null;
				expect(await handleCommandShortcut(event)).toBe(expected !== null);
				expect(event.defaultPrevented).toBe(expected !== null);
				expect(preferences).toHaveBeenCalledTimes(expected === 'preferences' ? 1 : 0);
				expect(project).toHaveBeenCalledTimes(expected === 'project' ? 1 : 0);
			}
		} finally {
			unregisterProject();
			unregisterPreferences();
		}
	});
});
