import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { accessSync, constants, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { resolve } from 'node:path';
import { after, before, describe } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { remote } from 'webdriverio';
import { registerFanaticalChecks } from './fanatical-ui.mjs';

const host = '127.0.0.1';
const engines = process.argv.slice(2);
if (!engines.length) engines.push('chrome', 'wpe');
assert.ok(engines.every(e => e === 'chrome' || e === 'wpe'), 'Expected chrome or wpe');

async function listen(server) {
  server.listen(0, host);
  await once(server, 'listening');
  return server.address().port;
}

async function startWpe(fixturePort) {
  assert.equal(process.platform, 'linux', 'WPE tests require Linux');
  const kit = process.env.SCOUT_WPE_WEBDRIVER_DIR;
  assert.ok(kit, 'Set SCOUT_WPE_WEBDRIVER_DIR to the webdriver directory from scripts/linux-wpe/build.sh');
  const driver = resolve(kit, 'WPEWebDriver');
  const binary = resolve(kit, 'scout-wpe-test');
  const version = readFileSync(resolve(kit, 'webkit-version'), 'utf8').trim();
  assert.match(version, /^\d+\.\d+\.\d+$/);
  for (const program of [driver, binary]) accessSync(program, constants.X_OK);

  const reservation = createServer();
  const port = await listen(reservation);
  await reservation[Symbol.asyncDispose]();
  const child = spawn(driver, ['--host=' + host, '--port=' + port], {
    detached: true, stdio: ['ignore', 'inherit', 'inherit'],
  });
  await once(child, 'spawn');
  const stop = () => {
    // Terminate only this driver's process group, including an unresponsive host.
    try { process.kill(-child.pid, 'SIGKILL'); }
    catch (error) { if (error.code !== 'ESRCH') throw error; }
  };
  try {
    const deadline = Date.now() + 10_000;
    while (true) {
      assert.equal(child.exitCode ?? child.signalCode, null, 'WPEWebDriver exited during startup');
      try {
        const status = await fetch('http://' + host + ':' + port + '/status', {
          signal: AbortSignal.timeout(1000), redirect: 'error',
        });
        if (status.ok && (await status.json()).value.ready) break;
      } catch (error) {
        if (error.cause?.code !== 'ECONNREFUSED') throw error;
      }
      assert.ok(Date.now() < deadline, 'WPEWebDriver did not become ready');
      await sleep(100);
    }
    return {
      stop, version,
      options: {
        hostname: host, port, path: '/',
        capabilities: {
          browserName: 'ScoutWPE',
          'wdio:enforceWebDriverClassic': true,
          'wpe:browserOptions': { binary, args: ['--automation', String(fixturePort)] },
        },
      },
    };
  } catch (error) {
    stop();
    throw error;
  }
}

const chrome = {
  capabilities: {
    browserName: 'chrome',
    'wdio:enforceWebDriverClassic': true,
    'goog:chromeOptions': {
      ...(process.env.WDIO_CHROME_BINARY ? { binary: process.env.WDIO_CHROME_BINARY } : {}),
      args: ['--headless=new', '--no-first-run', '--window-size=1200,860'],
    },
  },
};

for (const engine of engines) {
  describe('Fanatical / ' + engine, () => {
    let browser, wpe;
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
      if (engine === 'wpe') wpe = await startWpe(port);
      const options = wpe ? wpe.options : chrome;
      browser = await remote({
        ...options,
        logLevel: 'error', connectionRetryCount: 0, connectionRetryTimeout: 30_000,
      });
      const { browserName, browserVersion } = browser.capabilities;
      assert.equal(browserName, options.capabilities.browserName);
      assert.match(browserVersion, /^\d+\.\d+/);
      if (wpe) assert.equal(browserVersion, wpe.version, 'Wrong WPE WebKit runtime');
      console.log('WebDriver session:', browserName, browserVersion);
      const url = 'http://' + host + ':' + port + '/';
      await browser.url(url);
      assert.equal(await browser.getUrl(), url);
      assert.equal(await browser.getTitle(), 'Scout fixture');
    }, { timeout: 120_000 });
    after(async () => {
      try { await browser?.deleteSession(); }
      finally {
        wpe?.stop();
        await fixture[Symbol.asyncDispose]();
      }
    });
    registerFanaticalChecks(() => browser);
  });
}
