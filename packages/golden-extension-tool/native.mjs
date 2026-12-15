import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { BuildFailure, fail } from './diagnostics.mjs';

const suffix = process.platform === 'win32' ? '.exe' : '';
const packagedBackend = fileURLToPath(new URL('./bin/golden_extension_archive' + suffix, import.meta.url));

export function native(args, input) {
	const bin = process.env.GOLDEN_EXTENSION_ARCHIVE ? path.resolve(process.env.GOLDEN_EXTENSION_ARCHIVE) : packagedBackend;
	const child = spawnSync(bin, args, { input, encoding: 'utf8', windowsHide: true, maxBuffer: 8 * 1024 * 1024 });
	if (child.error) {
		fail('unavailable', 'Could not run the Golden archive backend: ' + child.error.message, {
			recovery: 'Use a Golden tool bundle for this platform or set GOLDEN_EXTENSION_ARCHIVE to the built backend.'
		});
	}
	let report;
	try {
		report = JSON.parse(child.stdout || child.stderr);
	} catch {
		fail('rejected', 'The Golden archive backend returned an invalid response.');
	}
	if (report.diagnostic) throw new BuildFailure([report.diagnostic]);
	if (child.status === 0 || (child.status === 2 && report.compatibility?.compatible === false)) {
		return { report, status: child.status };
	}
	fail('rejected', 'The Golden archive backend did not finish.');
}

export function hostOptions(host, dependencies) {
	return host ? ['--host', host, ...dependencies.flatMap((file) => ['--dependency', file])] : [];
}

export function frame(manifest, files) {
	const header = { manifest, files: [...files].map(([file, bytes]) => ({ path: file, bytes: bytes.length })) };
	return Buffer.concat([Buffer.from(JSON.stringify(header) + '\n'), ...files.values()]);
}
