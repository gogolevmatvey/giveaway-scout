(() => {
  const visible = node => node.getClientRects().length > 0 &&
    getComputedStyle(node).visibility === 'visible' && !node.closest('[hidden], [aria-hidden="true"]');
  const pending = reason => {
    delete window.__scoutProducts;
    return {pending:reason};
  };
  if (!document.body || document.readyState === 'loading') return pending('document');
  const option = [...document.querySelectorAll('.ProductListing__content select.ais-SortBy-select option')]
    .find(o => o.text.trim() === '__ORDER__' && visible(o.closest('select')));
  if (!option) return pending('sort');
  const order = option.text.trim();
  if (!option.selected) {
    const select = option.closest('select');
    select.value = option.value;
    select.dispatchEvent(new Event('change', {bubbles:true}));
    return pending('sort');
  }

  // The navigation's Star Deal link and the shopping cart's zero total
  // share an ancestor. Only inspect the grid belonging to this sort.
  const listing = option.closest('.ProductListing__content');
  const grids = [...listing.querySelectorAll('.ProductListing__grid')].filter(visible);
  if (grids.length !== 1 || grids[0].matches('[aria-busy="true"]')) return pending('grid');
  const cards = [...grids[0].querySelectorAll('.HitCard')].filter(visible);
  const games = new Set(), fullDiscount = new Set(), zero = new Set();
  const prices = [];
  for (const card of cards) {
    const links = [...card.querySelectorAll('a.hitCardStripe__content__purchase__price[href]')].filter(visible);
    if (links.length !== 1) return pending('price-link');
    const link = links[0];
    if (link.origin !== location.origin) return pending('product-path');
    // The All Games grid also contains bundle links. They have no single
    // game page on which to confirm a Steam giveaway.
    if (/^\/en\/bundle\/[a-z0-9-]{1,256}\/?$/.test(link.pathname)) continue;
    const slug = /^\/en\/game\/([a-z0-9-]{1,256})\/?$/.exec(link.pathname)?.[1];
    if (!slug) return pending('product-path');
    games.add(slug);

    // Price sorting may put a whole page of upcoming games first.
    // Wait for explicit availability, a discount or a real current price.
    const ownText = link.innerText.trim();
    const read = selector => [...link.querySelectorAll(selector)].find(visible)?.innerText.trim();
    const discount = read('.card-saving')?.replace(/\s+/g, '');
    const current = read('.card-price');
    const digits = current?.replace(/\D/g, '');
    if (discount === '-100%') {
      fullDiscount.add(slug);
    } else if (/^free$/i.test(current || ownText) || /^0+$/.test(digits)) {
      zero.add(slug);
    } else if (!digits && !/^(?:available soon|coming soon|out of stock|sold out|free to play)$/i.test(ownText)) {
      return pending('price');
    }
    prices.push([slug, current || ownText, discount]);
  }

  if (games.size < 12) return pending('grid');
  const key = JSON.stringify([order, prices]);
  const now = performance.now();
  if (window.__scoutProducts?.key !== key) {
    window.__scoutProducts = {key, since:now};
    return {pending:'stable'};
  }
  if (now < 4500 || now - window.__scoutProducts.since < 2000) return {pending:'stable'};
  return {status:'loaded', order, games:games.size, free:[...new Set([...fullDiscount, ...zero])]};
})()
