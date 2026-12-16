import type { Field, NamedSchema, PackedScalar, Schema, SchemaDocument, TaggedVariant } from './generated/wire.js';

type Data<T> = T extends object ? { readonly [K in keyof T]: Data<T[K]> } : T;
type Shape<K extends Schema['kind']> = Data<Extract<Schema, { kind: K }>>;
type Node = Data<Schema>;

/** Constructors for the data-only schema format checked by Golden. */
export const schema: {
	boolean(): Shape<'boolean'>;
	integer(min: number, max: number): Shape<'integer'>;
	number(min?: number | null, max?: number | null): Shape<'number'>;
	string(maxBytes: number): Shape<'string'>;
	enum(keys: readonly string[]): Shape<'enum'>;
	uuid(): Shape<'uuid'>;
	reference(targetType?: string | null): Shape<'reference'>;
	resource(className: string): Shape<'resource'>;
	record(fields: readonly Data<Field>[]): Shape<'record'>;
	taggedUnion(tag: string, variants: readonly Data<TaggedVariant>[]): Shape<'taggedUnion'>;
	list(item: Node, maxItems: number, minItems?: number): Shape<'list'>;
	packedArray(element: PackedScalar, maxItems: number, minItems?: number): Shape<'packedArray'>;
	named(id: string): Shape<'named'>;
	field(name: string, value: Node, required?: boolean): Data<Field>;
	variant(id: string, fields: readonly Data<Field>[]): Data<TaggedVariant>;
	definition(id: string, value: Node): Data<NamedSchema>;
	document(root: Node, definitions?: readonly Data<NamedSchema>[]): Data<SchemaDocument>;
};
