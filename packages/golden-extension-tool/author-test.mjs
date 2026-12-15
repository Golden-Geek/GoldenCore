import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { buildProject } from './compile.mjs';
import { fail } from './diagnostics.mjs';
import { AuthorInputs, readRegular } from './inputs.mjs';
import { native } from './native.mjs';

const CASE_LIMIT = 1024 * 1024;
const HOST_LIMIT = 64 * 1024 * 1024;
const PACKAGE_LIMIT = 36 * 1024 * 1024;

/** Builds and tests in a disposable directory. No author or managed output is overwritten. */
export async function testProject({ root, host, dependencies }) {
	const author = new AuthorInputs(root);
	const cases = author.asset(path.join(author.root, 'tests/cases.json'), CASE_LIMIT);
	const scratch = mkdtempSync(path.join(tmpdir(), 'golden-author-test-'));
	try {
		const isolatedHost = path.join(scratch, 'host.json');
		const isolatedDependencies = dependencies.map((file, index) => {
			const destination = path.join(scratch, 'dependency-' + index + '.golden-extension');
			writeFileSync(destination, readRegular(file, PACKAGE_LIMIT, 'Publisher archive'));
			return destination;
		});
		writeFileSync(isolatedHost, readRegular(host, HOST_LIMIT, 'Host SDK'));
		const output = path.join(scratch, 'candidate.golden-extension');
		const build = await buildProject({
			root: author.root, host: isolatedHost, dependencies: isolatedDependencies, output, operation: 'pack'
		});
		if (build.status !== 0) return build;
		const result = native([output, isolatedHost, ...isolatedDependencies], cases, { authorTest: true, cwd: scratch });
		if (result.report.digest !== build.report.inspection.digest) {
			fail('rejected', 'The tested artifact differs from the checked build.');
		}
		return { report: { ...build.report, authorTest: result.report }, status: 0 };
	} finally {
		rmSync(scratch, { recursive: true, force: true });
	}
}
