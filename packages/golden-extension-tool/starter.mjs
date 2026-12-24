import { createHash } from 'node:crypto';
import { closeSync, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readdirSync, rmdirSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { fail } from './diagnostics.mjs';
import { readRegular, text } from './inputs.mjs';
import { native } from './native.mjs';
import { decisionStarter } from './decision-starters.mjs';

const SDK_LIMIT = 1024 * 1024;
const HOST_LIMIT = 64 * 1024 * 1024;
const EXAMPLE_FILES = ['sdk.json', 'contracts.d.ts', 'examples.json', 'REFERENCE.md'];
const sdkRoot = path.dirname(fileURLToPath(import.meta.resolve('@golden/sdk')));

/** Generates the same project files for the CLI and the local app action. */
export function createStarter({ root, id, host, starter = 'command', sdkArchive, dependency }) {
	const standalone = ['command', 'level', 'publisher'].includes(starter);
	if (!standalone && !['composite', 'leaf', 'consumer'].includes(starter)) {
		fail('invalid_payload', 'Choose command, level, publisher, composite, leaf or consumer.');
	}
	if (standalone && dependency) fail('invalid_payload', 'This starter does not use a dependency.');
	if (!standalone && !dependency) fail('invalid_payload', 'Supply the direct publisher archive with --dependency.');
	if (existsSync(root) && (!lstatSync(root).isDirectory() || readdirSync(root).length !== 0)) {
		fail('conflict', 'Choose a new or empty project directory.');
	}
	const scratch = mkdtempSync(path.join(tmpdir(), 'golden-starter-'));
	try {
		const sdkOutput = path.join(scratch, 'host-sdk');
		const { report: hostReport } = native(['starter-sdk', host, id, sdkOutput]);
		const canonical = JSON.parse(text(readRegular(path.join(sdkOutput, 'sdk.json'), HOST_LIMIT, 'Host SDK'), 'Host SDK'));
		if (!canonical.classes.includes('quickJs')) {
			fail('unsupported', 'This starter requires a host with QuickJS behavior.');
		}
		const template = starter === 'level' ? levels(id, canonical)
			: starter === 'command' ? command(id) : decisionStarter(starter, id, dependency, scratch);
		const sdk = JSON.parse(text(readRegular(path.join(sdkRoot, 'package.json'), SDK_LIMIT, 'SDK metadata'), 'SDK metadata'));
		const archiveName = 'golden-sdk-' + sdk.version + '.tgz';
		const shipped = fileURLToPath(new URL('./kit/' + archiveName, import.meta.url));
		const archive = readRegular(sdkArchive ?? process.env.GOLDEN_EXTENSION_SDK_ARCHIVE ?? shipped, SDK_LIMIT, 'Bundled author SDK');
		const target = 'file:vendor/' + archiveName;
		const pkg = { name: id, version: '1.0.0', private: true, type: 'module', dependencies: { '@golden/sdk': target } };
		const lock = {
			name: pkg.name,
			version: pkg.version,
			lockfileVersion: 3,
			requires: true,
			packages: {
				'': { name: pkg.name, version: pkg.version, dependencies: pkg.dependencies },
				'node_modules/@golden/sdk': {
					version: sdk.version, resolved: target, integrity: 'sha512-' + createHash('sha512').update(archive).digest('base64'),
					license: sdk.license
				}
			}
		};
		const files = new Map([
			['extension.ts', template.source], ['README.md', template.guide ?? quickStart(id, starter)],
			['package.json', json(pkg)], ['package-lock.json', json(lock)],
			['.gitignore', 'node_modules/\n*.golden-extension\n'],
			['vendor/' + archiveName, archive]
		]);
		if (template.cases) files.set('tests/cases.json', json(template.cases));
		for (const file of EXAMPLE_FILES) {
			files.set('host-sdk/' + file, readRegular(path.join(sdkOutput, file), HOST_LIMIT, 'Host SDK file'));
		}
		writeProject(root, files);
		return { created: root, package: id, starter, hostDigest: hostReport.hostDigest };
	} finally {
		rmSync(scratch, { recursive: true, force: true });
	}
}

function levels(id, host) {
	const feature = host.contracts.find(({ descriptor }) => descriptor.key === 'fixture.level.transform@1');
	if (feature?.availability.kind !== 'available' || !feature.descriptor.classes.includes('quickJs')
		|| !feature.descriptor.participation.includes('provide')) {
		fail('unavailable', 'The Level starter requires the fixture.level.transform@1 decision.');
	}
	return {
		source: `import { defineExtension } from "@golden/sdk"

export default defineExtension({
  id: ${JSON.stringify(id)},
  name: "Levels",
  version: "1.0.0",
  requires: [{ id: "fixture.level.transform", major: 1, minMinor: 0 }],
  permissions: [],
  contributes: [
    { id: "double", contract: "fixture.level.transform", major: 1, kind: "provide", handler: "double" }
  ],
  activate(ctx) {
    ctx.features.bind("double", ({ value }) => ({ value: value * 2 }))
  }
})
`,
		cases: [{ id: 'double-three', contribution: 'double', input: { value: 3 }, expect: { value: 6 } }]
	};
}

function command(id) {
	const key = id + '.greet';
	return {
		source: `import { defineExtension, schema } from "@golden/sdk"

const name = schema.document(schema.record([schema.field("name", schema.string(80))]))
const greeting = schema.document(schema.record([schema.field("message", schema.string(96))]))

export default defineExtension({
  id: ${JSON.stringify(id)},
  name: "Greeting",
  version: "1.0.0",
  permissions: [],
  authoredTypes: [{
    id: ${JSON.stringify(id + ':greeting')}, schema: 1, label: "Greeting", help: "",
    fields: [{
      id: "name", label: "Name", help: "", required: true,
      definition: { kind: "parameter", default: { Str: "World" }, constraints: { policy: "Reject" } }
    }]
  }],
  publishes: [{
    owner: ${JSON.stringify(id)}, key: ${JSON.stringify(key + '@1')}, minor: 0,
    documentation: "Format a greeting.", input: name, output: greeting, contribution: null,
    participation: ["provide"], cardinality: "single", selection: "project",
    classes: ["quickJs"], budget: { maxInputBytes: 512, maxOutputBytes: 512, timeoutMs: 200 },
    permissions: [], defaultImplementation: ${JSON.stringify(id + ':greet')},
    fallback: "rejectInvocation", preparation: "prepare", retirement: "cancel"
  }],
  contributes: [{ id: "greet", contract: ${JSON.stringify(key)}, major: 1, kind: "provide", handler: "greet" }],
  activate(ctx) {
    ctx.features.bind("greet", ({ name }) => ({ message: "Hello, " + name }))
  }
})
`,
		cases: [{ id: 'greets-reader', contribution: 'greet', input: { name: 'reader' }, expect: { message: 'Hello, reader' } }]
	};
}

function writeProject(root, files) {
	const created = [];
	try {
		if (!existsSync(root)) {
			mkdirSync(root);
			created.push([root, rmdirSync]);
		}
		if (!lstatSync(root).isDirectory() || readdirSync(root).length !== 0) {
			fail('conflict', 'Choose a new or empty project directory.');
		}
		for (const directory of ['assets', 'host-sdk', 'tests', 'vendor']) {
			const folder = path.join(root, directory);
			mkdirSync(folder);
			created.push([folder, rmdirSync]);
		}
		for (const [file, contents] of files) {
			const destination = path.join(root, file);
			const fd = openSync(destination, 'wx');
			created.push([destination, unlinkSync]);
			try {
				writeFileSync(fd, contents);
			} finally {
				closeSync(fd);
			}
		}
	} catch (error) {
		for (const [name, remove] of created.reverse()) {
			try { remove(name); } catch { /* Leave any concurrent user files intact. */ }
		}
		throw error;
	}
}

function quickStart(id, starter) {
	return `# ${id}

${starter === 'level' ? 'Double a Level proposal.' : 'Build a greeting with a typed command contract and a Greeting node.'}

Run these commands from this project directory with the Golden tool on your path.

\`\`\`sh
golden_extension test . --host host-sdk/sdk.json
golden_extension pack . --host host-sdk/sdk.json --out extension.golden-extension
golden_extension validate extension.golden-extension --host host-sdk/sdk.json
\`\`\`

Edit \`extension.ts\` and add cases in \`tests/cases.json\`. The test command runs each
case in a fresh bounded QuickJS runtime with a fixed clock. Install the packaged
SDK in your editor workspace with \`npm ci --offline --ignore-scripts\`.
`;
}

function json(value) {
	return JSON.stringify(value, null, 2) + '\n';
}
