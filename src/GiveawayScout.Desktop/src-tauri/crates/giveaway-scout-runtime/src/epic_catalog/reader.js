// Check known Epic products in the store's own anonymous, isolated session.
// Never interact with an account page or try to satisfy a browser challenge.
(() => {
  const { country, slugs, diagnostics } = __INPUT__;
  if (location.origin !== "https://store.epicgames.com") return null;
  const path = location.pathname.replace(/\/$/, "");
  if (path !== "" && path !== "/en-US") return null;
  if (!Array.isArray(slugs) || !slugs.length || slugs.length > 64 ||
      !slugs.every(slug => typeof slug === "string" && /^[a-z0-9_-]{1,128}$/.test(slug)) ||
      (country !== undefined && (typeof country !== "string" || !/^[A-Z]{2}$/.test(country)))) {
    return { status: "invalid" };
  }
  const key = Symbol.for("giveaway-scout.epic." + country);
  if (window[key]) return window[key];
  if (!document.querySelector('a[href*="/p/"]')) return { pending: "grid" };

  const query = __QUERY__;
  const maxBytes = 256 * 1024;
  let size = 0;
  let failure = { status: "invalid" };
  // Only fixed stage names and counters cross the diagnostic boundary.
  // The pending getter is sampled by each ExecuteScript poll, even if a
  // response body stalls after its headers have already arrived.
  let request = 0, started, stage, http, challenge;
  const trace = () => ({
    request, stage, http, challenge, ms: Math.round(performance.now() - started),
  });
  async function load(operation, variables) {
    request++;
    if (diagnostics) started = performance.now();
    stage = "fetch";
    http = challenge = undefined;
    const signal = AbortSignal.timeout(7000);
    const transportFailure = (error) => {
      // Some engines report AbortError when a timeout interrupts a stream.
      const timeout = signal.reason?.name === "TimeoutError" || error?.name === "TimeoutError";
      failure = { status: timeout ? "timeout" : "connection" };
      throw error;
    };
    const response = await fetch("https://store.epicgames.com/graphql", {
      method: "POST",
      redirect: "error",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ query: operation, variables }),
      signal,
    }).catch(transportFailure);
    stage = "headers";
    http = response.status;
    challenge = response.headers.get("cf-mitigated")?.trim().toLowerCase() === "challenge";
    if (response.status === 403 || response.status === 429) {
      failure = { status: challenge ? "challenge" : "failed", httpStatus: response.status };
      throw new Error();
    }
    if (!response.ok) {
      failure = { status: "failed" };
      throw new Error();
    }
    if (
      !/^application\/json\b/i.test(response.headers.get("content-type") || "") ||
      size + Number(response.headers.get("content-length")) > maxBytes
    ) {
      throw new Error();
    }
    stage = "body";
    const reader = response.body.getReader();
    const decoder = new TextDecoder("utf-8", { fatal: true });
    let text = "";
    for (;;) {
      const { done, value } = await reader.read().catch(transportFailure);
      if (done) break;
      size += value.byteLength;
      if (size > maxBytes) {
        stage = "size";
        await reader.cancel();
        throw new Error();
      }
      text += decoder.decode(value, { stream: true });
    }
    stage = "json";
    const body = JSON.parse(text + decoder.decode());
    stage = "validate";
    const records = body.data?.StorePageMapping;
    if (!records || typeof records !== "object" || Array.isArray(records)) throw new Error();
    // A GraphQL field error affects only that product. An unscoped error
    // invalidates the response, even if the server returned some data.
    if (body.errors != null) {
      if (!Array.isArray(body.errors)) throw new Error();
      for (const error of body.errors) {
        const path = error?.path;
        if (!Array.isArray(path) || path[0] !== "StorePageMapping" ||
            !/^p[0-7]$/.test(path[1])) throw new Error();
        delete records[path[1]];
      }
    }
    return records;
  }

  const completed = [];
  const fits = result => new TextEncoder().encode(JSON.stringify(result)).byteLength <= 65536;
  async function read() {
    // All slugs and the selected country travel as variables, never as
    // GraphQL expressions. The region-only query has no price field.
    for (let i = 0; i < slugs.length; i += 8) {
      const batch = slugs.slice(i, i + 8);
      const args = batch.map((_, n) => "$slug" + n + ": String!");
      const fields = batch.map((_, n) => {
        return "p" + n + ": mapping(pageSlug: $slug" + n + ") " + query;
      });
      const variables = Object.fromEntries(batch.map((slug, n) => ["slug" + n, slug]));
      const name = country ? "ProductOffers" : "ProductRegions";
      if (country) {
        args.unshift("$country: String!");
        variables.country = country;
      }
      const operation = "query " + name + "(" + args.join(", ") + ") { StorePageMapping { " +
        fields.join(" ") + " } }";
      const records = await load(operation, variables);
      const mappings = [];
      for (const [n, slug] of batch.entries()) {
        const record = records["p" + n];
        if (record?.pageSlug === slug) mappings.push(record);
      }
      // Keep only fully processed batches. A later refusal, malformed reply
      // or size limit cannot invalidate a previously checked product.
      if (!fits({ status: "loaded", country, mappings: completed.concat(mappings) })) {
        stage = "size";
        throw new Error();
      }
      completed.push(...mappings);
    }
    return { status: "loaded", country, mappings: completed };
  }

  window[key] = {
    pending: "regional-catalogue",
    get graphql() { return diagnostics ? trace() : undefined; },
  };
  read().then(
    (result) => {
      window[key] = result;
    },
    () => {
      const error = diagnostics ? { ...failure, graphql: trace() } : failure;
      const partial = { ...error, previous: { country, mappings: completed } };
      window[key] = completed.length && fits(partial) ? partial : error;
    },
  );
  return window[key];
})()
