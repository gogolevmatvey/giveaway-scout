import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { runInNewContext } from 'node:vm';

const root = new URL('../../src/GiveawayScout.Desktop/src-tauri/crates/giveaway-scout-runtime/src/epic_catalog/', import.meta.url);
const source = readFileSync(new URL('reader.js', root), 'utf8');
const products = readFileSync(new URL('products.graphql', root), 'utf8');
const regions = readFileSync(new URL('region-fields.graphql', root), 'utf8');
const game = { pageSlug: 'bunnyhop-a179fb', pageType: 'productHome' };
const selected = { country: 'RU', slugs: [game.pageSlug] };

function session(fetch, input = selected, environment = {}) {
  const script = source
    .replace('__QUERY__', JSON.stringify(input.country ? products : regions))
    .replace('__INPUT__', JSON.stringify(input));
  const context = {
    window: {},
    location: new URL('https://store.epicgames.com/en-US/'),
    document: { querySelector: () => ({}) },
    AbortSignal, TextDecoder, TextEncoder, performance, fetch, ...environment,
  };
  return () => JSON.parse(JSON.stringify(runInNewContext(script, context)));
}

async function lookup(response) {
  const requests = [];
  const poll = session(async (url, options) => {
    requests.push({ url, options });
    if (response instanceof Error) throw response;
    return response;
  });
  assert.deepEqual(poll(), { pending: 'regional-catalogue' });
  assert.deepEqual(poll(), { pending: 'regional-catalogue' });
  await setImmediate();
  const result = poll();
  assert.equal(requests.length, 1);
  const [{ url, options }] = requests;
  assert.equal(url, 'https://store.epicgames.com/graphql');
  assert.equal(options.redirect, 'error');
  const { query, variables } = JSON.parse(options.body);
  assert.deepEqual(variables, { slug0: game.pageSlug, country: 'RU' });
  assert.match(query, /query ProductOffers\(\$country: String!/);
  assert.match(query, /price\(country: \$country\)/);
  assert.ok(!query.includes(game.pageSlug));
  assert.ok(!query.includes('searchStore'));
  return result;
}

test('repeated polls check only the supplied product, even with missing or unrelated data', async () => {
  for (const p0 of [null, game, { pageSlug: 'wrong' }]) {
    const response = Response.json({ data: { StorePageMapping: { p0, p1: game } } });
    assert.deepEqual(await lookup(response), {
      status: 'loaded', country: 'RU', mappings: p0 === game ? [game] : [],
    });
  }
});

test('scoped GraphQL errors discard only the affected mapping', async () => {
  const second = { pageSlug: 'second' };
  const poll = session(async () => Response.json({
    data: { StorePageMapping: { p0: game, p1: second } },
    errors: [{ path: ['StorePageMapping', 'p1', 'mappings', 'offer'] }],
  }), { country: 'RO', slugs: [game.pageSlug, second.pageSlug] });
  poll();
  await setImmediate();
  assert.deepEqual(poll(), { status: 'loaded', country: 'RO', mappings: [game] });
  const errors = [{ message: 'unscoped' }];
  const raw = { data: { StorePageMapping: { p0: game } }, errors };
  assert.deepEqual(await lookup(Response.json(raw)), { status: 'invalid' });
});

test('up to 64 requested slugs use consecutive batches of eight with one country', async () => {
  for (const count of [9, 64]) {
    const slugs = Array.from({ length: count }, (_, n) => 'game-' + n);
    const requests = [];
    const poll = session(async (_, options) => {
      const { country, ...variables } = JSON.parse(options.body).variables;
      requests.push({ country, variables });
      const entries = Object.values(variables).map((pageSlug, i) => ['p' + i, { pageSlug }]);
      return Response.json({ data: { StorePageMapping: Object.fromEntries(entries) } });
    }, { country: 'RO', slugs });
    poll();
    await setImmediate();
    assert.equal(requests.length, Math.ceil(count / 8));
    for (const [i, request] of requests.entries()) {
      assert.equal(request.country, 'RO');
      assert.deepEqual(Object.values(request.variables), slugs.slice(i * 8, i * 8 + 8));
    }
    assert.deepEqual(poll(), { status: 'loaded', country: 'RO', mappings: slugs.map(pageSlug => ({ pageSlug })) });
  }
});

test('a later failure preserves earlier results without retrying or fabricating a negative', async () => {
  const slugs = Array.from({ length: 17 }, (_, n) => 'game-' + n);
  for (const [failure, expected] of [
    [new Response('blocked', { status: 403, headers: { 'cf-mitigated': 'challenge' } }),
      { status: 'challenge', httpStatus: 403 }],
    [new Response('busy', { status: 429 }), { status: 'failed', httpStatus: 429 }],
    [new Response('busy', { status: 503 }), { status: 'failed' }],
    [Response.json({ errors: [{}] }), { status: 'invalid' }],
    [Response.json({ data: { StorePageMapping: { p0: { pageSlug: slugs[8], text: 'a'.repeat(65536) } } } }),
      { status: 'invalid' }],
    [new DOMException('late', 'TimeoutError'), { status: 'timeout' }],
    [new TypeError('network'), { status: 'connection' }],
  ]) {
    let calls = 0;
    const record = { pageSlug: slugs[2] };
    const poll = session(async () => {
      if (++calls === 1) return Response.json({ data: { StorePageMapping: { p2: record } } });
      if (failure instanceof Error) throw failure;
      return failure;
    }, { country: 'RU', slugs });
    poll();
    await setImmediate();
    const result = poll();
    assert.deepEqual(result, { ...expected, previous: { country: 'RU', mappings: [record] } });
    assert.deepEqual(poll(), result);
    assert.equal(calls, 2);
  }
});

test('a region-only request omits both prices and country', async () => {
  let request;
  const poll = session(async (_, options) => {
    request = JSON.parse(options.body);
    return Response.json({ data: { StorePageMapping: { p0: game } } });
  }, { slugs: [game.pageSlug] });
  poll();
  await setImmediate();
  assert.deepEqual(poll(), { status: 'loaded', mappings: [game] });
  assert.deepEqual(request.variables, { slug0: game.pageSlug });
  assert.match(request.query, /query ProductRegions/);
  assert.doesNotMatch(request.query, /price\(|promotions|\$country/);
});

test('no fetch outside the store home page or with invalid inputs', () => {
  let requests = 0;
  const fetch = async () => { requests++; };
  for (const url of ['https://store.epicgames.com/browse', 'https://store.epicgames.com/auth/login',
    'https://example.com/en-US/', 'https://store.epicgames.com/p/game']) {
    assert.equal(session(fetch, selected, { location: new URL(url) })(), null);
  }
  for (const input of [{ country: 'RU' }, { slugs: [] }, { slugs: ['invalid/slug'] },
    { slugs: Array(65).fill('game') }, { ...selected, country: 'RUS' }]) {
    assert.deepEqual(session(fetch, input)(), { status: 'invalid' });
  }
  assert.equal(requests, 0);
});

test('rejects oversized JSON streams and results too large for the native reader', async () => {
  const tooLarge = { pageSlug: game.pageSlug, text: 'a'.repeat(65536) };
  const record = Response.json({ data: { StorePageMapping: { p0: tooLarge } } });
  assert.deepEqual(await lookup(record), { status: 'invalid' });
  const stream = Response.json({ data: { StorePageMapping: { p0: game } }, text: 'a'.repeat(256 * 1024) });
  assert.deepEqual(await lookup(stream), { status: 'invalid' });
});

test('a refusal or incomplete response cannot confirm any product', async () => {
  for (const httpStatus of [403, 429]) {
    const response = new Response('denied', { status: httpStatus });
    assert.deepEqual(await lookup(response), { status: 'failed', httpStatus });
  }
  assert.deepEqual(await lookup(new Response('unavailable', { status: 503 })), { status: 'failed' });
  assert.deepEqual(await lookup(Response.json({ errors: [{}] })), { status: 'invalid' });
});

test('only a challenge header on the GraphQL refusal identifies Cloudflare', async () => {
  for (const httpStatus of [403, 429]) {
    for (const [value, status] of [['challenge', 'challenge'], ['other', 'failed']]) {
      const response = new Response('denied', {
        status: httpStatus, headers: { 'cf-mitigated': value, server: 'cloudflare' },
      });
      assert.deepEqual(await lookup(response), { status, httpStatus });
    }
  }
});

test('GraphQL timeouts, network failures and malformed data stay distinct', async () => {
  assert.deepEqual(await lookup(new DOMException('late', 'TimeoutError')), { status: 'timeout' });
  assert.deepEqual(await lookup(new TypeError('network')), { status: 'connection' });
  assert.deepEqual(await lookup(new Response('broken')), { status: 'invalid' });
});

test('diagnostic polls distinguish waiting for headers from a stalled body without retrying', async () => {
  for (const status of ['timeout', 'connection']) {
    let ms = 100;
    let stream;
    let requests = 0;
    const signal = {};
    const poll = session(async () => {
      requests++;
      const body = new ReadableStream({ start(controller) { stream = controller; } });
      return new Response(body, { headers: { 'content-type': 'application/json' } });
    }, { ...selected, diagnostics: true }, {
      performance: { now: () => ms },
      AbortSignal: { timeout: () => signal },
    });
    assert.deepEqual(poll().graphql, { request: 1, stage: 'fetch', ms: 0 });
    await setImmediate();
    ms += 450;
    const trace = { request: 1, stage: 'body', http: 200, challenge: false, ms: 450 };
    assert.deepEqual(poll(), { pending: 'regional-catalogue', graphql: trace });
    if (status === 'timeout') signal.reason = new DOMException('secret', 'TimeoutError');
    stream.error(new DOMException('secret', status === 'timeout' ? 'AbortError' : 'NetworkError'));
    await setImmediate();
    ms += 1000;
    assert.deepEqual(poll(), { status, graphql: trace });
    assert.equal(requests, 1);
  }
});

test('Windows diagnostics preserve the loaded result and distinguish HTTP and JSON failures', async () => {
  for (const [response, expected] of [
    [Response.json({ data: { StorePageMapping: { p0: game } } }), { status: 'loaded', country: 'RU', mappings: [game] }],
    [new Response('secret', { status: 503 }), { status: 'failed',
      graphql: { request: 1, stage: 'headers', ms: 0, http: 503, challenge: false } }],
    [new Response('secret', { headers: { 'content-type': 'application/json' } }), { status: 'invalid',
      graphql: { request: 1, stage: 'json', ms: 0, http: 200, challenge: false } }],
    [new Response('secret', { status: 403, headers: { 'cf-mitigated': 'challenge' } }),
      { status: 'challenge', httpStatus: 403,
        graphql: { request: 1, stage: 'headers', ms: 0, http: 403, challenge: true } }],
  ]) {
    const poll = session(async () => response, { ...selected, diagnostics: true }, { performance: { now: () => 1 } });
    poll();
    await setImmediate();
    assert.deepEqual(poll(), expected);
  }
});
