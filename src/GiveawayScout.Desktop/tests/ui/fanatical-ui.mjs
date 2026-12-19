import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const scripts = new URL('../../src-tauri/crates/giveaway-scout-runtime/src/fanatical_page/', import.meta.url);
const catalogue = readFileSync(new URL('catalog.js', scripts), 'utf8');
const offer = readFileSync(new URL('offer.js', scripts), 'utf8');

// Exercise the actual WebView2 scripts with a browser's innerText, visibility
// and URL resolution. The clock advances between polls without real sleeps.
async function probe(browser, source, samples) {
  return browser.execute(`
    function poll(document, window, performance) {
      return ${source}
    }
    const frame = document.createElement('iframe');
    document.body.append(frame);
    try {
      const doc = frame.contentDocument;
      let changes = 0;
      doc.addEventListener('change', () => changes++);
      const results = arguments[0].map(([time, markup]) => {
        if (markup !== undefined) doc.body.innerHTML = markup;
        return poll(doc, frame.contentWindow, {now: () => time});
      });
      return {changes, results};
    } finally { frame.remove(); }
  `, samples);
}

function card(slug, price, discount = '') {
  return `<div class="HitCard"><a class="hitCardStripe__content__purchase__price" href="/en/game/${slug}">
    <div class="card-price-container"><span class="card-saving">${discount}</span>
      <span class="was-price">€24.99</span><span class="card-price">${price}</span>
    </div>
  </a></div>`;
}
const paid = Array.from({length: 12}, (_, idx) => card('paid-' + idx, '€10.00', '-50%')).join('');
const upcoming = Array.from({length: 12}, (_, idx) => `<div class="HitCard">
  <a class="hitCardStripe__content__purchase__price" href="/en/game/upcoming-${idx}">Available Soon</a>
</div>`).join('');
const listing = (cards, order = 'Top Discount') => `
  <nav><a href="/en/game/elden-ring-nightreign-deluxe-edition">Star Deal</a><span>€0.00</span></nav>
  <section class="ProductListing__content">
    <select class="ais-SortBy-select" hidden><option>Top Discount</option></select>
    <select class="ais-SortBy-select"><option>Top Sellers</option>
      <option ${order === 'Top Discount' ? 'selected' : ''}>Top Discount</option>
      <option ${order === 'Price: Low to High' ? 'selected' : ''}>Price: Low to High</option>
    </select>
    <div class="ProductListing__grid">${cards}<div hidden>${card('hidden', '€0.00')}</div></div>
    <aside>${card('recommended', '€0.00')}</aside>
  </section>`;
const top = catalogue.replace('__ORDER__', 'Top Discount');
const low = catalogue.replace('__ORDER__', 'Price: Low to High');

function product(details, platform = 'steam', title = 'Breathedge') {
  return `<h1 hidden>Please update your browser</h1><h1 class="SkeletonBlock">Placeholder</h1>
    <main class="new-product-page"><header class="product-page-header">
      <h1 class="product-name">${title}</h1>
      <div class="critic-review-steam"><div class="drm-container drm-container-steam">Steam</div></div>
      <section class="ProductHeader"><div class="ProductHeader__details">
        ${platform ? `<div class="drm-container drm-container-${platform}">${platform}</div>` : ''}
        ${details}
      </div></section>
    </header><aside>All keys have been claimed. This deal ends 31/12/2099 18:00 UTC</aside></main>`;
}
const priceBlock = (price, saving) => `<div class="PriceContainer">
  <div class="PriceContainer__price">${price}</div>
  <div class="PriceContainer__wasPrice">€24.99</div>
  <div class="PriceContainer__savingPercentage">${saving}</div>
</div>`;
const free = priceBlock('€0.00', '-100%');
const claim = 'Complete a few quick steps to claim this game';
const deadline = 'This deal ends 15/12/2026 14:00 UTC or until sold out.';
const active = `${free}<div class="product-giveaway-newsletter-required">${claim}</div>
  <div class="ProductTimerStreamlined">${deadline}</div>`;
const ended = `${free}<div class="product-giveaway-newsletter-required sold-out">
  <div class="subscribe-text">SOLD OUT</div><div class="sold-out-text">Sorry, you've missed out this time.</div></div>`;
const paidDeal = `${priceBlock('€36.84', '-33%')}<button class="ProductAddToCartButton">Add to cart</button>
  <div class="ProductTimerStreamlined">This deal ends 20/12/2026 17:00 GMT+3 or until sold out.</div>`;

export function registerFanaticalChecks(getBrowser) {
  test('Fanatical only collects stable prices from visible sorted cards', async () => {
    const grid = listing(paid + card('breathedge', '€0.00') + card('letter-quest', 'Free', '-100%'));
    const {changes, results} = await probe(getBrowser(), top, [
      [2400, listing(paid, 'Top Sellers')], [2600], [4000, grid], [5800], [6100],
    ]);
    assert.equal(changes, 1);
    assert.deepEqual(results.map(r => r.pending), ['sort', 'stable', 'stable', 'stable', undefined]);
    assert.deepEqual(results.at(-1), {
      status:'loaded', order:'Top Discount', games:14, free:['letter-quest', 'breathedge'],
    });
  });
  test('Fanatical ignores the cart total, navigation deal, old price and recommendations', async () => {
    const empty = listing(paid.replaceAll('€24.99', '€0.00'));
    const {results} = await probe(getBrowser(), top, [[5000, empty], [7100]]);
    assert.deepEqual(results.at(-1), {status:'loaded', order:'Top Discount', games:12, free:[]});
  });
  test('Fanatical accepts bundles among games but still rejects unknown or external product links', async () => {
    const mixed = path => listing(paid + card('breathedge', '€0.00') +
      card('battlezone-98-redux-odyssey-edition', '€1.72').replace('/en/game/', path));
    const {results} = await probe(getBrowser(), top, [
      [5000, mixed('/en/bundle/')], [7100], [8000, mixed('/en/unknown/')],
      [9000, mixed('https://example.org/en/bundle/')],
    ]);
    assert.deepEqual(results[1], {status:'loaded', order:'Top Discount', games:13, free:['breathedge']});
    assert.deepEqual(results.slice(2), [{pending:'product-path'}, {pending:'product-path'}]);
  });
  test('Fanatical distinguishes upcoming products from missing prices and loading placeholders', async () => {
    const sorted = cards => listing(cards, 'Price: Low to High');
    const {results} = await probe(getBrowser(), low, [
      [1000, sorted(upcoming)], [1100], [4600], [4800, sorted(paid + card('loading', ''))], [7600],
      [8000, sorted(card('one', '€0.00'))], [12000, sorted(paid + card('temporary', '€0.00'))],
      [12700, sorted(paid + card('temporary', '€4.99'))], [14500], [14800],
    ]);
    assert.deepEqual(results[2], {status:'loaded', order:'Price: Low to High', games:12, free:[]});
    assert.deepEqual(results.slice(3, 9).map(r => r.pending), ['price', 'price', 'grid', 'stable', 'stable', 'stable']);
    assert.deepEqual(results.at(-1).free, []);
  });
  test('Fanatical reads the Steam giveaway and deadline from the same product', async () => {
    const title = "Letter Quest: Grimm's Journey Remastered";
    const {results} = await probe(getBrowser(), offer, [[500, product(active, 'steam', title)], [900], [1300]]);
    assert.equal(results[1].pending, 'stable');
    assert.equal(results[2].title, title);
    assert.equal(results[2].steam, true);
    assert.ok(results[2].text.includes('-100% ' + claim));
    assert.ok(results[2].text.endsWith(deadline));
    assert.ok(!results[2].text.includes('2099'));
  });
  test('Fanatical recognizes exhausted Breathedge keys even without a timer', async () => {
    const {results} = await probe(getBrowser(), offer, [[500, product(ended)], [1300]]);
    assert.deepEqual(results.at(-1), {title:'Breathedge', steam:true, text:'This giveaway is sold out'});
  });
  test('Fanatical excludes a paid Star Deal with a timer and a non-Steam offer with Steam reviews', async () => {
    const {results} = await probe(getBrowser(), offer, [
      [500, product(paidDeal, 'steam', 'ELDEN RING NIGHTREIGN Deluxe Edition')], [1300],
      [1500, product(active, 'gog')], [2300],
    ]);
    assert.deepEqual(results[1], {unrelated:true});
    assert.deepEqual(results[3], {unrelated:true});
  });
  test('Fanatical does not declare slow or incomplete markup unrelated', async () => {
    const {results} = await probe(getBrowser(), offer, [
      [8500, '<h1>Please update your browser</h1>'], [9000, product(active, '')],
      [9200, product(free)], [10500, product(active.replace(deadline, ''))], [12000, product(active)], [12800],
    ]);
    assert.deepEqual(results.slice(0, 5).map(r => r.pending), ['title', 'platform', 'giveaway', 'giveaway', 'stable']);
    assert.equal(results.at(-1).steam, true);
  });
}
