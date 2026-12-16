export default {
	activate(ctx) {
		const call = async (input, call) => {
			try {
				const endpoint = await call.resources.openHttp(input.scope);
				const bytes = input.op === 'large' ? new Uint8Array(64 * 1024).fill(213)
					: input.body ? Uint8Array.from(input.body) : undefined;
				if (input.op === 'close') {
					await endpoint.close();
					await endpoint.request(bytes);
				}
				const reply = await endpoint.request(bytes);
				await endpoint.close();
				return `${reply.status}:${reply.body.length}:${reply.body[0] ?? 0}`;
			} catch (error) {
				return error.code ?? 'type';
			}
		};
		ctx.services.bind('read', call);
		ctx.services.bind('send', call);
	}
};
