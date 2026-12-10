// The ordinary Golden UI host owns authorization, validation and edit history.
export function connectHost(endpoint) {
	const base = new URL(endpoint);
	if (
		!['http:', 'https:'].includes(base.protocol) ||
		base.username ||
		base.password ||
		base.pathname !== '/' ||
		base.search ||
		base.hash
	) {
		throw new Error('GOLDEN_HOST_URL must be an HTTP(S) origin');
	}
	let session;

	async function post(route, body, token, signal) {
		const timeout = AbortSignal.timeout(15000);
		let response;
		try {
			response = await fetch(new URL('/api/ui/' + route, base), {
				method: 'POST',
				redirect: 'error',
				signal: signal ? AbortSignal.any([timeout, signal]) : timeout,
				headers: {
					'Content-Type': 'application/json',
					...(token && { Authorization: 'Bearer ' + token })
				},
				body: JSON.stringify(body)
			});
		} catch (error) {
			throw new Error(`Golden host ${base.origin}, ${route}: ${error.message}`, { cause: error });
		}
		if (!response.ok) {
			const detail = (await response.text()).slice(0, 512);
			throw Object.assign(
				new Error(`Golden ${route} returned HTTP ${response.status}: ${detail}`),
				{
					status: response.status
				}
			);
		}
		if (response.status !== 204) return response.json();
	}

	async function bootstrap() {
		const { token } = await post('session', {
			capabilities: { observe: true, author: true, project_files: false, scripts: false }
		});
		if (!token) throw new Error('Golden returned an empty session credential');
		return token;
	}

	async function request(route, body, signal) {
		const current = (session ??= bootstrap());
		let token;
		try {
			token = await current;
			return await post(route, body, token, signal);
		} catch (error) {
			// A later call can open a fresh session. Never replay a failed edit.
			if (session === current && (!token || error.status === 401)) session = undefined;
			throw error;
		}
	}

	return {
		snapshot: (scope, signal) => request('snapshot', { scope }, signal),
		async intent(intent, signal) {
			const ack = await request('intent', intent, signal);
			if (!ack.success)
				throw new Error(ack.error_message || ack.error_code || 'Golden rejected the edit');
			return ack;
		},
		async close() {
			const current = session;
			session = undefined;
			if (current) await post('session/revoke', {}, await current);
		}
	};
}
