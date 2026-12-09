// The extra launch arguments (issue #74): the field's text rule, in ui/js/extraargs.js. The rules mirror the backend's
// (plinth-engines `types::extra_args`), which refuses a start; this checks the same list from the other side so the
// refusal is said where the text was typed. Run: node --test tools/test-extra-args.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const source = readFileSync(path.join(here, '..', 'ui/js/extraargs.js'), 'utf8');
const { parseExtraArgs, formatExtraArgs, EXTRA_MAX, EXTRA_MAX_CHARS } = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));

test('whitespace separates one element per argument', () => {
  assert.deepEqual(parseExtraArgs('').args, []);
  assert.deepEqual(parseExtraArgs('   ').args, []);
  assert.deepEqual(parseExtraArgs('--temp 0.7   -n 512').args, ['--temp', '0.7', '-n', '512']);
  assert.deepEqual(parseExtraArgs('--temp=0.7').args, ['--temp=0.7']);
});

test('quotes group one element, contents verbatim', () => {
  assert.deepEqual(parseExtraArgs('--prompt "a b c"').args, ['--prompt', 'a b c']);
  assert.deepEqual(parseExtraArgs("--prompt 'a b'").args, ['--prompt', 'a b']);
  assert.deepEqual(parseExtraArgs('--log-file "D:\\my logs\\llama.log"').args, ['--log-file', 'D:\\my logs\\llama.log']);
  assert.deepEqual(parseExtraArgs('--log-file D:\\\\logs\\\\llama.log').args, ['--log-file', 'D:\\logs\\llama.log']);
});

test('an unterminated quote is refused, never guessed', () => {
  assert.equal(parseExtraArgs('--prompt "abc').error, 'extra.unterminated_quote');
  assert.equal(parseExtraArgs("--prompt 'abc").error, 'extra.unterminated_quote');
});

test('shell characters and control characters are refused whole', () => {
  for (const bad of ['a&b', 'a|b', 'a<b', 'a>b', '100%', 'a^b']) {
    const r = parseExtraArgs(`--x ${bad}`);
    assert.ok(r.error, `${JSON.stringify(bad)} must be refused`);
  }
  assert.equal(parseExtraArgs('--x a&b').error, 'extra.shell');
  assert.equal(parseExtraArgs('--x a&b').ch, '&');
  // a newline in typed text is whitespace (it separates, it cannot be smuggled into one element)
  assert.deepEqual(parseExtraArgs('--x a\nb').args, ['--x', 'a', 'b']);
  // a quoted space is one argument and fine; a Windows path is fine
  assert.deepEqual(parseExtraArgs('--x "a b"').args, ['--x', 'a b']);
  assert.deepEqual(parseExtraArgs('-m D:\\models\\a.gguf').args, ['-m', 'D:\\models\\a.gguf']);
});

test('caps: at most 64 arguments of at most 512 characters, none empty', () => {
  assert.equal(parseExtraArgs('x '.repeat(EXTRA_MAX + 1)).error, 'extra.too_many');
  assert.equal(parseExtraArgs('x'.repeat(EXTRA_MAX_CHARS + 1)).error, 'extra.too_long');
  assert.equal(parseExtraArgs("''").error, 'extra.empty');
  assert.equal(parseExtraArgs('""').error, 'extra.empty');
  // exactly at the caps is allowed
  assert.equal(parseExtraArgs('x '.repeat(EXTRA_MAX)).args.length, EXTRA_MAX);
  assert.equal(parseExtraArgs('x'.repeat(EXTRA_MAX_CHARS)).args[0].length, EXTRA_MAX_CHARS);
});

test('formatExtraArgs round-trips through parseExtraArgs', () => {
  const cases = [[], ['--temp', '0.7'], ['--prompt', 'a b c'], ['D:\\my logs\\a.log', '-n', '512']];
  for (const args of cases) {
    assert.deepEqual(parseExtraArgs(formatExtraArgs(args)).args, args, formatExtraArgs(args));
  }
  assert.equal(formatExtraArgs([]), '');
});
