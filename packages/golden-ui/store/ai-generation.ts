import { invoke } from '@tauri-apps/api/core';
import type { ActiveExtension } from '../generated/extension_contracts/ActiveExtension';
import type { AiGenerationRequest } from '../generated/extension_contracts/AiGenerationRequest';
import type { AiGenerationReply } from '../generated/extension_contracts/AiGenerationReply';
import type { WorkbenchSession } from './workbench.svelte';
import { hasDesktopHost } from '../host/desktop';

export interface GenerationAction {
	owner: ActiveExtension;
	service: string;
	input: unknown;
	/** Reject changed Preferences when the user has reviewed a specific destination. */
	expected?: [provider: string, model: string];
	/** Explicitly approved JPEG data from the media renderer, with no URL prefix. */
	reviewImages?: string[];
}

/** Invoke from a trusted workbench action. Guests publish preparation and result handlers only. */
export async function generateFromExtension(
	session: WorkbenchSession,
	action: GenerationAction,
	signal?: AbortSignal
): Promise<AiGenerationReply> {
	if (!hasDesktopHost()) throw new Error('Generation needs the desktop app.');
	const { projectGeneration, snapshotGeneration } = session;
	const check = () => {
		signal?.throwIfAborted();
		if (
			projectGeneration === null ||
			session.projectGeneration !== projectGeneration ||
			session.snapshotGeneration !== snapshotGeneration ||
			session.status !== 'connected' ||
			session.loading.visible
		)
			throw new Error('The active project changed during generation.');
	};
	check();
	const request: AiGenerationRequest = {
		id: crypto.randomUUID(),
		project: String(projectGeneration),
		selection: action.owner.selection,
		generation: action.owner.generation,
		service: action.service,
		input: action.input,
		images: action.reviewImages ?? []
	};
	const cancel = () => {
		void invoke('cancel_ai', { id: request.id }).catch(() => undefined);
	};
	signal?.addEventListener('abort', cancel, { once: true });
	try {
		const reply = await invoke<AiGenerationReply>('generate_ai', {
			request,
			expected: action.expected ?? null
		});
		check();
		return reply;
	} finally {
		signal?.removeEventListener('abort', cancel);
	}
}
