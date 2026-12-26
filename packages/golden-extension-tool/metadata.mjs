import ts from 'typescript';
import { schema } from '@golden/sdk';
import { BuildFailure, diagnostic, fail, sourceLocation } from './diagnostics.mjs';

const DERIVED = new Set(['format', 'sdkAbi', 'behavior', 'files']);
const LITERAL_FORM = 'Use a literal, a local const initialized with literal data, or a call to an SDK schema constructor.';
const MAX_VALUES = 32_768;
const MAX_DEPTH = 64;

/** Evaluates only the supported declarations. Handler bodies and module imports stay as syntax. */
export function extractMetadata(root, entry, text) {
	const file = ts.createSourceFile(entry, text, ts.ScriptTarget.ESNext, true, ts.ScriptKind.TS);
	const location = (node) => sourceLocation(root, file, node.getStart(file));
	if (file.parseDiagnostics.length) {
		throw new BuildFailure(file.parseDiagnostics.map((issue) => diagnostic(
			'invalid_payload', ts.flattenDiagnosticMessageText(issue.messageText, '\n'),
			{ source: sourceLocation(root, file, issue.start), recovery: 'Correct the TypeScript syntax.' }
		)));
	}
	const reject = (node, message, code = 'invalid_package') => fail(code, message, {
		source: location(node), recovery: LITERAL_FORM
	});

	const bindings = new Map();
	const marks = new Map();
	const namespaces = new Set();
	const definitions = [];
	for (const statement of file.statements) {
		if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)
			&& statement.moduleSpecifier.text === '@golden/sdk' && !statement.importClause?.isTypeOnly) {
			const imported = statement.importClause?.namedBindings;
			if (imported && ts.isNamespaceImport(imported)) namespaces.add(imported.name.text);
			if (imported && ts.isNamedImports(imported)) {
				for (const binding of imported.elements.filter((element) => !element.isTypeOnly)) {
					marks.set(binding.name.text, (binding.propertyName ?? binding.name).text);
				}
			}
		}
		if (ts.isVariableStatement(statement) && statement.declarationList.flags & ts.NodeFlags.Const) {
			for (const binding of statement.declarationList.declarations) {
				if (ts.isIdentifier(binding.name) && binding.initializer) bindings.set(binding.name.text, binding.initializer);
			}
		}
		if (ts.isExportAssignment(statement) && !statement.isExportEquals) definitions.push(statement);
	}
	const sdkName = (node) => {
		if (ts.isIdentifier(node)) return marks.get(node.text);
		if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression)
			&& namespaces.has(node.expression.text) && !node.questionDotToken) return node.name.text;
	};

	const declaration = definitions[0];
	if (definitions.length !== 1) reject(declaration ?? file, 'Export exactly one default defineExtension declaration.');
	const call = unwrap(declaration.expression);
	if (!ts.isCallExpression(call) || call.questionDotToken || sdkName(call.expression) !== 'defineExtension'
		|| call.arguments.length !== 1) {
		reject(call, 'The default export must call defineExtension imported from @golden/sdk.');
	}
	const definition = unwrap(call.arguments[0]);
	if (!ts.isObjectLiteralExpression(definition)) reject(definition, 'Pass a literal object to defineExtension.');

	let values = 0;
	const active = new Set();
	const pointers = new Map([['', location(definition)]]);
	function propertyKey(member) {
		if (!member.name || !(ts.isIdentifier(member.name) || ts.isStringLiteral(member.name))) {
			reject(member, 'Metadata keys must be literal names.');
		}
		return member.name.text;
	}

	function propertyValue(member, pointer, depth) {
		if (ts.isPropertyAssignment(member)) return evaluate(member.initializer, pointer, depth);
		if (ts.isShorthandPropertyAssignment(member) && !member.objectAssignmentInitializer) {
			return evaluate(member.name, pointer, depth);
		}
		reject(member, 'Metadata cannot contain a getter, method, or spread.');
	}

	function readProperties(object, pointer, depth, isDefinition = false) {
		const result = Object.create(null);
		const names = new Set();
		for (const member of object.properties) {
			const key = propertyKey(member);
			if (names.has(key)) reject(member, 'Duplicate metadata key ' + key + '.', 'conflict');
			names.add(key);
			const child = pointer + '/' + key.replaceAll('~', '~0').replaceAll('/', '~1');
			if (isDefinition && key === 'activate') {
				readActivation(member);
				activationProperty = member;
				continue;
			}
			if (isDefinition && DERIVED.has(key)) reject(member, 'The compiler derives ' + key + '.');
			result[key] = propertyValue(member, child, depth + 1);
		}
		return result;
	}

	function literalNumber(node) {
		const literal = ts.isPrefixUnaryExpression(node) ? -Number(node.operand.text) : Number(node.text);
		if (!Number.isFinite(literal) || (Number.isInteger(literal) && !Number.isSafeInteger(literal))) {
			reject(node, 'Metadata numbers must be finite and preserve their precision.');
		}
		return literal;
	}

	function evaluate(expression, pointer, depth) {
		values++;
		if (depth > MAX_DEPTH || values > MAX_VALUES) reject(expression, 'Metadata exceeds its declaration budget.');
		const node = unwrap(expression);
		pointers.set(pointer, location(node));
		if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return node.text;
		if (ts.isNumericLiteral(node) || (ts.isPrefixUnaryExpression(node) && node.operator === ts.SyntaxKind.MinusToken
			&& ts.isNumericLiteral(node.operand))) return literalNumber(node);
		if (node.kind === ts.SyntaxKind.TrueKeyword) return true;
		if (node.kind === ts.SyntaxKind.FalseKeyword) return false;
		if (node.kind === ts.SyntaxKind.NullKeyword) return null;
		if (ts.isArrayLiteralExpression(node)) {
			return node.elements.map((child, index) => evaluate(child, pointer + '/' + index, depth + 1));
		}
		if (ts.isObjectLiteralExpression(node)) return readProperties(node, pointer, depth);
		if (ts.isIdentifier(node)) {
			const binding = bindings.get(node.text);
			if (!binding) reject(node, 'Metadata identifier ' + node.text + ' must be a local initialized const.');
			if (active.has(binding)) reject(node, 'Metadata constants contain a cycle at ' + node.text + '.', 'cycle');
			active.add(binding);
			try {
				return evaluate(binding, pointer, depth + 1);
			} finally {
				active.delete(binding);
			}
		}
		if (ts.isCallExpression(node) && !node.questionDotToken && ts.isPropertyAccessExpression(node.expression)
			&& !node.expression.questionDotToken && sdkName(node.expression.expression) === 'schema') {
			const name = node.expression.name.text;
			if (Object.hasOwn(schema, name)) {
				return schema[name](...node.arguments.map((argument, index) => evaluate(argument, pointer + '/' + index, depth + 1)));
			}
		}
		reject(node, 'Metadata must be static. This expression would require evaluation.');
	}

	function readActivation(member) {
		const activator = ts.isMethodDeclaration(member) ? member
			: ts.isPropertyAssignment(member) ? unwrap(member.initializer) : null;
		if (!activator || !activator.body || activator.asteriskToken
			|| !(ts.isMethodDeclaration(activator) || ts.isArrowFunction(activator) || ts.isFunctionExpression(activator))) {
			reject(member, 'Declare activate as a method or a function literal.');
		}
	}

	let activationProperty;
	const { assets = [], ui = [], ...manifest } = readProperties(definition, '', 0, true);
	const blank = (start, end) => text.slice(start, end).replace(/[^\r\n]/g, ' ');
	// Preserve the handler's coordinates while keeping declaration data out of the behavior entry.
	const behavior = activationProperty && (
		text.slice(0, definition.getStart(file) + 1)
		+ blank(definition.getStart(file) + 1, activationProperty.getStart(file))
		+ text.slice(activationProperty.getStart(file), activationProperty.end)
		+ blank(activationProperty.end, definition.end - 1)
		+ text.slice(definition.end - 1)
	);
	return { manifest, assets, ui, behavior, pointers };
}

function unwrap(expression) {
	while (ts.isParenthesizedExpression(expression) || ts.isAsExpression(expression)
		|| ts.isSatisfiesExpression(expression) || ts.isTypeAssertionExpression(expression)) {
		expression = expression.expression;
	}
	return expression;
}
