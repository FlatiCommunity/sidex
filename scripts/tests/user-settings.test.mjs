import assert from 'node:assert/strict';
import test from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
	stdin: {
		contents: `export { UserSettings } from './src/vs/platform/configuration/common/configurationModels.ts';
			export { URI } from './src/vs/base/common/uri.ts';
			export { extUri } from './src/vs/base/common/resources.ts';
			export { Event } from './src/vs/base/common/event.ts';
			export { NullLogService } from './src/vs/platform/log/common/log.ts';`,
		resolveDir: process.cwd(),
		loader: 'ts'
	},
	bundle: true,
	format: 'esm',
	platform: 'node',
	write: false
});
const { UserSettings, URI, extUri, Event, NullLogService } = await import(
	`data:text/javascript;base64,${Buffer.from(outputFiles[0].text).toString('base64')}`
);

test('settings reads follow the actual profile URI and reload external JSONC edits', async () => {
	const first = URI.file('/profiles/first/settings.json');
	const second = URI.file('/profiles/second/settings.json');
	const files = new Map([
		[first.toString(), '{ // user comment\n "editor.tabSize": 2, "custom.label": "Пример", }'],
		[second.toString(), '{ "editor.tabSize": 8 }']
	]);
	const fileService = {
		watch: () => ({ dispose() {} }),
		onDidFilesChange: Event.None,
		onDidRunOperation: Event.None,
		readFile: async resource => ({ value: Buffer.from(files.get(resource.toString())) })
	};
	const a = new UserSettings(first, {}, extUri, fileService, new NullLogService());
	const b = new UserSettings(second, {}, extUri, fileService, new NullLogService());
	try {
		const initial = await a.loadConfiguration();
		assert.equal(initial.getValue('editor.tabSize'), 2);
		assert.equal(initial.getValue('custom.label'), 'Пример');
		assert.equal((await b.loadConfiguration()).getValue('editor.tabSize'), 8);
		files.set(first.toString(), '{ "editor.tabSize": 4 }');
		assert.equal((await a.loadConfiguration()).getValue('editor.tabSize'), 4);
		assert.equal((await b.loadConfiguration()).getValue('editor.tabSize'), 8);
	} finally {
		a.dispose();
		b.dispose();
	}
});
