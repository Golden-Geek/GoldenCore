import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { BuildFailure, fail } from './diagnostics.mjs';

const suffix = process.platform === 'win32' ? '.exe' : '';

export function native(args, input, { authorTest = false, cwd } = {}) {
	const tool = authorTest ? 'golden_extension_test' : 'golden_extension_archive';
	const override = authorTest ? 'GOLDEN_EXTENSION_TEST' : 'GOLDEN_EXTENSION_ARCHIVE';
	const bundled = fileURLToPath(new URL('./bin/' + tool + suffix, import.meta.url));
	const bin = process.env[override] ? path.resolve(process.env[override]) : bundled;
	const child = spawnSync(bin, args, { input, cwd, encoding: 'utf8', windowsHide: true, maxBuffer: 8 * 1024 * 1024 });
	if (child.error) {
		fail('unavailable', 'Could not run ' + tool + ': ' + child.error.message, {
			recovery: 'Use a Golden tool bundle for this platform or set ' + override + ' to the built backend.'
		});
	}
	let report;
	try {
		report = JSON.parse(child.stdout || child.stderr);
	} catch {
		fail('rejected', tool + ' returned an invalid response.');
	}
	if (report.diagnostic) throw new BuildFailure([report.diagnostic]);
	if (child.status === 0 || (child.status === 2 && report.compatibility?.compatible === false)) {
		return { report, status: child.status };
	}
	fail('rejected', tool + ' did not finish.');
}

export function hostOptions(host, dependencies) {
	return host ? ['--host', host, ...dependencies.flatMap((file) => ['--dependency', file])] : [];
}

export function frame(manifest, files) {
	const header = { manifest, files: [...files].map(([file, bytes]) => ({ path: file, bytes: bytes.length })) };
	return Buffer.concat([Buffer.from(JSON.stringify(header) + '\n'), ...files.values()]);
}
