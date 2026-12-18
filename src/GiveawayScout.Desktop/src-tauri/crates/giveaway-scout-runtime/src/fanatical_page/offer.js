(() => {
  // Ignore the product description and recommendations, which can refer to
  // past promotions or entirely different games.
  if (!document.body) return null;
  const body = document.body.innerText.slice(0, 20000);
  const text = body.slice(0, 12000)
    .split(/\n\s*(?:Special Offers|About this game|Game Details|System Requirements)\s*\n/i)[0]
    .replace(/\s+/g, ' ');
  const steam = !!document.querySelector('img[alt*="steam logo" i],img[alt="steam" i]') ||
    /\bPlatform:\s*Steam\b/i.test(body);
  const title = document.querySelector('h1')?.innerText.trim();
  if (!title) return null;
  if (!steam && document.readyState === 'complete' && performance.now() > 8000)
    return {unrelated:true};
  if (!steam) return null;
  const ended = /this giveaway (?:has ended|is sold out)|all keys have been (?:claimed|redeemed)|we have run out of keys/i;
  if (!ended.test(text) && !(/-100%/.test(text) &&
      /complete a few quick steps to claim this game/i.test(text) &&
      /this deal ends .{1,24} (?:utc|gmt)\b/i.test(text))) {
    if (document.readyState === 'complete' && performance.now() > 8000 &&
        !/-100%|this deal ends|claim this game/i.test(text)) return {unrelated:true};
    return null;
  }
  return {steam, text, title};
})()
