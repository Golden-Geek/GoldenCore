import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { cp, mkdir } from 'node:fs/promises';
import path from 'node:path';

const [destination, kit, host] = process.argv.slice(2);
assert(destination && kit && host, 'Usage: node build-archives.mjs NEW_DIRECTORY AUTHOR_TOOL_DIRECTORY HOST_SDK');
const working = path.resolve(destination);
const cli = path.resolve(kit, 'node_modules/@golden/extension-tool/cli.mjs');
const hostSdk = path.resolve(host);
const toolchain = execFileSync('rustup', ['show', 'active-toolchain'], { encoding: 'utf8' }).trim().split(/\s/, 1)[0];
await mkdir(working);
for (const name of ['Cargo.toml', 'Cargo.lock', 'prepare.mjs', 'reference.txt', 'src']) {
	await cp(new URL(`./${name}`, import.meta.url), path.join(working, name), { recursive: name === 'src' });
}
const env = { ...process.env, RUSTUP_TOOLCHAIN: toolchain, CARGO_TARGET_DIR: path.join(working, 'target') };
const executable = path.join(env.CARGO_TARGET_DIR, 'debug', process.platform === 'win32' ? 'payload-audit.exe' : 'payload-audit');
const run = (binary, args) => execFileSync(binary, args, { cwd: working, env, stdio: 'inherit' });
for (const [version, features] of [['v1', []], ['v2', ['--features', 'revised']]]) {
	run('cargo', ['build', '--locked', ...features]);
	const source = `author-${version}`;
	run(process.execPath, ['prepare.mjs', executable, source]);
	run(process.execPath, [cli, 'pack', source, '--host', hostSdk, '--out', `audit-${version}.golden-extension`]);
}
