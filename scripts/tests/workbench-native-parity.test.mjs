import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';

async function loadClass(
	path,
	name,
	dependencies,
	requireModule = () => {
		throw new Error('Unexpected import');
	}
) {
	const source = ts.createSourceFile(
		path,
		await readFile(new URL(`../../${path}`, import.meta.url), 'utf8'),
		ts.ScriptTarget.Latest,
		true
	);
	const declaration = source.statements.find(node => ts.isClassDeclaration(node) && node.name?.text === name);
	assert.ok(declaration, `Missing production class ${name}`);
	const { outputText } = ts.transpileModule(declaration.getText(source), {
		compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, experimentalDecorators: true }
	});
	return new Function('exports', 'require', ...Object.keys(dependencies), `${outputText}\nreturn ${name};`)(
		{},
		requireModule,
		...Object.values(dependencies)
	);
}

test('workbench text search forwards whole-word options and uses native UTF-16 ranges', async () => {
	const calls = [];
	const Provider = await loadClass(
		'src/vs/workbench/services/search/browser/tauriSearchService.ts',
		'TauriSearchProvider',
		{
			Disposable: class {},
			URI: { file: path => ({ path }) },
			SearchRange: class {
				constructor(...range) {
					this.range = range;
				}
			},
			invoke: async (command, args) => {
				calls.push({ command, args });
				return [{ path: 'C:/project/file.txt', line_number: 1, line_content: '🐈 cat', column: 3, match_length: 3 }];
			}
		}
	);
	const provider = new Provider({ error: error => assert.fail(error) });
	for (const isWordMatch of [true, false]) {
		const result = await provider.textSearch({
			folderQueries: [{ folder: { fsPath: 'C:/project' } }],
			contentPattern: { pattern: 'cat', isWordMatch }
		});
		assert.equal(calls.at(-1).command, 'search_text');
		assert.equal(calls.at(-1).args.options.whole_word, isWordMatch);
		assert.deepEqual(result.results[0].results[0].rangeLocations[0].source.range, [0, 3, 0, 6]);
	}
});

test('reveal action has all three menus, only invokes native code for unique local paths, and reports failures', async () => {
	const calls = [],
		warnings = [],
		errors = [];
	const notificationService = { warn: text => warnings.push(text), error: text => errors.push(text) };
	const tokens = Object.fromEntries(
		['INotificationService', 'IListService', 'IEditorService', 'IEditorGroupsService', 'IExplorerService'].map(name => [
			name,
			Symbol(name)
		])
	);
	let desktop = true;
	let selected = [];
	const Reveal = await loadClass(
		'src/vs/workbench/contrib/files/browser/fileActions.ts',
		'RevealInOSAction',
		{
			...tokens,
			Action2: class {
				constructor(desc) {
					this.desc = desc;
				}
			},
			MenuId: { ExplorerContext: 'explorer', OpenEditorsContext: 'openEditors', EditorTitleContext: 'editorTitle' },
			isWindows: true,
			isMacintosh: false,
			nls: { localize2: (_key, value) => ({ value, original: value }), localize: (_key, value) => value },
			Categories: { File: 'File' },
			ResourceContextKey: { Scheme: { isEqualTo: scheme => scheme } },
			Schemas: { file: 'file' },
			EditorContextKeys: { focus: { toNegated: () => 'noEditorFocus' } },
			KeybindingWeight: { WorkbenchContrib: 100 },
			KeyMod: { CtrlCmd: 2048, Alt: 512, Shift: 1024 },
			KeyCode: { KeyR: 48 },
			getMultiSelectedResources: () => selected,
			basename: path => path.split('/').at(-1),
			getErrorMessage: String
		},
		name => {
			assert.equal(name, '@tauri-apps/api/core');
			return {
				isTauri: () => desktop,
				invoke: async (command, args) => {
					calls.push([command, args.path]);
					if (args.path.endsWith('missing.txt')) throw Error('missing');
				}
			};
		}
	);
	const action = new Reveal();
	assert.deepEqual(
		action.desc.menu.map(menu => [menu.id, menu.when]),
		[
			['explorer', 'file'],
			['openEditors', 'file'],
			['editorTitle', 'file']
		]
	);
	const accessor = { get: token => (token === tokens.INotificationService ? notificationService : {}) };
	const local = { scheme: 'file', fsPath: 'C:/project/example.txt' };
	const remote = { scheme: 'vscode-remote', fsPath: '/project/example.txt' };
	selected = [local, local, remote, { scheme: 'file', fsPath: 'C:/project/missing.txt' }];
	await action.run(accessor);
	assert.deepEqual(calls, [
		['show_item_in_folder', local.fsPath],
		['show_item_in_folder', 'C:/project/missing.txt']
	]);
	assert.equal(errors.length, 1);
	selected = [remote];
	await action.run(accessor);
	assert.equal(warnings.length, 1);
	desktop = false;
	selected = [local];
	await action.run(accessor);
	assert.equal(warnings.length, 2);
	assert.equal(calls.length, 2);
});
