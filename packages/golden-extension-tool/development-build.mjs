import { parentPort, workerData } from 'node:worker_threads';
import { buildProject } from './compile.mjs';
import { BuildFailure, diagnostic } from './diagnostics.mjs';

try {
	const result = await buildProject(workerData);
	if (result.status === 0) {
		parentPort.postMessage({
			digest: result.report.inspection.digest,
			watchFiles: result.watchFiles,
			validationMs: result.validationMs
		});
	} else {
		parentPort.postMessage({ diagnostics: result.report.compatibility.diagnostics.map(({ diagnostic }) => diagnostic) });
	}
} catch (error) {
	parentPort.postMessage({
		diagnostics: error instanceof BuildFailure ? error.diagnostics : [diagnostic(
			'rejected', error.code === 'ENOENT' ? 'An extension source or asset could not be found.' : error.message
		)]
	});
}
