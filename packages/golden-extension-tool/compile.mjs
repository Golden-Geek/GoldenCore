import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import ts from 'typescript';
import { BuildFailure, diagnostic, fail, relativeName, sourceLocation } from './diagnostics.mjs';
import { AuthorInputs, authoredPath, readRegular, within } from './inputs.mjs';
import { extractMetadata } from './metadata.mjs';
import { frame, hostOptions, native } from './native.mjs';

const SDK_ENTRY = fileURLToPath(import.meta.resolve('@golden/sdk'));
const SDK_ROOT = path.dirname(SDK_ENTRY);
const MAX_SDK_BYTES = 64 * 1024 * 1024;
const RESERVED_PAYLOADS = ['behavior.js', 'behavior.js.map', 'manifest.json'];
const loaders = { '.js': 'js', '.mjs': 'js', '.cjs': 'js', '.jsx': 'jsx', '.ts': 'ts', '.mts': 'ts',
	'.cts': 'ts', '.tsx': 'tsx', '.json': 'json' };

/** Builds the project from explicit input snapshots and publishes only a checked archive. */
export async function buildProject({ root, host, dependencies = [], output, operation, debug = false, scratchRoot = tmpdir() }) {
	const inputs = new AuthorInputs(root);
	const entry = path.join(inputs.root, 'extension.ts');
	const metadata = extractMetadata(inputs.root, entry, inputs.source(entry));
	const scratch = mkdtempSync(path.join(scratchRoot, 'golden-extension-'));
	try {
		const hostSnapshot = path.join(scratch, 'host.json');
		const hostSdk = path.join(scratch, 'host-sdk');
		writeFileSync(hostSnapshot, readRegular(host, MAX_SDK_BYTES, 'Host SDK'));
		const { report: compiler } = native(['host-sdk', hostSnapshot, hostSdk]);
		const declarations = [path.join(hostSdk, 'contracts.d.ts')];

		const dependencySnapshots = dependencies.map((file, index) => {
			const snapshot = path.join(scratch, 'dependency-' + index + '.golden-extension');
			writeFileSync(snapshot, readRegular(file, compiler.archiveLimits.maxArchiveBytes, 'Publisher archive'));
			const sdk = path.join(scratch, 'publisher-' + index);
			native(['publisher-sdk', snapshot, sdk]);
			declarations.push(path.join(sdk, 'contracts.d.ts'));
			return snapshot;
		});

		let remaining = compiler.archiveLimits.maxPayloadBytes;
		const files = new Map();
		const claimed = new Set(RESERVED_PAYLOADS);
		const claim = (name) => {
			authoredPath(inputs.root, name, 'Payload');
			const lowerCase = name.toLowerCase();
			if (claimed.has(lowerCase)) fail('conflict', 'Duplicate or reserved payload path ' + name + '.');
			claimed.add(lowerCase);
		};
		const add = (name, bytes) => {
			remaining -= bytes.length;
			if (remaining < 0 || files.size + 1 >= compiler.archiveLimits.maxFiles) {
				fail('invalid_package', 'Compiled payloads exceed the archive format budget.');
			}
			files.set(name, bytes);
		};
		const { manifest, behavior, assets, ui } = metadata;
		if (!Array.isArray(assets) || !Array.isArray(ui)
			|| (manifest.variants !== undefined && !Array.isArray(manifest.variants))
			|| (manifest.views !== undefined && !Array.isArray(manifest.views))) {
			fail('invalid_package', 'assets, ui, variants and views must be arrays.');
		}
		const assetNames = new Set(assets);
		if (assetNames.size !== assets.length) fail('conflict', 'An asset is declared more than once.');
		for (const variant of manifest.variants ?? []) {
			if (variant?.path !== undefined) assetNames.add(variant.path);
			if (!Array.isArray(variant?.dependencies ?? [])) fail('invalid_package', 'Variant dependencies must be an array.');
			for (const dependency of variant?.dependencies ?? []) assetNames.add(dependency);
		}
		if (!Array.isArray(manifest.contributes ?? [])) fail('invalid_package', 'contributes must be an array.');
		for (const contribution of manifest.contributes ?? []) {
			if (contribution?.wasm !== undefined) assetNames.add(contribution.wasm);
		}
		for (const name of assetNames) {
			claim(name);
			add(name, inputs.asset(authoredPath(inputs.root, name, 'Asset'), remaining));
		}
		if (behavior) {
			const result = await bundle(inputs, entry, 'behavior.js', false, debug, behavior);
			for (const [name, bytes] of result) add(name, bytes);
		}
		const browserEntries = [];
		const viewEntries = [];
		const viewModules = new Set((manifest.views ?? []).map(view => view?.module));
		for (const view of ui) {
			if (!view || typeof view.path !== 'string' || !view.path.endsWith('.js') || !view.path.startsWith('ui/')) {
				fail('invalid_package', 'Each browser entry requires an output path at ui/*.js.');
			}
			claim(view.path);
			if (debug) claim(view.path + '.map');
			const source = authoredPath(inputs.root, view.entry, 'Browser entry');
			(viewModules.has(view.path) ? viewEntries : browserEntries).push(source);
			const result = await bundle(inputs, source, view.path, true, debug);
			for (const [name, bytes] of result) add(name, bytes);
		}

		const candidate = path.join(scratch, 'candidate.golden-extension');
		const buildManifest = {
			...manifest, format: compiler.packageFormat, sdkAbi: compiler.sdkAbi,
			behavior: behavior ? 'behavior.js' : null
		};
		native(['pack', candidate], frame(buildManifest, files));
		if (manifest.publishes?.length || manifest.publishesServices?.length) {
			const ownSdk = path.join(scratch, 'self-sdk');
			native(['publisher-sdk', candidate, ownSdk]);
			declarations.push(path.join(ownSdk, 'contracts.d.ts'));
		}
		typecheck(inputs, [entry, ...declarations], false, scratch);
		if (browserEntries.length) typecheck(inputs, browserEntries, true, scratch);
		if (viewEntries.length) typecheck(inputs, viewEntries, true, scratch, true);

		const options = hostOptions(hostSnapshot, dependencySnapshots);
		const args = output ? ['publish', candidate, output] : [operation, candidate];
		const validationStarted = performance.now();
		const result = native([...args, ...options]);
		const validationMs = performance.now() - validationStarted;
		for (const item of result.report.compatibility?.diagnostics ?? []) {
			mapPointer(item.diagnostic, metadata);
		}
		result.report.build = { typecheck: 'valid', sources: inputs.sourceFiles, debug };
		return { ...result, validationMs, watchFiles: [...new Set([...inputs.sourceFiles, ...assetNames])].sort() };
	} catch (error) {
		throw withSource(error, metadata);
	} finally {
		rmSync(scratch, { recursive: true, force: true });
	}
}

function mapPointer(issue, metadata) {
	if (issue.details.source) return;
	let pointer = issue.details.path;
	const [, category, id, ...suffix] = pointer.split('/');
	if (category && id && Array.isArray(metadata.manifest[category])) {
		const index = metadata.manifest[category].findIndex((item) => item?.id === id || item?.key === id);
		if (index !== -1) pointer = ['', category, index, ...suffix].join('/');
	}
	if (!id && issue.declaration && Array.isArray(metadata.manifest[category])) {
		const index = metadata.manifest[category].findIndex((item) => item?.id === issue.declaration
			|| item?.key === issue.declaration || item?.id + '@' + item?.major === issue.declaration);
		if (index !== -1) pointer += '/' + index;
	}
	while (pointer && !metadata.pointers.has(pointer)) pointer = pointer.slice(0, pointer.lastIndexOf('/'));
	issue.details.source = metadata.pointers.get(pointer);
	issue.details.recovery ??= 'Correct the indicated declaration and retry.';
}

function withSource(error, metadata) {
	if (error instanceof BuildFailure) {
		for (const issue of error.diagnostics) mapPointer(issue, metadata);
	}
	return error;
}

async function bundle(inputs, entry, name, browser, debug, behavior) {
	const output = path.join(inputs.root, '.golden-build', name);
	const result = await build({
		absWorkingDir: inputs.root, entryPoints: [entry], outfile: output, write: false, bundle: true,
		format: 'esm', platform: browser ? 'browser' : 'neutral', target: browser ? 'es2022' : 'es2020',
		mainFields: browser ? ['browser', 'module', 'main'] : ['module', 'main'], preserveSymlinks: true,
		legalComments: 'eof', minifyWhitespace: true, sourcemap: debug ? 'external' : false,
		logLevel: 'silent', tsconfigRaw: { compilerOptions: { useDefineForClassFields: true } },
		plugins: [{
			name: 'golden-source',
			setup(plugin) {
				plugin.onResolve({ filter: /^@golden\/sdk(?:\/|$)/ }, (args) => {
					if (browser || args.path !== '@golden/sdk') return { errors: [{ text: 'Use @golden/sdk only from the behavior module.' }] };
					return { path: SDK_ENTRY };
				});
				plugin.onResolve({ filter: /./ }, (args) => {
					if (args.kind !== 'entry-point' && path.isAbsolute(args.path)) {
						return { errors: [{ text: 'Source imports must use relative paths or installed package names.' }] };
					}
				});
				plugin.onLoad({ filter: /./ }, (args) => {
					const ext = path.extname(args.path);
					if (!Object.hasOwn(loaders, ext)) return { errors: [{ text: 'Include data assets explicitly instead of importing ' + ext + '.' }] };
					const trusted = within(SDK_ROOT, args.path);
					const contents = trusted ? readFileSync(args.path, 'utf8')
						: args.path === entry && behavior ? behavior : inputs.source(args.path);
					if (ext !== '.json') checkDynamicImports(inputs.root, args.path, contents);
					return { contents, loader: loaders[ext], resolveDir: path.dirname(args.path) };
				});
			}
		}]
	}).catch((error) => {
		if (!error.errors?.length) throw error;
		throw new BuildFailure(error.errors.map(({ text, location, detail }) => {
			const original = detail instanceof BuildFailure ? detail.diagnostics[0] : null;
			return diagnostic(original?.code ?? 'invalid_payload', original?.message ?? text, {
				source: original?.details.source ?? (location && {
					file: relativeName(inputs.root, location.file), line: location.line, column: location.column + 1
				}),
				recovery: original?.details.recovery ?? 'Use a resolvable local or installed module in the selected runtime.'
			});
		}));
	});

	const files = new Map();
	for (const file of result.outputFiles) {
		if (file.path === output) {
			checkBundle(inputs.root, entry, file.text);
			files.set(name, file.contents);
		} else if (file.path === output + '.map') {
			const map = JSON.parse(file.text);
			map.file = path.posix.basename(name);
			map.sources = map.sources.map((file, index) => {
				const source = path.resolve(path.dirname(output), file);
				if (source === entry && behavior) map.sourcesContent[index] = inputs.source(entry);
				return within(SDK_ROOT, source) ? '@golden/sdk/' + relativeName(SDK_ROOT, source) : relativeName(inputs.root, source);
			});
			files.set(name + '.map', Buffer.from(JSON.stringify(map)));
		} else {
			fail('unsupported', 'Each extension entry must bundle to one self-contained JavaScript module.');
		}
	}
	return files;
}

function checkDynamicImports(root, filename, source) {
	const file = ts.createSourceFile(filename, source, ts.ScriptTarget.ESNext, true);
	function visit(node) {
		if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword
			&& (node.arguments.length !== 1 || !ts.isStringLiteralLike(node.arguments[0]))) {
			fail('invalid_payload', 'Runtime import paths must be static.', {
				source: sourceLocation(root, file, node.getStart(file)),
				recovery: 'Use an ordinary static import or a literal import of a bundled module.'
			});
		}
		ts.forEachChild(node, visit);
	}
	visit(file);
}

function checkBundle(root, entry, source) {
	const file = ts.createSourceFile(entry, source, ts.ScriptTarget.ESNext, true, ts.ScriptKind.JS);
	function visit(node) {
		if (ts.isImportDeclaration(node) || (ts.isExportDeclaration(node) && node.moduleSpecifier)
			|| (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword
				|| (ts.isIdentifier(node.expression) && /^(?:require|__require\d*)$/.test(node.expression.text))))) {
			fail('invalid_payload', 'Runtime imports must be resolved at build time.', {
				source: { file: relativeName(root, entry), line: 1, column: 1 },
				recovery: 'Use an ordinary static import or a literal import of a bundled module.'
			});
		}
		ts.forEachChild(node, visit);
	}
	visit(file);
}

function typecheck(inputs, entries, browser, scratch, view = false) {
	const options = {
		strict: true, noEmit: true, target: browser ? ts.ScriptTarget.ES2022 : ts.ScriptTarget.ES2020,
		module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler, allowImportingTsExtensions: true,
		lib: view ? ['lib.es2022.d.ts', 'lib.webworker.d.ts']
			: browser ? ['lib.es2022.d.ts', 'lib.dom.d.ts', 'lib.dom.iterable.d.ts'] : ['lib.es2020.d.ts'],
		allowJs: true, checkJs: true, noUncheckedSideEffectImports: true, types: [],
		paths: view || !browser ? { '@golden/sdk': [path.join(SDK_ROOT, 'index.d.ts')] } : {}
	};
	const tsLib = path.dirname(ts.getDefaultLibFilePath(options));
	const host = ts.createCompilerHost(options);
	const { readFile, fileExists } = host;
	const trusted = (file) => [scratch, SDK_ROOT, tsLib].some((directory) => within(directory, file));
	host.getCurrentDirectory = () => inputs.root;
	host.fileExists = (file) => (trusted(file) || within(inputs.root, file)) && fileExists(file);
	host.readFile = (file) => (trusted(file) ? readFile(file) : within(inputs.root, file) ? inputs.source(file) : undefined);
	const program = ts.createProgram(entries, options, host);
	const issues = ts.getPreEmitDiagnostics(program);
	if (issues.length) {
		throw new BuildFailure(issues.map((issue) => diagnostic(
			'invalid_payload', 'TS' + issue.code + ' ' + ts.flattenDiagnosticMessageText(issue.messageText, '\n'), {
				source: sourceLocation(inputs.root, issue.file, issue.start),
				recovery: 'Correct the TypeScript against the selected contract declarations.'
			}
		)));
	}
}
