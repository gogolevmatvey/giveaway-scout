import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';

const root = new URL('../../src/GiveawayScout.Desktop/src-tauri/crates/giveaway-scout-runtime/src/epic_catalog/', import.meta.url);
const source = readFileSync(new URL('reader.js', root), 'utf8')
  .replace('__INPUT__', JSON.stringify({ country: 'RU' }))
  .replace('__QUERY__', JSON.stringify(readFileSync(new URL('discounts.graphql', root), 'utf8')));

async function catalogue(response) {
  const requests = [];
  const context = {
    window: {},
    location: new URL('https://store.epicgames.com/en-US/browse'),
    document: { querySelector: () => ({}) },
    AbortSignal, TextDecoder,
    fetch: async (url, options) => {
      requests.push({ url, options });
      return response;
    },
  };
  const poll = () => JSON.parse(JSON.stringify(runInNewContext(source, context)));
  assert.deepEqual(poll(), { pending: 'regional-catalogue' });
  assert.deepEqual(poll(), { pending: 'regional-catalogue' });
  await setImmediate();
  const result = poll();
  assert.equal(requests.length, 1);
  const [{ url, options }] = requests;
  assert.equal(url, 'https://store.epicgames.com/graphql');
  assert.equal(options.redirect, 'error');
  assert.deepEqual(JSON.parse(options.body).variables, { start: 0, count: 20, country: 'RU' });
  return result;
}

test('one regional request survives repeated polls, including an empty catalogue', async () => {
  const offer = { price: { totalPrice: { discountPrice: 0 } } };
  for (const elements of [[], [offer]]) {
    const searchStore = { elements, paging: { total: elements.length } };
    const response = Response.json({ data: { Catalog: { searchStore } } });
    assert.deepEqual(await catalogue(response), { status: 'loaded', country: 'RU', offers: elements });
  }
});

test('a refusal or incomplete response cannot initialize an empty catalogue', async () => {
  for (const httpStatus of [403, 429]) {
    const response = new Response('denied', { status: httpStatus });
    assert.deepEqual(await catalogue(response), { status: 'failed', httpStatus });
  }
  assert.deepEqual(await catalogue(new Response('unavailable', { status: 503 })), { status: 'failed' });
  assert.deepEqual(await catalogue(Response.json({ errors: [{}] })), { status: 'failed' });
});
