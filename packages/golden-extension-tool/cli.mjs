#!/usr/bin/env node
import { statSync } from 'node:fs';
import path from 'node:path';
import { BuildFailure, diagnostic, fail } from './diagnostics.mjs';
import { hostOptions, native } from './native.mjs';

const HELP = `Golden extension author tools

  golden_extension create PROJECT --id PACKAGE --host SDK [--starter command|level|publisher|leaf|composite|consumer] [--dependency ARCHIVE] [--json]
  golden_extension dev PROJECT --connect LOCAL-SESSION [--dependency ARCHIVE ...] [--json]
  golden_extension test PROJECT --host SDK [--dependency ARCHIVE ...] [--json]
  golden_extension inspect PROJECT --host SDK [--dependency ARCHIVE ...] [--json]
  golden_extension validate PROJECT --host SDK [--dependency ARCHIVE ...] [--json]
  golden_extension pack PROJECT --out FILE.golden-extension --host SDK [--dependency ARCHIVE ...] [--debug] [--json]
  golden_extension inspect|validate ARCHIVE [--host SDK] [--dependency ARCHIVE ...] [--json]
  golden_extension publisher-sdk ARCHIVE OUTPUT-DIRECTORY [--host SDK] [--dependency ARCHIVE ...] [--json]

PROJECT is a directory containing extension.ts. SDK is the host's exported sdk.json.
Inspection, validation and packing do not activate extension code.
`;

const argv = process.argv.slice(2);
const json = argv.includes('--json');
try {
	if (argv.length === 0 || argv.includes('--help') || argv.includes('-h')) {
		process.stdout.write(HELP);
	} else {
		const result = await run(argv);
		if (result.report) process.stdout.write(json ? JSON.stringify(result.report) + '\n' : formatReport(result.report, argv[0]));
		process.exitCode = result.status;
	}
} catch (error) {
	const diagnostics = error instanceof BuildFailure ? error.diagnostics : [diagnostic(
		'rejected', error.code === 'ENOENT' ? 'An input or output directory could not be found.' : error.message,
		{ recovery: 'Check the selected files and directories and retry.' }
	)];
	process.stderr.write(json ? JSON.stringify({ diagnostics }) + '\n' : diagnostics.map(formatDiagnostic).join('\n') + '\n');
	process.exitCode = 2;
}

async function run([operation, ...args]) {
	const exporting = operation === 'publisher-sdk';
	if (exporting) args = args.filter((arg) => arg !== '--json');
	const [input, ...options] = args;
	if (!input || input.startsWith('--') || !['inspect', 'validate', 'pack', 'create', 'test', 'dev', 'publisher-sdk'].includes(operation)) {
		usage('Choose an operation and a project directory or archive.');
	}
	const destination = exporting && options.shift();
	if (exporting && (!destination || destination.startsWith('--'))) usage('Supply an archive and a new SDK directory.');
	let host;
	let connect;
	let id;
	let starter;
	let output;
	let debug = false;
	const dependencies = [];
	for (let index = 0; index < options.length; index++) {
		const option = options[index];
		if (option === '--json') continue;
		if (option === '--debug' && operation === 'pack' && !debug) {
			debug = true;
			continue;
		}
		const value = options[++index];
		if (!value || value.startsWith('--')) usage('Supply a value for ' + option + '.');
		if (option === '--host' && !host && operation !== 'dev') host = path.resolve(value);
		else if (option === '--connect' && !connect && operation === 'dev') connect = value;
		else if (option === '--id' && !id && operation === 'create') id = value;
		else if (option === '--starter' && !starter && operation === 'create') starter = value;
		else if (option === '--out' && !output && operation === 'pack') output = path.resolve(value);
		else if (option === '--dependency' && dependencies.length < (operation === 'create' ? 1 : 256)) dependencies.push(path.resolve(value));
		else usage('Unknown, repeated or excessive option ' + option + '.');
	}
	if (dependencies.length && !host && operation !== 'dev') usage('Selected dependencies require --host.');
	const root = path.resolve(input);
	if (exporting) return native(['publisher-sdk', root, path.resolve(destination), ...hostOptions(host, dependencies)]);
	if (operation === 'create') {
		if (!host || !id) usage('Create requires --id and --host.');
		const { createStarter } = await import('./starter.mjs');
		return { report: createStarter({ root, id, host, starter, dependency: dependencies[0] }), status: 0 };
	}
	const kind = statSync(root);
	if (operation === 'dev') {
		if (!kind.isDirectory() || !connect) usage('Development requires a project directory and --connect.');
		const { runDevelopment } = await import('./development.mjs');
		return { status: await runDevelopment({ root, connect, dependencies, report: reportDevelopment }) };
	}
	if (kind.isDirectory()) {
		if (!host) usage('A source project requires --host.');
		if (operation === 'pack' && (!output || !output.toLowerCase().endsWith('.golden-extension'))) {
			usage('Pack requires --out FILE.golden-extension.');
		}
		if (operation === 'test') {
			const { testProject } = await import('./author-test.mjs');
			return testProject({ root, host, dependencies });
		}
		const { buildProject } = await import('./compile.mjs');
		return buildProject({ root, operation, host, dependencies, output, debug });
	}
	if (operation === 'pack' || operation === 'test' || !kind.isFile()) usage('Choose an author project directory.');
	return native([operation, root, ...hostOptions(host, dependencies)]);
}

function usage(message) {
	fail('invalid_payload', message, { recovery: 'Run golden_extension --help.' });
}

function formatDiagnostic(issue) {
	const source = issue.details.source;
	const where = source ? source.file + ':' + source.line + ':' + source.column + ': ' : '';
	const recovery = issue.details.recovery ? ' ' + issue.details.recovery : '';
	return where + issue.message + ' [' + issue.code + ']' + recovery;
}

function reportDevelopment(event) {
	if (json) {
		process.stdout.write(JSON.stringify(event) + '\n');
	} else if (event.event === 'connected') {
		process.stdout.write('Connected for development of ' + event.package + '.\n');
	} else if (event.event === 'applied') {
		process.stdout.write('Applied development revision ' + event.revision + '.\n');
	} else if (event.event === 'detached') {
		process.stdout.write('Development session closed.\n');
	} else {
		const diagnostics = event.diagnostics ?? (event.diagnostic ? [event.diagnostic] : []);
		if (diagnostics.length) process.stderr.write(diagnostics.map(formatDiagnostic).join('\n') + '\n');
	}
}

function formatReport(report, operation) {
	if (report.created) return 'Created ' + report.package + ' in ' + report.created + '\n';
	if (!report.inspection) return 'Exported publisher SDK for ' + report.digest + '\n';
	const { manifest, digest, archiveBytes } = report.inspection;
	const compatibility = report.compatibility === null ? 'unverified' : report.compatibility.compatible ? 'compatible' : 'incompatible';
	const message = [
		manifest.id + ' ' + manifest.version + ' · ' + archiveBytes + ' bytes · ' + digest,
		'Structure ' + report.structure + ', compatibility ' + compatibility + ', preparation ' + report.preparation,
		...(report.authorTest ? [report.authorTest.tests.length + ' author cases passed.'] : []),
		...(operation === 'inspect' ? [JSON.stringify({
			manifest, selectedDependencies: report.selectedDependencies, compatibility: report.compatibility
		}, null, 2)] : []),
		...(report.compatibility?.diagnostics ?? []).map(({ diagnostic: issue }) => formatDiagnostic(issue))
	];
	return message.join('\n') + '\n';
}
