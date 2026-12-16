import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFile, cp, mkdir } from 'node:fs/promises';
import path from 'node:path';

const [destination, kit, host] = process.argv.slice(2);
assert(destination && kit && host, 'Usage: node build-archive.mjs NEW_DIRECTORY AUTHOR_TOOL_DIRECTORY HOST_SDK');
assert(process.platform === 'win32' && process.arch === 'x64', 'Color Surface targets Windows x64');
const working = path.resolve(destination);
const cli = path.resolve(kit, 'node_modules/@golden/extension-tool/cli.mjs');
const hostSdk = path.resolve(host);
const toolchain = execFileSync('rustup', ['show', 'active-toolchain'], { encoding: 'utf8' }).trim().split(/\s/, 1)[0];
await mkdir(working);
for (const name of ['Cargo.toml', 'Cargo.lock', 'extension.ts', 'src']) {
	await cp(new URL(`./${name}`, import.meta.url), path.join(working, name), { recursive: name === 'src' });
}
const env = { ...process.env, RUSTUP_TOOLCHAIN: toolchain, CARGO_TARGET_DIR: path.join(working, 'target') };
const run = (binary, args) => execFileSync(binary, args, { cwd: working, env, stdio: 'inherit' });
run('cargo', ['build', '--locked']);
await mkdir(path.join(working, 'payload'));
await copyFile(path.join(env.CARGO_TARGET_DIR, 'debug', 'color-surface.exe'), path.join(working, 'payload/color-surface.exe'));
run(process.execPath, [cli, 'pack', '.', '--host', hostSdk, '--out', 'color-surface.golden-extension']);
