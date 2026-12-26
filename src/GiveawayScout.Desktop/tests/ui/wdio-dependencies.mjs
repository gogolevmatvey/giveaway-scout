import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

// Use WebdriverIO's own Cheerio instance, including under pnpm's isolated linker.
// getHTML() loads the ESM entry when expanding shadow roots in a BiDi session.
const fromWdio = createRequire(import.meta.resolve('webdriverio'));
const manifest = pathToFileURL(fromWdio.resolve('cheerio/package.json'));
const entry = new URL(fromWdio('cheerio/package.json').exports['.'].import.default, manifest);
const cheerio = await import(entry);

for (const [mode, api] of [['ESM', cheerio], ['CommonJS', fromWdio('cheerio')]]) {
  test(`WebdriverIO Cheerio (${mode}) selects, edits and serializes nested HTML`, () => {
    const $ = api.load('<main><article data-shadow="1"></article><article>Other</article></main>');
    const host = $('main > article[data-shadow="1"]');
    assert.equal(host.length, 1);
    host.append('<template shadowrootmode="open"><b>Scout &amp; Co</b></template>');
    host.removeAttr('data-shadow');
    assert.equal($('article:first').text(), 'Scout & Co');
    assert.equal($('article').filter(':contains(Other)').text(), 'Other');
    assert.equal($.html(host), '<article><template shadowrootmode="open"><b>Scout &amp; Co</b></template></article>');
  });
}

test('Cheerio parses a streamed document using the parse5 adapter', async () => {
  const $ = await new Promise((resolve, reject) => {
    const stream = cheerio.stringStream({}, (error, result) => error ? reject(error) : resolve(result));
    stream.on('error', reject);
    stream.write('<article><a href="/game">Give');
    stream.end('away</a></article>');
  });
  assert.equal($('article a[href="/game"]').text(), 'Giveaway');
});

test('Cheerio XML and htmlparser2 feeds work with the same domutils override', () => {
  const xml = '<rss><channel><title>Scout</title><item><title>Game</title></item></channel></rss>';
  assert.equal(cheerio.load(xml, { xml: true })('item > title').text(), 'Game');
  const { parseFeed } = createRequire(entry)('htmlparser2');
  assert.equal(parseFeed(xml).items[0].title, 'Game');
});
