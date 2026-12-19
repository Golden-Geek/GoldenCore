import type { ExtensionListing } from '../../generated/extension_contracts/ExtensionListing';

function searchWords(value: string) {
	return (
		value
			.normalize('NFKD')
			.replace(/\p{M}/gu, '')
			.toLowerCase()
			.match(/[\p{L}\p{N}]+/gu) ?? []
	);
}

export function extensionSearchIndex(id: string, releases: ExtensionListing[]) {
	return [
		...new Set(
			searchWords(
				releases.reduce((text, release) => {
					const { name, description, presentation } = release;
					return [
						text,
						name,
						description,
						presentation?.author,
						presentation?.summary,
						...(presentation?.tags ?? [])
					].join(' ');
				}, id)
			)
		)
	];
}

export const extensionSearchTerms = searchWords;

function nearMatch(term: string, word: string) {
	if (term.length < 3 || Math.abs(term.length - word.length) > 1) return false;
	let index = 0;
	while (index < term.length && term[index] === word[index]) index++;
	if (term.length < word.length) return term.slice(index) === word.slice(index + 1);
	if (term.length > word.length) return term.slice(index + 1) === word.slice(index);
	return (
		term.slice(index + 1) === word.slice(index + 1) ||
		(term[index] === word[index + 1] &&
			term[index + 1] === word[index] &&
			term.slice(index + 2) === word.slice(index + 2))
	);
}

export function extensionSearchScore(words: string[], terms: string[]) {
	let score = 0;
	for (const term of terms) {
		let best = 0;
		for (const word of words) {
			if (word === term) {
				best = 4;
				break;
			}
			if (word.startsWith(term)) best = Math.max(best, 3);
			else if (word.includes(term)) best = Math.max(best, 2);
			else if (!best && nearMatch(term, word)) best = 1;
		}
		if (!best) return -1;
		score += best;
	}
	return score;
}
