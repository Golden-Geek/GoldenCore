import path from 'node:path';

export class BuildFailure extends Error {
	constructor(diagnostics) {
		super(diagnostics.map(({ message }) => message).join('\n'));
		this.diagnostics = diagnostics;
	}
}

export function diagnostic(code, message, { source = null, pointer = '', recovery = null } = {}) {
	return {
		phase: 'inspect', code, owner: null, package: null, declaration: null, requestId: null, retryable: false, message,
		details: { path: pointer, dependencyChain: [], expected: null, actual: null, source, recovery, affectedChoices: [] }
	};
}

export function fail(code, message, details) {
	throw new BuildFailure([diagnostic(code, message, details)]);
}

export function sourceLocation(root, file, index) {
	if (!file || index === undefined) return null;
	const { line, character } = file.getLineAndCharacterOfPosition(index);
	return { file: relativeName(root, file.fileName), line: line + 1, column: character + 1 };
}

export function relativeName(root, file) {
	return path.relative(root, path.resolve(root, file)).split(path.sep).join('/');
}
