import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';

mkdirSync('dist', { recursive: true });

const compilation = spawnSync(
	'rustc',
	[
		'--edition=2024',
		'--target=wasm32-unknown-unknown',
		'--crate-type=cdylib',
		'-C',
		'opt-level=s',
		'-C',
		'strip=symbols',
		'guest.rs',
		'-o',
		'dist/guest.wasm'
	],
	{ stdio: 'inherit' }
);
if (compilation.error) throw compilation.error;
if (compilation.status !== 0) process.exit(compilation.status ?? 1);
copyFileSync('extension.json', 'dist/extension.json');
