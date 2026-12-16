import type { ExtensionViewRenderer } from '@golden/sdk';

const blocked = new Promise<boolean>((resolve) => {
	const timeout = setTimeout(() => resolve(false), 600);
	self.addEventListener('securitypolicyviolation', () => {
		clearTimeout(timeout);
		resolve(true);
	}, { once: true });
	void fetch('http://127.0.0.1:39101/extension-view-probe').catch(() => undefined);
});

const meter: ExtensionViewRenderer = async ({ title, fields }) => {
	const gain = fields.gain;
	return `${title} · Gain ${gain && 'Float' in gain ? gain.Float : 'unavailable'} · ${Object.keys(fields).join(', ')} · ${await blocked ? 'worker network blocked' : 'worker network policy missing'}`;
};

export default meter;
