import { isDeepStrictEqual } from 'node:util';
import path from 'node:path';
import { schema } from '@golden/sdk';
import { fail } from './diagnostics.mjs';
import { readRegular, text } from './inputs.mjs';
import { native } from './native.mjs';

// The example uses a different owner for each decision. Read the actual
// publisher's signature from the archive without loading its behavior.
function readPublisher(starter, id, dependency, scratch) {
	const sdk = path.join(scratch, 'publisher');
	native(['publisher-sdk', dependency, sdk]);
	const file = readRegular(path.join(sdk, 'publisher.json'), 64 * 1024 * 1024, 'Publisher SDK');
	const { package: owner, version, contracts } = JSON.parse(text(file, 'Publisher SDK'));
	const leaf = starter === 'leaf';
	const name = owner + (leaf ? '.scale' : '.transform');
	const contract = contracts.find((item) => item.key === name + '@1');
	const bound = leaf ? 200 : 201;
	if (owner === id || !version.startsWith('1.') || !contract?.classes.includes('quickJs')
		|| contract.cardinality !== 'single' || !contract.participation.includes('provide')
		|| contract.contribution !== null
		|| !isDeepStrictEqual(contract.input, schema.document(schema.integer(-100, 100)))
		|| !isDeepStrictEqual(contract.output, schema.document(schema.integer(-bound, bound)))) {
		fail('invalid_contract', 'Choose a different package ID and supply the ' +
			(leaf ? 'composite' : 'publisher') + ' starter archive for ' + name + '@1.');
	}
	return { owner, name, key: contract.key };
}

const quote = JSON.stringify;

function publishes(id, scale) {
	const name = scale ? 'scale' : 'transform';
	const bound = scale ? 200 : 201;
	return `publishes: [{
    owner: ${quote(id)}, key: ${quote(id + '.' + name + '@1')}, minor: 0,
    documentation: "${scale ? 'Scale' : 'Transform'} an integer.",
    input: schema.document(schema.integer(-100, 100)),
    output: schema.document(schema.integer(-${bound}, ${bound})), contribution: null,
    participation: ["provide"], cardinality: "single", selection: "none",
    classes: ["quickJs"], permissions: [], defaultImplementation: null,
    budget: { maxInputBytes: 64, maxOutputBytes: 64, timeoutMs: 1000 },
    fallback: "rejectInvocation", preparation: "prepare", retirement: "cancel"
  }]`;
}

function provider(id, name, leaf) {
	if (leaf) return `permissions: [],
  contributes: [{ id: "double", contract: ${quote(name)}, major: 1, kind: "provide", handler: "double" }],
  activate(ctx) {
    ctx.features.bind("double", value => value * 2)
  }`;

	return `permissions: [],
  ${publishes(id, true)},
  contributes: [{
    id: "increment", contract: ${quote(name)}, major: 1, kind: "provide", handler: "increment",
    children: [{ input: "scale", contract: ${quote(id + '.scale@1')} }]
  }],
  activate(ctx) {
    ctx.features.bindComposite("increment", async (value, children) => {
      const selected = children.selected("scale")
      const scaled = selected === null ? value : await children.invoke("scale", selected, value)
      return scaled + 1
    })
  }`;
}

function consumer(id, key) {
	return `permissions: [{ kind: "service", scope: "calculate", required: true }],
  usesServices: [{ owner: ${quote(id)}, key: service, methods: ["calculate"] }],
  publishesServices: [{
    owner: ${quote(id)}, key: service, minor: 0, effect: "readOnly", cancellation: "cancel",
    methods: [{
      id: "calculate", handler: "calculate", scope: "calculate",
      budget: { maxInputBytes: 512, maxOutputBytes: 512, timeoutMs: 2000 },
      input: schema.document(schema.record([
        schema.field("route", schema.string(192)), schema.field("value", schema.integer(-100, 100)),
        schema.field("scale", schema.boolean())
      ])),
      output: schema.document(schema.taggedUnion("status", [
        schema.variant("ok", [schema.field("value", schema.integer(-201, 201))]),
        schema.variant("unavailable", []), schema.variant("choose-scale", [])
      ]))
    }]
  }],
  activate(ctx) {
    ctx.services.bind("calculate", async ({ route, value, scale }, { features }) => {
      const key = ${quote(key)}
      if (!features.candidates(key).includes(route)) return { status: "unavailable" }
      if (!scale) return { status: "ok", value: await features.invoke(key, value, route) }
      const options = features.childOptions(key, route, "scale")
      if (options.length !== 1) return { status: "choose-scale" }
      const result = await features.invokeComposite(key, route, value, [
        { input: "scale", handle: options[0].handle }
      ])
      return { status: "ok", value: result }
    })
  }`;
}

export function decisionStarter(starter, id, dependency, scratch) {
	const upstream = dependency && readPublisher(starter, id, dependency, scratch);
	const leaf = starter === 'leaf';
	const service = starter === 'consumer';
	const role = {
		publisher: 'Publish an integer transformation with no default provider.',
		composite: 'Increment a value after applying the selected scale provider, if any.',
		leaf: 'Double an integer for the scale decision.',
		consumer: 'Call an exact transform provider through a read-only service.'
	}[starter];
	const source = `import { defineExtension${leaf ? '' : ', schema'} } from "@golden/sdk"
${service ? '\nconst service = ' + quote(id + '.calculator@1') + '\n' : ''}
export default defineExtension({
  id: ${quote(id)}, name: ${quote('Integer ' + starter)}, version: "1.0.0",
  ${upstream ? `dependencies: [{ id: ${quote(upstream.owner)}, range: "^1.0.0" }],
  requires: [{ owner: ${quote(upstream.owner)}, id: ${quote(upstream.name)}, major: 1, minMinor: 0 }],
  ${service ? consumer(id, upstream.key) : provider(id, upstream.name, leaf)}`
		: 'permissions: [],\n  ' + publishes(id, false)}
})
`;
	const cases = leaf ? [{ id: 'scale-three', contribution: 'double', input: 3, expect: 6 }]
		: starter === 'composite' ? [{ id: 'increment-three', contribution: 'increment', input: 3, expect: 4 }]
			: undefined;
	const options = '--host host-sdk/sdk.json' + (upstream ? ' --dependency ../' + upstream.owner + '.golden-extension' : '');
	const archive = '../' + id + '.golden-extension';
	const guide = `# ${id}

${role}
${upstream ? '\nPlace the ' + upstream.owner + ' archive beside this project as shown below.\n' : ''}
\`\`\`sh
npm ci --offline --ignore-scripts
${cases ? 'golden_extension test . ' + options + '\n' : ''}golden_extension pack . --out ${archive} ${options}
golden_extension validate ${archive} ${options}
${leaf ? '' : 'golden_extension publisher-sdk ' + archive + ' ../' + id + '-sdk ' + options + '\n'}\`\`\`
${service ? `
Approve the calculate service scope. Invoke ${id}.calculator@1 method calculate
with a route such as studio.pipeline:increment, value 3 and scale true.
The result is 7 with one doubling provider. An absent or ambiguous scale
requires a new choice. Set scale to false to request increment alone.
` : ''}`;
	return { source, cases, guide };
}
