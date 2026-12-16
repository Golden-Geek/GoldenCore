import type { ExtensionViewportInput, ExtensionViewportRenderer } from '@golden/sdk';

let last: ExtensionViewportInput | undefined;
let moves = 0;
let cancels = 0;
let monotonic = true;
const revisionSuffix = '';

const meter: ExtensionViewportRenderer = async ({ title, fields, interactions }) => {
	if (interactions.length) await new Promise((resolve) => setTimeout(resolve, 120));
	for (const sample of interactions) {
		if (sample.phase === 'begin') {
			moves = 0;
			monotonic = true;
		} else if (sample.phase === 'move') {
			moves += 1;
			monotonic &&= !last || sample.x >= last.x;
		} else if (sample.phase === 'cancel') {
			cancels += 1;
		}
		last = sample;
	}
	const gain = fields.gain;
	const report = last
		? ` | ${last.tool} ${last.phase} | moves ${moves} | ordered ${monotonic} | cancels ${cancels} | x ${last.x.toFixed(2)}`
		: ' | idle';
	const hit = { x: 0.2, y: 0.25, width: 0.25, height: 0.5 };
	return {
		text: `${title} · Gain ${gain && 'Float' in gain ? gain.Float : 'unavailable'} · ${Object.keys(fields).join(', ')}${report}${revisionSuffix}`,
		aspect: 1.6,
		overlays: [
			{ bounds: hit, tone: 'muted' },
			{
				bounds: { x: Math.min(last?.x ?? 0.3, 0.95), y: 0.4, width: 0.04, height: 0.1 },
				tone: 'accent'
			}
		],
		tools: [
			{ id: 'position', label: 'Position', hit, delivery: 'latest' },
			{ id: 'stroke', label: 'Stroke', hit, delivery: 'stroke' }
		],
		defaultTool: 'position'
	};
};

export default meter;
