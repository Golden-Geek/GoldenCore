import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, realpathSync, rmSync, watch, writeFileSync } from 'node:fs';
import { createConnection } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Worker } from 'node:worker_threads';
import { diagnostic, fail } from './diagnostics.mjs';
import { readRegular } from './inputs.mjs';

const DEBOUNCE_MS = 75;
const MAX_REPLY = 64 * 1024 * 1024;
const MAX_ARCHIVE = 36 * 1024 * 1024;
const MAX_BUILD_FEEDBACK = 16 * 1024;
const RETRYABLE = new Set(['busy', 'deferred', 'stale_generation', 'stale_project', 'revision_conflict']);

/** Watches a local project while the opted-in host owns its development selection. */
export async function runDevelopment({ root, connect, dependencies, report }) {
	const target = /^golden-dev:\/\/127\.0\.0\.1:(\d{1,5})\/([a-f0-9]{32})$/.exec(connect);
	if (!target || Number(target[1]) < 1 || Number(target[1]) > 65535) {
		fail('invalid_payload', 'Pass the local development address shown by the host.');
	}
	root = realpathSync(root);
	const socket = createConnection({ host: '127.0.0.1', port: Number(target[1]), allowHalfOpen: true });
	const messages = packets(socket);
	const handshake = setTimeout(() => socket.destroy(new Error('The host did not authorize development.')), 5000);
	let scratch;
	let watcher;
	let timer;
	let closing = false;
	let failed = false;
	let revision = 0;
	let retries = 0;
	let tracked;
	let build;
	let submitted;
	let closeTimer;
	let feedbackLimit = 0;
	const jobs = new Set();
	const stop = () => {
		if (closing) return;
		closing = true;
		watcher?.close();
		clearTimeout(timer);
		build?.worker.terminate();
		if (!socket.destroyed) {
			socket.end(header(3, 0, 0));
			closeTimer = setTimeout(() => socket.destroy(), 5000);
		}
	};
	const announceFailure = (diagnostics, current) => {
		tracked = undefined;
		report({ event: 'buildFailed', revision: current, diagnostics });
		if (!feedbackLimit || closing || socket.destroyed || current !== revision) return;
		const summary = [];
		for (const issue of diagnostics.slice(0, 8)) {
			const entry = diagnostic(issue.code, issue.message.slice(0, 1024), {
				source: issue.details?.source ?? null,
				recovery: issue.details?.recovery?.slice(0, 512) ?? null
			});
			const bytes = Buffer.from(JSON.stringify([...summary, entry]));
			if (bytes.length > feedbackLimit) break;
			summary.push(entry);
		}
		const bytes = Buffer.from(JSON.stringify(summary.length ? summary : [
			diagnostic('rejected', 'The source build failed. See the author tool for the complete diagnostic.')
		]));
		if (bytes.length <= feedbackLimit) {
			socket.cork();
			socket.write(header(4, current, bytes.length));
			socket.write(bytes);
			socket.uncork();
		}
	};
	socket.on('error', () => {});
	try {
		await once(socket, 'connect');
		socket.write(target[2]);
		const { value: hello } = await messages.next();
		if (hello?.diagnostic) {
			report(hello);
			return 2;
		}
		if (hello?.event !== 'hello' || hello.protocol !== 1 || !hello.sdk
			|| !Number.isInteger(hello.maxArchiveBytes) || hello.maxArchiveBytes < 1 || hello.maxArchiveBytes > MAX_ARCHIVE) {
			fail('invalid_payload', 'The host returned an invalid development handshake.');
		}
		clearTimeout(handshake);
		if (Number.isInteger(hello.maxBuildFeedbackBytes) && hello.maxBuildFeedbackBytes > 0) {
			feedbackLimit = Math.min(hello.maxBuildFeedbackBytes, MAX_BUILD_FEEDBACK);
		}
		scratch = mkdtempSync(path.join(tmpdir(), 'golden-development-'));
		const host = path.join(scratch, 'host.json');
		writeFileSync(host, JSON.stringify(hello.sdk));
		report({ event: 'connected', package: hello.package, attachment: hello.attachment });
		process.once('SIGINT', stop);
		process.once('SIGTERM', stop);

		function buildNewest(current, scheduledAt) {
			if (closing || current !== revision) return;
			const buildStarted = performance.now();
			const work = mkdtempSync(path.join(scratch, 'source-'));
			const output = path.join(work, 'candidate.golden-extension');
			const worker = new Worker(new URL('./development-build.mjs', import.meta.url), {
				workerData: { root, host, dependencies, output, operation: 'pack', debug: true, scratchRoot: work }
			});
			const job = { worker, exit: once(worker, 'exit').catch(() => undefined) };
			build = job;
			jobs.add(job);
			worker.once('error', (error) => {
				if (!closing && current === revision) announceFailure([diagnostic('rejected', error.message)], current);
			});
			worker.once('message', async (result) => {
				if (closing || current !== revision) return;
				const buildMs = performance.now() - buildStarted;
				if (result.diagnostics) {
					announceFailure(result.diagnostics, current);
					return;
				}
				try {
					const bytes = readRegular(output, hello.maxArchiveBytes, 'Development archive');
					if (createHash('sha256').update(bytes).digest('hex') !== result.digest) {
						fail('conflict', 'The development archive changed after the build.');
					}
					tracked = new Set(['extension.ts', 'package.json', 'package-lock.json', ...result.watchFiles]);
					if (socket.writableNeedDrain) await once(socket, 'drain');
					if (!closing && !socket.destroyed && current === revision) {
					submitted = {
						revision: current, at: performance.now(), debounce: buildStarted - scheduledAt,
						build: buildMs, finalValidation: result.validationMs
					};
						socket.cork();
						socket.write(header(2, current, bytes.length));
						socket.write(bytes);
						socket.uncork();
					}
				} catch (error) {
					if (!closing && current === revision) {
						announceFailure(error.diagnostics ?? [diagnostic('rejected', error.message)], current);
					}
				}
			});
			worker.once('exit', () => {
				jobs.delete(job);
				if (build === job) build = undefined;
				rmSync(work, { recursive: true, force: true });
			});
		}

		function onChange(_event, filename) {
			if (closing) return;
			const file = filename?.split(path.sep).join('/');
			if (file && (file === '.git' || file.startsWith('.git/')
				|| (tracked && ![...tracked].some((input) => input === file || input.startsWith(file + '/'))))) return;
			retries = 0;
			schedule();
		}

		function schedule() {
			if (revision === 0xffffffff) {
				failed = true;
				report({ event: 'rejected', diagnostic: diagnostic('deferred', 'Reconnect to renew the development source counter.') });
				stop();
				return;
			}
			const current = ++revision;
			const scheduledAt = performance.now();
			socket.write(header(1, current, 0));
			clearTimeout(timer);
			build?.worker.terminate();
			timer = setTimeout(() => {
				try {
					buildNewest(current, scheduledAt);
				} catch (error) {
					announceFailure([diagnostic('rejected', error.message)], current);
				}
			}, DEBOUNCE_MS);
		}

		watcher = watch(root, { recursive: true }, onChange);
		watcher.on('error', (error) => {
			failed = true;
			report({ event: 'rejected', diagnostic: diagnostic('unavailable', error.message) });
			stop();
		});
		onChange();
		for await (const message of messages) {
			if (message.revision !== undefined && message.revision !== revision) continue;
			if (message.event === 'applied' && submitted?.revision === message.revision) {
				const { debounce, build, finalValidation, at } = submitted;
				report({ ...message, authorTimingMs: { debounce, build, finalValidation, submissionToReply: performance.now() - at } });
			} else {
				report(message);
			}
			if (message.event === 'detached') return failed ? 2 : 0;
			if (message.event === 'rejected' && message.revision === undefined) failed = true;
			if (!closing && message.event === 'rejected' && message.revision !== undefined
				&& RETRYABLE.has(message.diagnostic?.code) && retries < 3) {
				retries++;
				schedule();
			}
		}
		fail('unavailable', 'The host closed the connection before confirming that development ended.');
	} finally {
		closing = true;
		clearTimeout(handshake);
		clearTimeout(timer);
		clearTimeout(closeTimer);
		watcher?.close();
		socket.destroy();
		process.off('SIGINT', stop);
		process.off('SIGTERM', stop);
		await Promise.allSettled([...jobs].map((job) => job.worker.terminate().then(() => job.exit)));
		if (scratch) rmSync(scratch, { recursive: true, force: true });
	}
}

function header(kind, revision, length) {
	const frame = Buffer.alloc(9);
	frame[0] = kind;
	frame.writeUInt32BE(revision, 1);
	frame.writeUInt32BE(length, 5);
	return frame;
}

async function* packets(socket) {
	let field = Buffer.alloc(4);
	let offset = 0;
	let readingHeader = true;
	for await (const chunk of socket) {
		let next = 0;
		while (next < chunk.length) {
			const count = Math.min(chunk.length - next, field.length - offset);
			chunk.copy(field, offset, next, next + count);
			next += count;
			offset += count;
			if (offset !== field.length) continue;
			offset = 0;
			if (readingHeader) {
				const size = field.readUInt32BE(0);
				if (size === 0 || size > MAX_REPLY) fail('invalid_payload', 'The host sent an invalid development response.');
				field = Buffer.alloc(size);
			} else {
				yield JSON.parse(field.toString('utf8'));
				field = Buffer.alloc(4);
			}
			readingHeader = !readingHeader;
		}
	}
}
