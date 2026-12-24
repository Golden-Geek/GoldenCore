import type { ExtensionManagerRequest } from '../../generated/extension_contracts/ExtensionManagerRequest';
import type { InstallPlanItem } from '../../generated/extension_contracts/InstallPlanItem';
import type { InstallPlanReview } from '../../generated/extension_contracts/InstallPlanReview';
import type { PermissionScope } from '../../generated/extension_contracts/PermissionScope';

export type Commit = Extract<ExtensionManagerRequest, { kind: 'commitPlan' }>;
export type Branch = { item: InstallPlanItem; children: Branch[] };

// Expand each node once. A shared node lists all incoming edges in its own row.
export function reviewTree(review: InstallPlanReview) {
	const pending = new Map(review.items.map((item) => [item.selection.package, item]));
	const children = new Map<string, string[]>();
	// Input is provider-first. Visit consumers first so an indirect path is
	// visible even when the requested package also needs its provider directly.
	for (const item of [...review.items].reverse()) {
		for (const parent of Object.keys(item.requiredBy)) {
			const list = children.get(parent) ?? [];
			list.push(item.selection.package);
			children.set(parent, list);
		}
	}
	function branch(id: string): Branch[] {
		const item = pending.get(id);
		if (!item) return [];
		pending.delete(id);
		return [{ item, children: (children.get(id) ?? []).flatMap(branch) }];
	}
	return [
		...branch(review.target),
		...review.items.filter((item) => item.direct).flatMap((item) => branch(item.selection.package)),
		...[...pending.keys()].flatMap(branch)
	];
}

export function choice(item: InstallPlanItem, scope?: PermissionScope) {
	return JSON.stringify([item.selection.package, item.selection.digest, scope?.kind, scope?.scope]);
}

export function granted(item: InstallPlanItem, scope: PermissionScope) {
	return item.approved.some((p) => p.kind === scope.kind && p.scope === scope.scope);
}

export function permissions(review: InstallPlanReview, item: InstallPlanItem) {
	const helper = review.helpers.find(
		(h) =>
			h.selection.package === item.selection.package && h.selection.digest === item.selection.digest
	);
	return item.permissions.filter(
		(p) => p.kind !== 'nativeHelper' || p.scope === helper?.target.variant
	);
}

export function decide(review: InstallPlanReview, selected: readonly string[]) {
	const accepted = new Set(selected);
	const request: Commit = { kind: 'commitPlan', plan: review.plan, approvals: [], native: [] };
	let missing = 0;
	for (const item of review.items) {
		const reenable = item.manuallyDisabled && accepted.has(choice(item));
		if (item.manuallyDisabled && !reenable) missing++;
		const grants: PermissionScope[] = [];
		for (const need of permissions(review, item)) {
			if (granted(item, need)) continue;
			if (!accepted.has(choice(item, need))) {
				if (need.required) missing++;
				continue;
			}
			if (need.kind === 'nativeHelper') {
				const helper = review.helpers.find(
					(h) =>
						h.selection.package === item.selection.package &&
						h.selection.digest === item.selection.digest &&
						h.target.variant === need.scope
				);
				if (helper) request.native.push(helper);
			} else {
				grants.push({ kind: need.kind, scope: need.scope });
			}
		}
		request.approvals.push({ selection: item.selection, grants, reenable });
	}
	return { missing, request: missing ? null : request };
}

export function formatSize(bytes: number) {
	if (bytes < 1024) return bytes + ' B';
	if (bytes < 1048576) return (bytes / 1024).toFixed(1) + ' KiB';
	return (bytes / 1048576).toFixed(1) + ' MiB';
}
