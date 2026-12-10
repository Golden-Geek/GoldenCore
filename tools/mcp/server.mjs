import { McpServer } from '@modelcontextprotocol/sdk/server/mcp.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { z } from 'zod';
import { connectHost } from './host.mjs';
import metadata from './package.json' with { type: 'json' };

/** Product entry points register additional named tools against the same Golden session. */
export async function serve({ name = 'golden', port = 7010, register } = {}) {
	const server = new McpServer({ name, version: metadata.version });
	const host = connectHost(process.env.GOLDEN_HOST_URL ?? `http://127.0.0.1:${port}`);
	function tool(name, description, schema, readOnly, run) {
		server.registerTool(
			name,
			{
				description,
				inputSchema: z.strictObject(schema),
				annotations: { readOnlyHint: readOnly }
			},
			async (args, { signal }) => {
				const result = await run(args, signal);
				return { content: [{ type: 'text', text: JSON.stringify(result) }] };
			}
		);
	}
	const nodeId = z.int().nonnegative();
	tool(
		'golden_list_nodes',
		'Browse live graph nodes. Filter by exact node type or list a subtree. IDs are local to the current project.',
		{
			root: nodeId.optional(),
			depth: z.int().min(0).max(64).default(1),
			node_type: z.string().optional(),
			offset: z.int().nonnegative().default(0),
			limit: z.int().min(1).max(200).default(50)
		},
		true,
		async ({ root, depth, node_type, offset, limit }, signal) => {
			const scope = root === undefined ? 'wholeGraph' : { subtree: { root, max_depth: depth } };
			const snapshot = await host.snapshot(scope, signal);
			const nodes = snapshot.nodes.filter((node) => !node_type || node.node_type === node_type);
			return {
				project_generation: snapshot.project_generation,
				history: snapshot.history,
				total: nodes.length,
				nodes: nodes
					.slice(offset, offset + limit)
					.map(({ node_id, uuid, decl_id, node_type, meta }) => ({
						node_id,
						uuid,
						decl_id,
						node_type,
						label: meta.label
					}))
			};
		}
	);
	tool(
		'golden_get_node',
		'Inspect a node, its child IDs, and any typed parameter value and constraints.',
		{
			node: nodeId
		},
		true,
		async ({ node }, signal) => {
			const snapshot = await host.snapshot({ subtree: { root: node, max_depth: 0 } }, signal);
			const found = snapshot.nodes.find((item) => item.node_id === node);
			if (!found) throw new Error(`No live node with ID ${node}`);
			return found;
		}
	);
	tool(
		'golden_set_parameter',
		'Set a parameter using the tagged value shape from golden_get_node, e.g. {"Float":0.5}.',
		{
			node: nodeId,
			value: z.record(z.string(), z.json())
		},
		false,
		({ node, value }, signal) =>
			host.intent({ kind: 'setParam', node, value, behaviour: 'Append' }, signal)
	);
	for (const action of ['undo', 'redo']) {
		tool(
			'golden_' + action,
			`${action === 'undo' ? 'Undo' : 'Redo'} one step in the active project history.`,
			{},
			false,
			(_, signal) => host.intent({ kind: action }, signal)
		);
	}
	register?.({ tool, host, z });
	process.stdin.once('end', async () => {
		await server.close();
		await host.close().catch((error) => console.error(error.message));
	});
	await server.connect(new StdioServerTransport());
}

if (import.meta.main) await serve();
