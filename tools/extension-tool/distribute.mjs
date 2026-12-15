import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const golden = fileURLToPath(new URL('../../', import.meta.url));
const require = createRequire(import.meta.url);
const [archiveBin, testBin, outputArg, licenseFlag, nodeLicense] = process.argv.slice(2);
const windows = process.platform === 'win32';
const executableSuffix = windows ? '.exe' : '';
const nodeName = 'node' + executableSuffix;
const epoch = new Date('2000-01-01T00:00:00Z');
const toolchain = readJson(path.join(golden, 'tools/bootstrap/toolchain.json'));
const sdkRoot = path.join(golden, 'packages/golden-sdk');
const toolRoot = path.join(golden, 'packages/golden-extension-tool');
const tool = readJson(path.join(toolRoot, 'package.json'));
const sdk = readJson(path.join(sdkRoot, 'package.json'));

if (!(archiveBin && testBin && outputArg) || (licenseFlag && (licenseFlag !== '--node-license' || !nodeLicense))) {
	throw new Error('Pass the archive backend, author test backend, output directory and optional --node-license FILE.');
}
if (process.versions.node !== toolchain.node.version || !process.env.npm_execpath) {
	throw new Error('Run the packaging script through the pinned Node and npm toolchain.');
}
const destination = path.resolve(outputArg);
if (existsSync(destination)) throw new Error('The extension tool output directory must be new.');
const scratch = mkdtempSync(path.join(path.dirname(destination), '.golden-tool-'));
const bundle = path.join(scratch, 'bundle');
try {
	mkdirSync(bundle);
	const modules = path.join(bundle, 'node_modules');
	const installedTool = path.join(modules, '@golden/extension-tool');
	const installedSdk = path.join(modules, '@golden/sdk');
	mkdirSync(installedTool, { recursive: true });
	mkdirSync(installedSdk);
	for (const file of readdirSync(toolRoot).filter((file) => file.endsWith('.mjs') || ['package.json', 'README.md'].includes(file))) {
		copyFileSync(path.join(toolRoot, file), path.join(installedTool, file));
	}
	for (const file of [...sdk.files, 'package.json']) copyTree(path.join(sdkRoot, file), path.join(installedSdk, file));
	copyFileSync(path.join(golden, 'LICENSE'), path.join(installedSdk, 'LICENSE'));

	for (const dependency of ['typescript', 'esbuild']) {
		const manifest = require.resolve(dependency + '/package.json');
		if (readJson(manifest).version !== tool.dependencies[dependency]) throw new Error('Installed ' + dependency + ' differs from the tool lock.');
		copyTree(path.dirname(manifest), path.join(modules, dependency));
	}
	const platform = '@esbuild/' + process.platform + '-' + process.arch;
	const platformManifest = require.resolve(platform + '/package.json');
	if (readJson(platformManifest).version !== tool.dependencies.esbuild) throw new Error('The esbuild binary differs from the tool lock.');
	mkdirSync(path.join(modules, '@esbuild'));
	copyTree(path.dirname(platformManifest), path.join(modules, platform));

	const native = path.join(installedTool, 'bin');
	mkdirSync(native);
	copyFileSync(path.resolve(archiveBin), path.join(native, 'golden_extension_archive' + executableSuffix));
	copyFileSync(path.resolve(testBin), path.join(native, 'golden_extension_test' + executableSuffix));
	const kit = path.join(installedTool, 'kit');
	mkdirSync(kit);
	const packed = spawnSync(process.execPath, [
		process.env.npm_execpath, 'pack', installedSdk, '--offline', '--ignore-scripts', '--pack-destination', kit
	], { cwd: golden, encoding: 'utf8', windowsHide: true });
	if (packed.error || packed.status !== 0 || !existsSync(path.join(kit, 'golden-sdk-' + sdk.version + '.tgz'))) {
		throw new Error('Could not package the author SDK. ' + (packed.error?.message ?? packed.stderr));
	}
	copyFileSync(path.join(golden, 'LICENSE'), path.join(bundle, 'LICENSE'));
	if (nodeLicense) {
		mkdirSync(path.join(bundle, 'bin'));
		copyFileSync(process.execPath, path.join(bundle, 'bin', nodeName));
		copyFileSync(path.resolve(nodeLicense), path.join(bundle, 'NODE-LICENSE'));
	}
	writeLauncher(bundle, Boolean(nodeLicense));
	writeFileSync(path.join(bundle, 'toolchain.json'), JSON.stringify({
		node: toolchain.node.version, sdk: sdk.version, platform: process.platform, arch: process.arch, bundledNode: Boolean(nodeLicense)
	}, null, 2) + '\n');

	const files = entries(bundle).sort();
	const checksums = files.map((relative) => createHash('sha256')
		.update(readFileSync(path.join(bundle, relative))).digest('hex') + '  ' + relative).join('\n') + '\n';
	writeFileSync(path.join(bundle, 'SHA256SUMS'), checksums);
	normalize(bundle);
	renameSync(bundle, destination);
	console.log('Packaged ' + files.length + ' files in ' + destination);
} finally {
	rmSync(scratch, { recursive: true, force: true });
}

function readJson(file) {
	return JSON.parse(readFileSync(file, 'utf8'));
}

function copyTree(source, target) {
	const entry = lstatSync(source);
	if (entry.isFile()) {
		copyFileSync(source, target);
	} else if (entry.isDirectory()) {
		mkdirSync(target);
		for (const child of readdirSync(source).sort()) copyTree(path.join(source, child), path.join(target, child));
	} else {
		throw new Error('Tool payload inputs must be regular files or directories.');
	}
}

function writeLauncher(directory, includesNode) {
	const cli = 'node_modules/@golden/extension-tool/cli.mjs';
	if (windows) {
		const node = includesNode ? '"%~dp0bin\\node.exe"' : 'node.exe';
		const entry = '"%~dp0' + cli.replaceAll('/', '\\') + '"';
		writeFileSync(path.join(directory, 'golden_extension.cmd'),
			['@echo off', node + ' ' + entry + ' %*', 'exit /b %errorlevel%', ''].join('\r\n'));
	} else {
		const node = includesNode ? '"$bundle/bin/node"' : 'node';
		writeFileSync(path.join(directory, 'golden_extension'),
			['#!/bin/sh', 'bundle=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 2',
				'exec ' + node + ' "$bundle/' + cli + '" "$@"', ''].join('\n'));
	}
}

function entries(directory, prefix = '') {
	return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
		const relative = prefix + entry.name;
		return entry.isDirectory() ? entries(path.join(directory, entry.name), relative + '/') : [relative];
	});
}

function normalize(directory) {
	for (const entry of readdirSync(directory, { withFileTypes: true })) {
		const file = path.join(directory, entry.name);
		if (entry.isDirectory()) {
			normalize(file);
		} else {
			const executable = entry.name === 'golden_extension' || entry.name === 'esbuild' || entry.name === 'node'
				|| ['golden_extension_archive', 'golden_extension_test'].includes(entry.name);
			chmodSync(file, executable ? 0o755 : 0o644);
			utimesSync(file, epoch, epoch);
		}
	}
	chmodSync(directory, 0o755);
	utimesSync(directory, epoch, epoch);
}
