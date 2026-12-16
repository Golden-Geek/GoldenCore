/** Constructors for the data-only schema format checked by Golden. */
export const schema = /* @__PURE__ */ Object.freeze({
	boolean: () => ({ kind: 'boolean' }),
	integer: (min, max) => ({ kind: 'integer', min, max }),
	number: (min = null, max = null) => ({ kind: 'number', min, max }),
	string: (maxBytes) => ({ kind: 'string', maxBytes }),
	enum: (keys) => ({ kind: 'enum', keys }),
	uuid: () => ({ kind: 'uuid' }),
	reference: (targetType = null) => ({ kind: 'reference', targetType }),
	resource: (className) => ({ kind: 'resource', class: className }),
	record: (fields) => ({ kind: 'record', fields }),
	taggedUnion: (tag, variants) => ({ kind: 'taggedUnion', tag, variants }),
	list: (item, maxItems, minItems = 0) => ({ kind: 'list', item, maxItems, minItems }),
	packedArray: (element, maxItems, minItems = 0) => ({ kind: 'packedArray', element, maxItems, minItems }),
	named: (id) => ({ kind: 'named', id }),
	field: (name, value, required = true) => ({ name, schema: value, required }),
	variant: (id, fields) => ({ id, fields }),
	definition: (id, value) => ({ id, schema: value }),
	document: (root, definitions = []) => ({ root, definitions })
});
