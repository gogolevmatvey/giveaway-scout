import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { after, before, describe } from 'node:test';
import { remote } from 'webdriverio';
import { registerFanaticalChecks } from './fanatical-ui.mjs';

const host = '127.0.0.1';
const engines = process.argv.slice(2);
if (!engines.length) engines.push('chrome', 'chromium');
assert.ok(engines.every(e => e === 'chrome' || e === 'chromium'), 'Expected chrome or chromium');

async function listen(server) {
  server.listen(0, host);
  await once(server, 'listening');
  return server.address().port;
}

function capabilities(engine) {
  const snap = engine === 'chromium';
  const options = {
    browserName: 'chrome',
    'wdio:enforceWebDriverClassic': true,
    'wdio:chromedriverOptions': { allowedIps: [host], allowedOrigins: ['http://' + host] },
    'goog:chromeOptions': {
      args: ['--headless', '--no-first-run', '--window-size=1200,860', '--remote-debugging-pipe',
        '--blink-settings=imagesEnabled=false'],
    },
  };
  if (snap) {
    assert.equal(process.platform, 'linux', 'Chromium Snap tests require Ubuntu');
    const version = execFileSync('/snap/bin/chromium', ['--version'], {encoding: 'utf8', timeout: 30_000});
    assert.match(version, /^Chromium \d+\.\d+\.\d+\.\d+/);
    // Both driver and browser run inside the same Snap. Never fetch a
    // replacement from Chrome for Testing when Chromium is unavailable.
    options.browserVersion = version.split(' ')[1].trim();
    options['wdio:chromedriverOptions'].binary = '/snap/bin/chromium.chromedriver';
    options['goog:chromeOptions'].binary = '/snap/chromium/current/usr/lib/chromium-browser/chrome';
  } else if (process.env.WDIO_CHROME_BINARY) {
    options['goog:chromeOptions'].binary = process.env.WDIO_CHROME_BINARY;
  }
  return options;
}

for (const engine of engines) {
  describe('Fanatical / ' + engine, () => {
    let browser;
    // The production scripts run against a fresh iframe per case. The parent
    // supplies the base URL for relative game links, without visiting a store.
    const fixture = createServer((request, response) => {
      if (request.url !== '/') return response.writeHead(404).end();
      response.writeHead(200, {
        'Content-Type': 'text/html; charset=utf-8',
        'Content-Security-Policy': "default-src 'none'; frame-src 'self'",
      });
      response.end('<!doctype html><title>Scout fixture</title><body></body>');
    });
    before(async () => {
      const port = await listen(fixture);
      const options = capabilities(engine);
      browser = await remote({
        capabilities: options,
        logLevel: 'error', connectionRetryCount: 0, connectionRetryTimeout: 30_000,
      });
      const { browserName, browserVersion } = browser.capabilities;
      assert.equal(browserName, 'chrome');
      assert.match(browserVersion, /^\d+\.\d+/);
      if (engine === 'chromium') assert.equal(browserVersion, options.browserVersion, 'Wrong Snap runtime');
      console.log('WebDriver session:', engine, browserVersion);
      const url = 'http://' + host + ':' + port + '/';
      await browser.url(url);
      assert.equal(await browser.getUrl(), url);
      assert.equal(await browser.getTitle(), 'Scout fixture');
    }, { timeout: 120_000 });
    after(async () => {
      try { await browser?.deleteSession(); }
      finally {
        await fixture[Symbol.asyncDispose]();
      }
    });
    registerFanaticalChecks(() => browser);
  });
}
