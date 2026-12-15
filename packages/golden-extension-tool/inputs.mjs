import { closeSync, fstatSync, lstatSync, openSync, readSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { fail, relativeName } from './diagnostics.mjs';

const MiB = 1024 * 1024;
const MAX_SOURCE_BYTES = 2 * MiB;
const MAX_SOURCE_TOTAL = 32 * MiB;
const MAX_SOURCE_FILES = 512;
const utf8 = new TextDecoder('utf-8', { fatal: true });

export function within(root, file) {
	const relative = path.relative(root, file);
	return relative === '' || (!path.isAbsolute(relative) && relative !== '..' && !relative.startsWith('..' + path.sep));
}

export function authoredPath(root, relative, label) {
	if (typeof relative !== 'string' || relative.length > 240
		|| !relative.split('/').every((part) => /^[\w.-]{1,80}$/.test(part) && !part.endsWith('.'))) {
		fail('invalid_package', label + ' needs a portable relative path.');
	}
	return path.join(root, ...relative.split('/'));
}

export function readRegular(file, limit, label) {
	const before = lstatSync(file);
	if (!before.isFile() || before.size > limit) fail('invalid_package', label + ' must be a regular file within the byte limit.');
	const fd = openSync(file, 'r');
	try {
		const opened = fstatSync(fd);
		if (!opened.isFile() || opened.ino !== before.ino || opened.dev !== before.dev || opened.size !== before.size) {
			fail('invalid_package', label + ' changed while it was opened.');
		}
		const bytes = Buffer.alloc(opened.size);
		let read = 0;
		while (read < bytes.length) {
			const count = readSync(fd, bytes, read, bytes.length - read, null);
			if (count === 0) fail('invalid_package', label + ' changed while it was read.');
			read += count;
		}
		const after = fstatSync(fd);
		if (after.size !== opened.size || after.mtimeMs !== opened.mtimeMs) {
			fail('invalid_package', label + ' changed while it was read.');
		}
		return bytes;
	} finally {
		closeSync(fd);
	}
}

function noLinks(root, file) {
	if (!within(root, file)) fail('invalid_package', 'Source and assets must stay inside the authoring directory.');
	let current = root;
	for (const segment of path.relative(root, file).split(path.sep).filter(Boolean)) {
		current = path.join(current, segment);
		if (lstatSync(current).isSymbolicLink()) fail('invalid_package', 'Source and assets cannot use links.');
	}
	if (!within(root, realpathSync(file))) fail('invalid_package', 'Source and assets must stay inside the authoring directory.');
}

export function text(bytes, label) {
	try {
		return utf8.decode(bytes);
	} catch {
		fail('invalid_payload', label + ' must contain valid UTF-8.');
	}
}

/** Reuses the same bounded source snapshots across metadata, bundling and type checking. */
export class AuthorInputs {
	#root;
	#sources = new Map();
	#byteCount = 0;

	constructor(root) {
		this.#root = realpathSync(root);
	}

	get root() {
		return this.#root;
	}

	get sourceFiles() {
		return [...this.#sources.keys()].map((file) => relativeName(this.root, file)).sort();
	}

	source(file) {
		const absolute = path.resolve(file);
		const cached = this.#sources.get(absolute);
		if (cached !== undefined) return cached;
		if (this.#sources.size >= MAX_SOURCE_FILES) fail('invalid_package', 'Too many input source files.');
		noLinks(this.root, absolute);
		const source = readRegular(absolute, Math.min(MAX_SOURCE_BYTES, MAX_SOURCE_TOTAL - this.#byteCount),
			relativeName(this.root, absolute));
		this.#byteCount += source.length;
		const contents = text(source, relativeName(this.root, absolute));
		this.#sources.set(absolute, contents);
		return contents;
	}

	asset(file, available) {
		noLinks(this.root, file);
		return readRegular(file, available, relativeName(this.root, file));
	}
}
