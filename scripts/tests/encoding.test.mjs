import test from 'node:test';
import assert from 'node:assert/strict';
import { build } from 'esbuild';

const { outputFiles } = await build({
	stdin: {
		contents: `export * from './src/vs/workbench/services/textfile/common/encoding.ts';
			export { VSBuffer, bufferToStream } from './src/vs/base/common/buffer.ts';
			export { consumeStream } from './src/vs/base/common/stream.ts';`,
		resolveDir: process.cwd(),
		loader: 'ts'
	},
	bundle: true,
	format: 'esm',
	platform: 'browser',
	write: false,
	logLevel: 'silent',
	define: { 'globalThis.__SIDEX_TAURI__': 'true' }
});
const { VSBuffer, bufferToStream, consumeStream, encodingExists, toEncodeReadable, toDecodeStream, detectEncodingFromBuffer } = await import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].text).toString('base64')}`);

test('Tauri bundles its legacy encoding codec and preserves UTF-8 BOM', async () => {
	assert.equal(await encodingExists('utf8bom'), true);
	assert.equal(await encodingExists('windows1251'), true);
	assert.equal(await encodingExists('not-a-real-encoding'), false);
	const text = 'Привет, SideX!';
	const chunks = [text];
	const encoded = await toEncodeReadable({ read: () => chunks.shift() ?? null }, 'utf8bom', { addBOM: true });
	const bytes = [];
	for (let chunk = encoded.read(); chunk !== null; chunk = encoded.read()) {
		bytes.push(chunk);
	}
	const buffer = VSBuffer.concat(bytes);
	assert.deepEqual([...buffer.buffer.slice(0, 3)], [0xef, 0xbb, 0xbf]);
	const result = await toDecodeStream(bufferToStream(buffer), {
		acceptTextOnly: true,
		guessEncoding: false,
		candidateGuessEncodings: [],
		overwriteEncoding: async encoding => encoding ?? 'utf8'
	});
	assert.equal(result.detected.encoding, 'utf8bom');
	assert.equal(await consumeStream(result.stream, parts => parts.join('')), text);
});

test('Tauri bundles the encoding detector', async () => {
	const buffer = VSBuffer.fromString('This is a longer UTF-8 sample: Привет мир, проверка определения кодировки.');
	const result = await detectEncodingFromBuffer({ buffer, bytesRead: buffer.byteLength }, true, ['utf8']);
	assert.equal(result.seemsBinary, false);
	assert.equal(result.encoding, 'utf8');
});
