// Read the public catalogue in the store's own anonymous, isolated session.
// Never interact with an account page or try to satisfy a browser challenge.
(() => {
  const { country, slugs } = __INPUT__;
  if (location.origin !== "https://store.epicgames.com") return null;
  const path = location.pathname.replace(/\/$/, "");
  if (slugs ? path !== "" && path !== "/en-US" : !/^\/(?:[a-z]{2}(?:-[a-z]{2})?\/)?browse$/i.test(path)) {
    return null;
  }
  const key = Symbol.for("giveaway-scout.epic." + country);
  if (window[key]) return window[key];
  if (!document.querySelector('a[href*="/p/"]')) return { pending: "grid" };

  const query = __QUERY__;
  const pageSize = 20;
  const maxBytes = 256 * 1024;
  let httpStatus;
  async function load(operation, variables) {
    const response = await fetch("https://store.epicgames.com/graphql", {
      method: "POST",
      redirect: "error",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ query: operation, variables }),
      signal: AbortSignal.timeout(7000),
    });
    if (response.status === 403 || response.status === 429) {
      httpStatus = response.status;
      throw new Error();
    }
    if (
      !response.ok ||
      !/^application\/json\b/i.test(response.headers.get("content-type") || "") ||
      Number(response.headers.get("content-length")) > maxBytes
    ) {
      throw new Error();
    }
    const reader = response.body.getReader();
    const decoder = new TextDecoder("utf-8", { fatal: true });
    let text = "";
    let size = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > maxBytes) {
        await reader.cancel();
        throw new Error();
      }
      text += decoder.decode(value, { stream: true });
    }
    const body = JSON.parse(text + decoder.decode());
    if (body.errors != null && (!Array.isArray(body.errors) || body.errors.length)) {
      throw new Error();
    }
    return body.data;
  }

  async function read() {
    if (slugs) {
      // Only resolve requested product pages. The slug is always a variable,
      // never part of a GraphQL expression. No price/discovery query here.
      const mappings = [];
      for (let i = 0; i < slugs.length; i += 8) {
        const batch = slugs.slice(i, i + 8);
        const args = batch.map((_, n) => "$slug" + n + ": String!");
        const fields = batch.map((_, n) => {
          return "p" + n + ": mapping(pageSlug: $slug" + n + ") " + query;
        });
        const operation = "query ProductRegions(" + args.join(", ") + ") { StorePageMapping { " +
          fields.join(" ") + " } }";
        const variables = Object.fromEntries(batch.map((slug, n) => ["slug" + n, slug]));
        const result = await load(operation, variables);
        for (const [n, slug] of batch.entries()) {
          const record = result.StorePageMapping["p" + n];
          if (record?.pageSlug === slug) mappings.push(record);
        }
      }
      return { status: "loaded", mappings };
    }
    const offers = [];
    let total;
    // The sort key is the regional price after discount. Only the leading
    // zero-priced offers can be eligible. Never report a truncated scan.
    for (let start = 0; start < pageSize * 4; start += pageSize) {
      const result = await load(query, { start, count: pageSize, country });
      const page = result.Catalog.searchStore;
      total ??= page.paging.total;
      if (
        !Number.isSafeInteger(total) ||
        total < start ||
        total !== page.paging.total ||
        !Array.isArray(page.elements) ||
        page.elements.length !== Math.min(pageSize, total - start)
      ) {
        throw new Error();
      }
      let paid = false;
      for (const offer of page.elements) {
        const amount = offer.price.totalPrice.discountPrice;
        if (!Number.isSafeInteger(amount) || amount < 0) throw new Error();
        if (amount > 0) {
          paid = true;
        } else {
          if (paid || offers.length >= 60) throw new Error();
          offers.push(offer);
        }
      }
      if (paid || offers.length === total) {
        return { status: "loaded", country, offers };
      }
    }
    throw new Error();
  }

  window[key] = { pending: "regional-catalogue" };
  read().then(
    (result) => {
      window[key] = result;
    },
    () => {
      window[key] = httpStatus ? { status: "failed", httpStatus } : { status: "failed" };
    },
  );
  return window[key];
})()
