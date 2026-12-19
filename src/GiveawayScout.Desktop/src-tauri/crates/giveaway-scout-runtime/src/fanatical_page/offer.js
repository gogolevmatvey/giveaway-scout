(() => {
  // A product can also have a hidden compatibility heading, a skeleton,
  // Steam reviews and offers for other games. Only use its purchase header.
  const visible = node => node.getClientRects().length > 0 &&
    getComputedStyle(node).visibility === 'visible' && !node.closest('[hidden], [aria-hidden="true"]');
  const pending = reason => {
    delete window.__scoutOffer;
    return {pending:reason};
  };
  if (!document.body) return pending('document');
  const headers = [...document.querySelectorAll('main.new-product-page .product-page-header')].filter(visible);
  if (headers.length !== 1) return pending('title');
  const header = headers[0];
  const title = [...header.querySelectorAll('h1.product-name')].find(visible)?.innerText.trim();
  if (!title) return pending('title');
  const blocks = [...header.querySelectorAll('.ProductHeader__details')].filter(visible);
  if (blocks.length !== 1) return pending('purchase');
  const block = blocks[0];
  const find = selector => [...block.querySelectorAll(selector)].find(visible);
  const drm = find('.drm-container-steam') || find('.drm-container');
  if (!drm) return pending('platform');
  const steam = drm.matches('.drm-container-steam') ||
    !!drm.querySelector('img[alt*="steam logo" i], img[alt="steam" i]');
  const current = find('.PriceContainer__price')?.innerText.trim();
  const discount = find('.PriceContainer__savingPercentage')?.innerText.replace(/\s+/g, '');
  const promo = find('.product-giveaway-newsletter-required');
  const text = block.innerText.replace(/\s+/g, ' ').trim();
  const ended = /this giveaway (?:has ended|is sold out)|all keys have been (?:claimed|redeemed)|we have run out of keys/i;
  const soldOut = promo?.classList.contains('sold-out') && /^sold out$/i.test(promo.querySelector('.subscribe-text')?.innerText.trim());
  const claim = /complete a few quick steps to claim this game/i;
  const deadline = /this deal ends \d{2}\/\d{2}\/\d{4} \d{2}:\d{2} (?:utc|gmt)\b/i;
  const digits = current?.replace(/\D/g, '');
  const free = /^free$/i.test(current) || /^0+$/.test(digits);

  let result;
  if (!steam) {
    if (!drm.matches('[class*="drm-container-"]')) return pending('platform');
    result = {unrelated:true};
  } else if (soldOut || ended.test(text)) {
    // "or until sold out" also occurs on active deals.
    result = {steam, title, text:soldOut ? 'This giveaway is sold out' : text};
  } else if (promo || claim.test(text) || discount === '-100%' || free) {
    if (!free || discount !== '-100%' || !claim.test(text) || !deadline.test(text)) return pending('giveaway');
    result = {steam, title, text};
  } else if (digits && find('.ProductAddToCartButton')) {
    // Ordinary paid offers have "This deal ends" timers too.
    result = {unrelated:true};
  } else {
    return pending('purchase');
  }
  const key = JSON.stringify([title, steam, current, discount, result]);
  const now = performance.now();
  if (window.__scoutOffer?.key !== key) {
    window.__scoutOffer = {key, since:now};
    return {pending:'stable'};
  }
  if (now - window.__scoutOffer.since < 750) return {pending:'stable'};
  return result;
})()
