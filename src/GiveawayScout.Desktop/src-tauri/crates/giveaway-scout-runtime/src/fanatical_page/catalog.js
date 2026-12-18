(() => {
  // Wait for the product grid itself. Third-party resources can delay 'load'
  // long after the sorted results have appeared.
  if (!document.body || document.readyState === 'loading') return null;
  const options = [...document.querySelectorAll('select option')]
    .filter(entry => entry.text.trim() === '__ORDER__');
  const option = options.find(o => o.closest('select').getClientRects().length) || options[0];
  if (!option) return null;
  const order = option.text.trim();
  if (!option.selected) {
    const select = option.closest('select');
    select.value = option.value;
    select.dispatchEvent(new Event('change', {bubbles:true}));
    return null;
  }
  const games = new Set(), free = new Set();
  const discounted = new Set();
  for (const link of document.querySelectorAll('a[href]')) {
    if (link.origin !== location.origin) continue;
    const slug = /^\/en\/game\/([a-z0-9-]{1,256})\/?$/.exec(link.pathname)?.[1];
    if (!slug) continue;
    games.add(slug);
    let node = link;
    for (let depth = 0; node && depth < 5; node = node.parentElement, depth++) {
      if (node !== link && [...node.querySelectorAll('a[href*="/game/"]')]
        .some(other => other.pathname !== link.pathname)) break;
      const text = node.innerText || '';
      if (/-\d+\s*%/.test(text)) discounted.add(slug);
      // Some layouts show the price without a discount badge. Confirm the
      // actual giveaway, Steam platform and deadline separately on each page.
      if (/-100\s*%|(?:^|[\s£€$])0[,.]00(?:$|\s)|(?:^|\n)\s*free\s*(?:$|\n)/i.test(text)) {
        free.add(slug);
        break;
      }
    }
  }
  if (games.size < 12 || (!discounted.size && !free.size)) return null;
  // Rotating recommendations elsewhere on the page do not invalidate the
  // price-sorted candidates. A single initial render is not a result.
  const key = order + '|' + [...free].sort().join(',');
  const now = performance.now();
  if (window.__scoutProducts?.key !== key) {
    window.__scoutProducts = {key, since:now};
    return null;
  }
  if (now < 4500 || now - window.__scoutProducts.since < 2000) return null;
  return {status:'loaded', order, games:games.size, free:[...free].sort().slice(0,128)};
})()
