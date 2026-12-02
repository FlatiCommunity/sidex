import assert from 'node:assert/strict';
import test from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
	stdin: {
		contents: `export { ExplorerIgnoreFiles } from './src/vs/workbench/contrib/files/common/explorerIgnoreFiles.ts';
			export { URI } from './src/vs/base/common/uri.ts';
			export { extUri, extUriIgnorePathCase } from './src/vs/base/common/resources.ts';
			export { FileChangesEvent, FileChangeType } from './src/vs/platform/files/common/files.ts';`,
		resolveDir: process.cwd(),
		loader: 'ts'
	},
	bundle: true,
	format: 'esm',
	platform: 'node',
	write: false
});
const { ExplorerIgnoreFiles, URI, extUri, extUriIgnorePathCase, FileChangesEvent, FileChangeType } = await import(
	`data:text/javascript;base64,${Buffer.from(outputFiles[0].text).toString('base64')}`
);

const uri = path => URI.from({ scheme: 'file', path });
const tick = () => new Promise(resolve => setImmediate(resolve));

function fixture(ignoreCase = false) {
	const pending = [];
	let notifications = 0;
	const tracker = new ExplorerIgnoreFiles(
		{
			readFile: resource => new Promise((resolve, reject) => pending.push({ resource, resolve, reject })),
			hasCapability: () => !ignoreCase
		},
		ignoreCase ? extUriIgnorePathCase : extUri,
		() => notifications++
	);
	const complete = (index, content) => pending[index].resolve({ value: Buffer.from(content) });
	const change = (...changes) =>
		tracker.onFilesChanged(
			new FileChangesEvent(
				changes.map(([path, type]) => ({ resource: uri(path), type })),
				ignoreCase
			)
		);
	return { tracker, pending, complete, change, count: () => notifications };
}

test('duplicate discovery and out-of-order saves keep only the latest ignore rules', async () => {
	const { tracker, pending, complete, change, count } = fixture(true);
	const initial = tracker.read(uri('/workspace/.gitignore'));
	await tracker.read(uri('/WORKSPACE/.gitignore'));
	assert.equal(pending.length, 1);
	change(['/workspace/.gitignore', FileChangeType.UPDATED]);
	complete(1, 'new.txt');
	await tick();
	complete(0, 'old.txt');
	await initial;
	assert.equal(count(), 1);
	assert.equal(tracker.isIgnored(uri('/workspace/NEW.TXT'), false), true);
	assert.equal(tracker.isIgnored(uri('/workspace/old.txt'), false), false);
});

test('late ancestors reconnect nested matchers and their deletion restores visibility', async () => {
	const { tracker, complete, change, count } = fixture();
	const child = tracker.read(uri('/workspace/nested/.gitignore'));
	complete(0, '!keep.txt\nchild.txt');
	await child;
	const parent = tracker.read(uri('/workspace/.gitignore'));
	complete(1, '*.txt');
	await parent;
	assert.equal(tracker.isIgnored(uri('/workspace/nested/hidden.txt'), false), true);
	assert.equal(tracker.isIgnored(uri('/workspace/nested/keep.txt'), false), false);
	assert.equal(tracker.isIgnored(uri('/workspace/nested/child.txt'), false), true);
	change(['/workspace/.gitignore', FileChangeType.DELETED]);
	assert.equal(count(), 3);
	assert.equal(tracker.isIgnored(uri('/workspace/nested/hidden.txt'), false), false);
	assert.equal(tracker.isIgnored(uri('/workspace/nested/child.txt'), false), true);
});

test('deletion or root disposal invalidates pending reads and batches removal notifications', async () => {
	const { tracker, complete, change, count } = fixture();
	const root = tracker.read(uri('/workspace/.gitignore'));
	complete(0, 'root.txt');
	await root;
	const nested = tracker.read(uri('/workspace/nested/.gitignore'));
	complete(1, 'nested.txt');
	await nested;
	const pending = tracker.read(uri('/workspace/nested/deeper/.gitignore'));
	change(['/workspace/.gitignore', FileChangeType.DELETED], ['/workspace/nested', FileChangeType.DELETED]);
	complete(2, 'stale.txt');
	await pending;
	assert.equal(count(), 3);
	assert.equal(tracker.isIgnored(uri('/workspace/nested/deeper/stale.txt'), false), false);
	const after = tracker.read(uri('/workspace/.gitignore'));
	tracker.dispose();
	complete(3, 'disposed.txt');
	await after;
	assert.equal(count(), 3);
	assert.equal(tracker.isIgnored(uri('/workspace/disposed.txt'), false), false);
});
