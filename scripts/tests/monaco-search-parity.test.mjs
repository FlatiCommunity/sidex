import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import test from 'node:test';
import { build } from 'esbuild';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const fixtures = JSON.parse(await fs.readFile(new URL('../../crates/sidex-text/tests/fixtures/monaco-search.json', import.meta.url), 'utf8'));

// Use the exact search and replacement algorithms shipped in SideX. The small
// adapter provides the model's line/offset contract without starting a workbench.
const bundle = await build({
    stdin: {
        contents: "export { TextModelSearch, SearchParams } from './src/vs/editor/common/model/textModelSearch.ts'; export { Range } from './src/vs/editor/common/core/range.ts'; export { Position } from './src/vs/editor/common/core/position.ts'; export { parseReplaceString } from './src/vs/editor/contrib/find/browser/replacePattern.ts';",
        resolveDir: root,
        loader: 'ts',
    },
    bundle: true,
    write: false,
    platform: 'node',
    format: 'esm',
    logLevel: 'silent',
});
const { TextModelSearch, SearchParams, Range, Position, parseReplaceString } = await import('data:text/javascript;base64,' + Buffer.from(bundle.outputFiles[0].contents).toString('base64'));

function model(text) {
    const eol = text.includes('\r\n') ? '\r\n' : '\n';
    const lines = text.split(/\r\n|\r|\n/);
    const starts = [0];
    for (let i = 0; i < lines.length - 1; i++) starts.push(starts[i] + lines[i].length + eol.length);
    const offset = p => starts[p.lineNumber - 1] + p.column - 1;
    return {
        getEOL: () => eol,
        getLineCount: () => lines.length,
        getLineContent: line => lines[line - 1],
        getLineMaxColumn: line => lines[line - 1].length + 1,
        getOffsetAt: offset,
        getPositionAt(index) {
            let line = 0;
            while (line + 1 < lines.length && starts[line + 1] <= index) line++;
            return new Position(line + 1, Math.min(lines[line].length, index - starts[line]) + 1);
        },
        getValueInRange(range) {
            return text.slice(offset(range.getStartPosition()), offset(range.getEndPosition())).replace(/\r\n|\r/g, '\n');
        },
    };
}

for (const fixture of fixtures) {
    test('Monaco search oracle: ' + fixture.name, () => {
        const document = model(fixture.text);
        const params = new SearchParams(fixture.pattern, !!fixture.regex, true, fixture.separators ?? null);
        const last = document.getLineCount();
        const range = new Range(...(fixture.scope ?? [1, 1, last, document.getLineMaxColumn(last)]));
        let matches;
        if (fixture.mode === 'next' || fixture.mode === 'previous') {
            const method = fixture.mode === 'next' ? 'findNextMatch' : 'findPreviousMatch';
            const hit = TextModelSearch[method](document, params, new Position(...fixture.cursor), true);
            matches = hit ? [hit] : [];
        } else {
            matches = TextModelSearch.findMatches(document, params, range, true, 999);
        }
        if (fixture.mode === 'replace') {
            let actual = fixture.text;
            for (const match of [...matches].reverse()) {
                const replacement = (fixture.regex ? parseReplaceString(fixture.replacement).buildReplaceString(match.matches) : fixture.replacement).replace(/\r\n|\r|\n/g, document.getEOL());
                actual = actual.slice(0, document.getOffsetAt(match.range.getStartPosition())) + replacement + actual.slice(document.getOffsetAt(match.range.getEndPosition()));
            }
            assert.equal(actual, fixture.expectedText);
            return;
        }
        assert.deepEqual(matches.map(match => ({
            range: [match.range.startLineNumber, match.range.startColumn, match.range.endLineNumber, match.range.endColumn],
            groups: match.matches.map(group => group ?? ''),
        })), fixture.expected);
    });
}
